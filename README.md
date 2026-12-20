# Collie Barkup

Standalone encrypted V2 backup sidecar and wire contract (`contracts/backup/v1`) for Collie.

## Build and run

Build with `cargo build --locked --release`. The container image runs `serve` by default and also accepts CLI subcommands:

```sh
docker run --rm -v barkup-data:/data IMAGE pair create --url https://backup.example
docker run --rm -v barkup-data:/data --mount type=bind,src=/path/to/token,dst=/run/secrets/barkup-token,readonly -e BARKUP_TOKEN_FILE=/run/secrets/barkup-token -p 8082:8082 IMAGE serve
```

Set `BARKUP_DATA` for archive storage and optionally `BARKUP_STATE_DIR` for private pairing and device state. Pairing creation requires `--url` or `BARKUP_URL`; there is no loopback URL fallback. `devices list` shows the device label and active/revoked state, and `devices revoke <id>` revokes a device. `healthcheck` performs a short TCP check against the configured listener.

The service stages snapshot members, streams restores and supports resumable chunks for media and large snapshot members. Run `cargo test --locked --all-targets`, `python3 conformance/check.py`, and `BARKUP_BIN=target/debug/collie-barkup bash conformance/run.sh` for local verification.

## Private phone pairing

Keep the HTTP service on loopback. Set `BARKUP_PHONE_PORT=18083` for both
`serve` and `pair create --phone` to opt in to an additional HTTPS listener.
Leave this variable unset to disable phone access. Allow the chosen TCP port
only on trusted networks. The service follows changes to private IPv4
interfaces (RFC 1918 and 100.64.0.0/10, including Tailscale). These ranges
can include other VPNs and virtual adapters. No public tunnel is needed.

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

With private phone access enabled, setting `BARKUP_TUNNEL_KEY` adds an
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
