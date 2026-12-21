//! Private handoff from Whistle before the pinned phone TLS handshake.
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::io;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

pub fn key() -> io::Result<Option<String>> {
    match std::env::var("BARKUP_TUNNEL_KEY") {
        Err(std::env::VarError::NotPresent) => Ok(None),
        Ok(key)
            if key.len() == 64
                && key
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
        {
            Ok(Some(key))
        }
        _ => Err(io::Error::other("invalid BARKUP_TUNNEL_KEY")),
    }
}

fn proof(key: &str, role: &[u8], server: &[u8], client: &[u8]) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("HMAC accepts any key length");
    mac.update(role);
    mac.update(server);
    mac.update(client);
    mac
}

pub async fn authenticate(socket: &mut TcpStream, key: &str) -> io::Result<()> {
    let mut greeting = rand::random::<[u8; 40]>();
    greeting[..8].copy_from_slice(b"BARKUP01");
    socket.write_all(&greeting).await?;
    let mut nonce = [0u8; 32];
    socket.read_exact(&mut nonce).await?;
    socket
        .write_all(
            &proof(key, b"barkup/v1", &greeting, &nonce)
                .finalize()
                .into_bytes(),
        )
        .await?;
    let mut tag = [0u8; 32];
    socket.read_exact(&mut tag).await?;
    proof(key, b"whistle/v1", &greeting, &nonce)
        .verify_slice(&tag)
        .map_err(|_| io::ErrorKind::PermissionDenied.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn rejects_reflected_proof() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut backend, _) = listener.accept().await.unwrap();
        let task = tokio::spawn(async move { authenticate(&mut backend, &"a".repeat(64)).await });
        client.read_exact(&mut [0; 40]).await.unwrap();
        client.write_all(&[1; 32]).await.unwrap();
        let mut response = [0; 32];
        client.read_exact(&mut response).await.unwrap();
        client.write_all(&response).await.unwrap();
        assert_eq!(
            task.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}
