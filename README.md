# Collie Barkup

Standalone encrypted V2 backup service and [backup/v1 wire contract](contracts/backup/v1) for Collie. Encrypted phone backups are **experimental**. Run Barkup standalone or as an optional sidecar under [Collie Pack](https://github.com/0cwa/collie-pack). [Collie IM](https://github.com/0cwa/collieim-android) (TrailBlazer Beta) is the phone client.

CI runs Rust formatting, clippy and tests, the backup/v1 conformance suite, and local container smoke builds on amd64 and arm64. Fresh-phone restore with a saved recovery key, SQLCipher process-kill recovery, and live internet tunnel and phone runs remain pending acceptance testing.

See the [install guide](INSTALL.md), [Compose, Quadlet and reverse proxy guide](deploy/README.md), [specification](docs/SPEC.md), [conformance guide](docs/CONFORMANCE.md), and [per-account design](docs/PER-ACCOUNT-DESIGN.md).

## Build and run

Build with `cargo build --locked --release`. Prebuilt 0cwa GHCR images are not published yet. Build a local image with `docker build -f Containerfile -t collie-barkup .`; replace `IMAGE` below with `collie-barkup`. The image runs `serve` by default and also accepts CLI subcommands:

```sh
docker run --rm -v barkup-data:/data IMAGE pair create --url https://backup.example
docker run --rm -v barkup-data:/data --mount type=bind,src=/path/to/token,dst=/run/secrets/barkup-token,readonly -e BARKUP_TOKEN_FILE=/run/secrets/barkup-token -p 127.0.0.1:18082:8082 IMAGE serve
```

Set `BARKUP_DATA` for archive storage and optionally `BARKUP_STATE_DIR` for private pairing and device state. Pairing creation requires `--url` or `BARKUP_URL`; there is no loopback URL fallback. `devices list` shows the device label and active/revoked state, and `devices revoke <id>` revokes a device. `healthcheck` probes `GET /health` on the configured listener and verifies HTTP `200` with `{"ready":true}`.

The service stages snapshot members, streams restores and supports resumable chunks for media and large snapshot members. Run `cargo test --locked --all-targets`, `python3 conformance/check.py`, and `BARKUP_BIN=target/debug/collie-barkup bash conformance/run.sh` for local verification.

## Private phone pairing

Keep the HTTP service on loopback (`BARKUP_BIND=127.0.0.1:18082`); the container default binds to all interfaces and must be overridden for phone mode. Set `BARKUP_PHONE_PORT=18083` for both
`serve` and `pair create --phone` to opt in to an additional HTTPS listener.
Leave this variable unset to disable phone access. Allow the chosen TCP port
only on trusted networks. The service follows changes to private IPv4
interfaces (RFC 1918 and 100.64.0.0/10, including Tailscale). These ranges
can include other VPNs and virtual adapters. No public tunnel is needed.

Add `--qr` to `pair create` to also draw the offer as a QR code on standard
error; standard output stays the same JSON. A phone offer makes a large code:
with one address it needs a terminal at least 97 columns wide and shows best
with 52 rows, and eight addresses need 113 columns. In a narrower terminal it
says so instead of drawing.

In a container, phone pairing needs host networking on a Linux host, a loopback
HTTP address and port 18083, the only port Collie on Android accepts. Run the
pairing commands inside the serving container, so the offer stays out of the
container logs:

```sh
docker run -d --name barkup --network host -v barkup-data:/data \
  -e BARKUP_BIND=127.0.0.1:18082 -e BARKUP_PHONE_PORT=18083 IMAGE
docker exec -it barkup /collie-barkup pair create --phone --qr
docker exec barkup /collie-barkup devices list
docker exec barkup /collie-barkup devices revoke ID
```

Show the one-time offer privately. The phone pins the exact DER certificate
from the QR and checks the name `barkup.invalid` before sending credentials.
The offer lists up to eight verified origins, shared address space first.
If every address changes, pair again. Protect the identity file in
`BARKUP_STATE_DIR` with the device state. Losing that identity requires
re-pairing.

Default offers share one archive store, including pruning rights. Only pair
devices for the same trusted account. For separate stores, add `--isolated`
for a new account or `--restore-device ID` to reconnect to that isolated store.

## Optional remote route

For an optional remote WebSocket relay through [Collie Whistle](https://github.com/0cwa/collie-whistle), with private phone access enabled, setting `BARKUP_TUNNEL_KEY` adds an
authenticated handoff on `127.0.0.1:18084`. Keep this port private. The
supervisor supplies the same fresh 64-character lowercase hex key to both
local services. The phone offer may include `tunnel`, the canonical public
HTTPS origin without a trailing slash. Only the supervisor adds that field.
The phone still verifies the exact paired certificate before sending
credentials over this route.

Both local services prove possession of the key before forwarding TLS.
Barkup sends the eight bytes `BARKUP01` and 32 random bytes. The local
forwarder sends 32 random bytes. Each side computes HMAC-SHA256 with the
ASCII hex key over its role label followed by both messages in wire order.
Barkup sends its `barkup/v1` proof first. The forwarder verifies that proof
and replies with its `whistle/v1` proof. Barkup accepts the phone TLS
handshake only after checking the response.

## Collie projects

- [Collie IM Android](https://github.com/0cwa/collieim-android) ([collie.im](https://collie.im), [F-Droid](https://repo.collie.im/))
- [Collie Desktop](https://github.com/0cwa/Collie-Desktop)
- [Collie Pack](https://github.com/0cwa/collie-pack)
- [CollieSocket](https://github.com/0cwa/colliesocket)
- [Collie Whistle](https://github.com/0cwa/collie-whistle)
- [Collie Howl](https://github.com/0cwa/collie-howl)
- [Collieglot](https://github.com/0cwa/Collieglot)
- [SpeechDog](https://github.com/0cwa/SpeechDog)
- [Collie release engineering](https://github.com/0cwa/collie-release-engineering)

## Community and contributing

Join the [Matrix room](https://matrix.to/#/#collieim:worldethicaldataforum.org) or ask questions in [Discussions](https://github.com/0cwa/collieim-android/discussions). Report issues and contribute pull requests on [GitHub](https://github.com/0cwa/collie-barkup/issues); report security vulnerabilities privately through [security advisories](https://github.com/0cwa/collie-barkup/security/advisories/new).

Run the CI checks locally:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --locked --bin collie-barkup
python3 conformance/check.py
BARKUP_BIN=target/debug/collie-barkup bash conformance/run.sh
```

Barkup is a CLI and daemon and has no UI translations or Weblate project. Help translate Collie IM Android on Hosted Weblate:

[![Translation status](https://hosted.weblate.org/widget/collie-im/svg-badge.svg)](https://hosted.weblate.org/engage/collie-im/?utm_source=widget)

Support Collie via [Liberapay](https://liberapay.com/Collie/) or [GitHub Sponsors](https://github.com/sponsors/0cwa).

## License

[AGPL-3.0-or-later](LICENSE).
