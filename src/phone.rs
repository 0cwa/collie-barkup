//! Optional private IPv4 transport for the existing authenticated backup API.
use super::{atomic_write_rooted, Auth};
use axum::Router;
use base64::{engine::general_purpose::STANDARD, Engine};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    env,
    io::{self, Read},
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::JoinSet,
    time::timeout,
};
use tokio_rustls::{
    rustls::{
        pki_types::{CertificateDer, PrivatePkcs8KeyDer},
        ClientConfig, RootCertStore, ServerConfig,
    },
    TlsAcceptor, TlsConnector,
};

const NAME: &str = "barkup.invalid";
const FILE: &str = ".phone-identity.json";

// Match rcgen's ring backend on all desktop and musl targets.
#[allow(deprecated)]
fn provider() -> Arc<tokio_rustls::rustls::crypto::CryptoProvider> {
    Arc::new(tokio_rustls::rustls::crypto::ring::default_provider())
}

pub fn port() -> io::Result<Option<u16>> {
    match env::var("BARKUP_PHONE_PORT") {
        Err(env::VarError::NotPresent) => Ok(None),
        value => value
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|p| *p != 0)
            .map(Some)
            .ok_or_else(|| io::Error::other("invalid BARKUP_PHONE_PORT")),
    }
}

fn tailscale_range(ip: Ipv4Addr) -> bool {
    matches!(ip.octets(), [100, 64..=127, _, _])
}

fn private(ip: Ipv4Addr) -> bool {
    tailscale_range(ip) || ip.is_private()
}

fn addresses() -> io::Result<Vec<Ipv4Addr>> {
    let mut ips: Vec<_> = if_addrs::get_if_addrs()?
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(ip) if private(ip) => Some(ip),
            _ => None,
        })
        .collect();
    ips.sort_by_key(|&ip| (!tailscale_range(ip), ip));
    ips.dedup();
    Ok(ips)
}

#[derive(Serialize, Deserialize)]
struct Identity {
    cert: Vec<u8>,
    key: Vec<u8>,
}

impl Identity {
    fn load(auth: &Auth, create: bool) -> io::Result<Self> {
        let mut options = cap_std::fs::OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        match auth.cap_state.open_with(FILE, &options) {
            Ok(file) => {
                let mut bytes = vec![];
                file.into_std().take(16384).read_to_end(&mut bytes)?;
                serde_json::from_slice(&bytes)
                    .map_err(|_| io::Error::other("invalid phone identity"))
            }
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                let generated = rcgen::generate_simple_self_signed(vec![NAME.to_owned()])
                    .map_err(io::Error::other)?;
                let identity = Self {
                    cert: generated.cert.der().to_vec(),
                    key: generated.signing_key.serialize_der(),
                };
                let root = auth.state.parent().unwrap();
                atomic_write_rooted(
                    &auth.cap_state,
                    root,
                    &root.join(FILE),
                    &serde_json::to_vec(&identity)?,
                    false,
                )?;
                Ok(identity)
            }
            Err(e) => Err(e),
        }
    }

    fn acceptor(self) -> io::Result<TlsAcceptor> {
        let config = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.cert)],
                PrivatePkcs8KeyDer::from(self.key).into(),
            )
            .map_err(io::Error::other)?;
        Ok(TlsAcceptor::from(Arc::new(config)))
    }
}

// Probe the local listeners before issuing an offer. Another process can own
// the port on a subset of interfaces, or a new address may still be pending.
pub async fn offer(auth: &Auth) -> io::Result<(Vec<String>, String)> {
    let port = port()?.ok_or_else(|| io::Error::other("phone access is disabled"))?;
    let identity = Identity::load(auth, false)?;
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(identity.cert.clone()))
        .map_err(io::Error::other)?;
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let mut routes = vec![];
    for ip in addresses()? {
        let probe = async {
            let socket = TcpStream::connect((ip, port)).await?;
            let tls = connector.connect(NAME.try_into().unwrap(), socket).await?;
            Ok::<_, io::Error>(
                tls.get_ref()
                    .1
                    .peer_certificates()
                    .and_then(|chain| chain.first())
                    .is_some_and(|cert| cert.as_ref() == identity.cert),
            )
        };
        if matches!(
            timeout(Duration::from_millis(200), probe).await,
            Ok(Ok(true))
        ) {
            routes.push(format!("https://{ip}:{port}"));
            if routes.len() == 8 {
                break;
            }
        }
    }
    if routes.is_empty() {
        return Err(io::Error::other("no private phone listener available"));
    }
    Ok((routes, STANDARD.encode(identity.cert)))
}

