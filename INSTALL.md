# Install Collie Barkup

Use this guide to install Collie Barkup as a standalone binary and system-wide systemd service. For container builds, see [README.md](README.md).

## Install the binary with a dedicated user

Collie Barkup is a standalone static Rust binary with no external runtime dependencies. Run it under a dedicated unprivileged account (`collie-barkup`) with private data and state directories under `/var/lib/collie-barkup`.

#### Create a dedicated account

Create the `collie-barkup` system user and primary group:

```console
# useradd -r -M -s /usr/sbin/nologin collie-barkup
```

#### Install the binary

Run the commands marked `#` as root.

**Option 1: Pre-built static Linux binary (recommended)**

Tagged Collie Barkup releases publish pre-built static `linux-amd64` and `linux-arm64` archives plus `SHA256SUMS` on [GitHub Releases](https://github.com/0cwa/collie-barkup/releases):

```console
$ VERSION=v0.1.0 # replace with the latest tag from GitHub Releases
$ ARCH=amd64     # or arm64
$ curl -fLO "https://github.com/0cwa/collie-barkup/releases/download/${VERSION}/collie-barkup-${VERSION}-linux-${ARCH}.tar.gz"
$ curl -fLO "https://github.com/0cwa/collie-barkup/releases/download/${VERSION}/SHA256SUMS"
$ sha256sum --ignore-missing -c SHA256SUMS
$ tar -xzf "collie-barkup-${VERSION}-linux-${ARCH}.tar.gz"
# install -m 0755 "collie-barkup-${VERSION}-linux-${ARCH}/collie-barkup" /usr/local/bin/collie-barkup
```

**Option 2: Build from source**

To build Collie Barkup from source instead, install [Rust and Cargo](https://www.rust-lang.org/tools/install) and a C linker toolchain (for example, `build-essential` on Debian):

```console
$ git clone https://github.com/0cwa/collie-barkup.git
$ cd collie-barkup
$ cargo build --release --locked
# install -m 0755 target/release/collie-barkup /usr/local/bin/collie-barkup
```

## Quick start (single-user / systemd user service)

For a single-user installation managed by your own systemd user session, run `collie-barkup init` after installing the binary:

```console
$ collie-barkup init --systemd-user --enable
```

`init` is idempotent and fail-closed: it never overwrites an existing token, environment file, or unit file, and rejects symlinks or unsafe directory/file permissions. On a fresh host it creates:

- Config directory (`$XDG_CONFIG_HOME/collie-barkup` or `~/.config/collie-barkup`, mode `0700`)
- Data directory (`$XDG_DATA_HOME/collie-barkup` or `~/.local/share/collie-barkup`, mode `0700`)
- Static bearer token (`<config-dir>/token`, mode `0600`; 64 lowercase hex characters, never printed to stdout or stderr)
- Environment file (`<config-dir>/env`, mode `0600`) containing `BARKUP_DATA`, `BARKUP_BIND` (default `127.0.0.1:18082`), `BARKUP_TOKEN_FILE`, and `BARKUP_STATE_DIR` (when `--state-dir` is set separately)
- Systemd user unit (`$XDG_CONFIG_HOME/systemd/user/collie-barkup.service` or `~/.config/systemd/user/collie-barkup.service`, mode `0644`) with `UMask=0077`, `NoNewPrivileges=yes`, and `MemoryMax=512M`

With `--enable`, `init` runs `systemctl --user daemon-reload`, starts `collie-barkup.service`, verifies the running service owns the configured listening socket and probes `GET /health` for HTTP `200` with `{"ready":true}`, and then enables the unit. Pass `--config-dir`, `--data-dir`, `--state-dir`, or `--bind` to customize paths or the listen address, and inspect the service at any time with:

```console
$ systemctl --user status collie-barkup.service
$ collie-barkup healthcheck
```

For file-based tokens, `--enable` also asks the running service to compare the token file with the token loaded at startup. The probe sends no credentials. After changing the token or upgrading an older service, restart the unit before retrying. If setup fails, `init` never stops the unit because another process may have started it concurrently. Check the unit status before stopping it manually.

If you used a custom `--bind`, pass the matching `BARKUP_BIND` when running `collie-barkup healthcheck`. The probe accepts up to 4096 bytes including headers and requires a fixed-length or close-delimited response.

## Install systemd service (system-wide)

Install [collie-barkup.service](collie-barkup.service) from either the extracted release directory (`collie-barkup-${VERSION}-linux-${ARCH}/`) or the repository checkout, then reload systemd:

```console
# From the extracted release archive:
# install -m 0644 "collie-barkup-${VERSION}-linux-${ARCH}/collie-barkup.service" /etc/systemd/system/
# Or from a source checkout:
# install -m 0644 collie-barkup.service /etc/systemd/system/
# systemctl daemon-reload
```

### Create the configuration directory and static token

Create `/etc/collie-barkup` with mode `0700` and generate a `0600` bearer token in `/etc/collie-barkup/token`:

```console
# install -d -o root -g root -m 0700 /etc/collie-barkup
# (umask 077 && openssl rand -hex 32 > /etc/collie-barkup/token)
```

If `openssl` is not installed, generate the token from `/dev/urandom`:

```console
# (umask 077 && head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > /etc/collie-barkup/token && printf '\n' >> /etc/collie-barkup/token)
```

The unit loads `/etc/collie-barkup/token` through systemd's `LoadCredential=barkup-token:/etc/collie-barkup/token` and passes it to the service via `BARKUP_TOKEN_FILE=%d/barkup-token`. The service process never needs read access to `/etc/collie-barkup/token` directly. The token must be non-empty printable ASCII without whitespace (trailing newlines are trimmed).

### Storage and optional environment overrides

The bundled unit sets:

- `BARKUP_DATA=/var/lib/collie-barkup` (created by systemd via `StateDirectory=collie-barkup` with `StateDirectoryMode=0700` owned by `collie-barkup:collie-barkup`).
- `BARKUP_BIND=127.0.0.1:18082` (loopback HTTP listener).
- `BARKUP_TOKEN_FILE=%d/barkup-token` (from `LoadCredential=`).

`BARKUP_STATE_DIR` defaults to `BARKUP_DATA` and holds private pairing and device state (`.devices.json` and, in phone mode, `.phone-identity.json`). To keep state separate from archive blobs, or to adjust limits, create an optional `/etc/collie-barkup/env` file (`EnvironmentFile=-/etc/collie-barkup/env`):

```ini
# Optional overrides for collie-barkup.service
# BARKUP_STATE_DIR=/var/lib/collie-barkup
# BARKUP_BIND=127.0.0.1:18082
# BARKUP_PHONE_PORT=18083
# BARKUP_MAX_BYTES=107374182400
# BARKUP_RETENTION=2
```

Set `/etc/collie-barkup/env` to `0600` owned by `root:root`. Always use absolute paths for `BARKUP_DATA`, `BARKUP_STATE_DIR`, and `BARKUP_TOKEN_FILE`. The unit intentionally omits `WorkingDirectory=` so relative paths are never silently resolved.

### Start and verify the service

Enable and start the service:

```console
# systemctl enable --now collie-barkup.service
# systemctl status collie-barkup.service
```

Verify the listener is ready using either the built-in healthcheck subcommand or `/health`:

```console
$ /usr/local/bin/collie-barkup healthcheck
$ curl -fsS http://127.0.0.1:18082/health
{"ready":true}
```

If you changed `BARKUP_BIND` in `/etc/collie-barkup/env`, pass the matching `BARKUP_BIND` when running `collie-barkup healthcheck`.

## Pair and manage devices

Run pairing and device management commands as the `collie-barkup` user with `BARKUP_DATA=/var/lib/collie-barkup` (and `BARKUP_STATE_DIR` if overridden) so `.devices.json` and account directories keep `collie-barkup` ownership:

```console
# sudo -u collie-barkup env BARKUP_DATA=/var/lib/collie-barkup /usr/local/bin/collie-barkup pair create --url https://backup.example --qr
# sudo -u collie-barkup env BARKUP_DATA=/var/lib/collie-barkup /usr/local/bin/collie-barkup devices list
# sudo -u collie-barkup env BARKUP_DATA=/var/lib/collie-barkup /usr/local/bin/collie-barkup devices revoke <device-id>
```

- `pair create` prints a single-line JSON bootstrap offer to standard output (valid for 10 minutes; requires `--url`, `BARKUP_URL`, or `--phone`) and `--qr` draws the offer as a QR code on standard error.
- Add `--isolated` to create a separate per-account backup namespace, or `--restore-device <device-id>` to pair a replacement device into an existing isolated namespace.
- `devices list` prints each device ID, sanitized label, and `active` or `revoked` status. `devices revoke <device-id>` revokes that device's bearer token.

### Optional direct private HTTPS phone mode

For direct local or VPN (RFC 1918 and `100.64.0.0/10`, including Tailscale) pairing with [Collie IM](https://github.com/0cwa/collieim-android) without a public reverse proxy:

1. Keep `BARKUP_BIND=127.0.0.1:18082` on loopback (phone mode refuses to start on a non-loopback HTTP bind).
2. Add `BARKUP_PHONE_PORT=18083` to `/etc/collie-barkup/env` (Collie on Android only accepts port `18083` for direct private phone pairing).
3. Restart the service and allow TCP port `18083` only on trusted private interfaces:

   ```console
   # systemctl restart collie-barkup.service
   ```

4. Generate a phone pairing offer while the service is running:

   ```console
   # sudo -u collie-barkup env BARKUP_DATA=/var/lib/collie-barkup BARKUP_PHONE_PORT=18083 /usr/local/bin/collie-barkup pair create --phone --qr
   ```

Protect `.phone-identity.json` in `BARKUP_STATE_DIR` along with `.devices.json`; losing it requires re-pairing devices.

## Reverse proxy

Keep `BARKUP_BIND=127.0.0.1:18082` bound to loopback and terminate TLS at a reverse proxy (for example, Nginx or Caddy) when serving clients over HTTPS.

Disable request buffering and raise the maximum request body size above the service's 34 MiB per-request limit (chunked uploads send up to 32 MiB per `PATCH`) so large backups stream without failing or timing out. For Nginx:

```nginx
location / {
    proxy_pass http://127.0.0.1:18082;
    proxy_request_buffering off;
    client_max_body_size 35m;
    proxy_set_header Host $host;
}
```