pub fn start(auth: &Auth, port: u16, router: Router) -> io::Result<()> {
    let tls = Identity::load(auth, true)?.acceptor()?;
    if let Some(key) = crate::tunnel::key()? {
        let backend = tls.clone();
        let app = router.clone();
        tokio::spawn(async move {
            let key = Arc::new(key);
            loop {
                if let Ok(listener) = TcpListener::bind("127.0.0.1:18084").await {
                    serve(
                        listener,
                        backend.clone(),
                        app.clone(),
                        Arc::new(Semaphore::new(4)),
                        Some(key.clone()),
                    )
                    .await;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }
    tokio::spawn(async move {
        let mut listeners = HashMap::<Ipv4Addr, tokio::task::JoinHandle<()>>::new();
        let limit = Arc::new(Semaphore::new(32));
        loop {
            let ips = addresses().unwrap_or_default();
            listeners.retain(|ip, task| {
                if !ips.contains(ip) {
                    task.abort();
                    return false;
                }
                !task.is_finished()
            });
            for ip in ips {
                if listeners.contains_key(&ip) {
                    continue;
                }
                if let Ok(listener) = TcpListener::bind((ip, port)).await {
                    listeners.insert(
                        ip,
                        tokio::spawn(serve(
                            listener,
                            tls.clone(),
                            router.clone(),
                            limit.clone(),
                            None,
                        )),
                    );
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
    Ok(())
}

async fn serve(
    listener: TcpListener,
    tls: TlsAcceptor,
    router: Router,
    limit: Arc<Semaphore>,
    key: Option<Arc<String>>,
) {
    let mut connections = JoinSet::new();
    while let Ok((mut socket, peer)) = listener.accept().await {
        while connections.try_join_next().is_some() {}
        if key.is_none() && !matches!(peer.ip(), IpAddr::V4(ip) if private(ip)) {
            continue;
        }
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            continue;
        };
        let tls = tls.clone();
        let service = TowerToHyperService::new(router.clone());
        let key = key.clone();
        connections.spawn(async move {
            let _permit = permit;
            if let Some(key) = key {
                if !matches!(
                    timeout(
                        Duration::from_secs(3),
                        crate::tunnel::authenticate(&mut socket, &key)
                    )
                    .await,
                    Ok(Ok(()))
                ) {
                    return;
                }
            }
            if let Ok(Ok(stream)) = timeout(Duration::from_secs(10), tls.accept(socket)).await {
                let _ = hyper::server::conn::http1::Builder::new()
                    .timer(hyper_util::rt::TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(30))
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrict_routes_and_peers_to_private_ranges() {
        for ip in [
            "192.168.10.1",
            "172.16.0.1",
            "172.31.255.254",
            "10.1.2.3",
            "100.64.0.1",
            "100.127.255.254",
        ] {
            assert!(private(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "0.0.0.0",
            "127.0.0.1",
            "100.63.255.255",
            "100.128.0.1",
            "172.32.0.1",
            "169.254.1.1",
            "8.8.8.8",
        ] {
            assert!(!private(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn serve_creates_a_persistent_private_identity_and_refuses_corruption() {
        let root = env::temp_dir().join(format!("barkup-phone-{}", crate::random(14)));
        let auth = Auth {
            static_token: None,
            state: root.join(".devices.json"),
            cap_state: Arc::new(crate::create_cap_dir_path(&root).unwrap()),
            lock: tokio::sync::Mutex::new(()),
        };
        assert!(Identity::load(&auth, false).is_err());
        let first = Identity::load(&auth, true).unwrap();
        let other = Identity::load(&auth, true).unwrap();
        assert_eq!(first.cert, other.cert);
        first.acceptor().unwrap();
        other.acceptor().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(root.join(FILE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
        }
        std::fs::write(root.join(FILE), b"corrupt").unwrap();
        assert!(Identity::load(&auth, true).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
