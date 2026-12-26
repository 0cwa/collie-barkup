# Deploy Collie Barkup on Linux

Choose Docker Compose or rootless Podman Quadlet. Run the commands from the repository root as the account managing Barkup. Both examples disable pulls at startup.

To use [Barkup v0.1.0](https://github.com/0cwa/collie-barkup/releases/tag/v0.1.0) on `linux/amd64` or `linux/arm64`, replace the `export IMAGE` and build lines in your chosen example with the following commands. Continue with token setup on first install.

```sh
export IMAGE=ghcr.io/0cwa/collie-barkup:v0.1.0
docker pull "$IMAGE"  # For Quadlet, use podman pull "$IMAGE" instead.
```

Both run as 65532:65532 with a read-only root filesystem, no capabilities and no privilege escalation. The image listens on port 8082 inside the container. Only `127.0.0.1:18082` is published on the host. Keep other containers off Barkup's network and use a trusted host. Local processes can reach the HTTP listener. For direct private phone mode see the [separate networking instructions](../README.md#private-phone-pairing).

## Docker Compose

Use a local rootful Docker Engine with default UID mapping and the Docker Compose plugin. Require [Engine 28.0.0 or newer for loopback isolation](https://docs.docker.com/engine/network/port-publishing/#publishing-ports), or [28.3.3 or newer with firewalld](https://docs.docker.com/engine/release-notes/28/#2833) to keep that isolation after a firewall reload.

Use a supported Compose plugin **2.39.1 or newer**. Compose 2.39.1 uses the [Docker 28.3.2 SDK](https://github.com/docker/compose/blob/v2.39.1/go.mod#L20), which can negotiate an [API version supported by Engine 28 and 29](https://docs.docker.com/reference/api/engine/#api-version-matrix). The example uses a [project name](https://github.com/compose-spec/compose-go/blob/v2.8.1/schema/compose-spec.json#L15), [`ro,Z` bind options](https://github.com/docker/compose/blob/v2.39.1/pkg/compose/create.go#L862-L879) and [`up --wait`](https://github.com/docker/compose/blob/v2.39.1/cmd/compose/up.go#L172). For rootless operation use Quadlet below.

Build locally or pull the release image above, then provision the static bearer token **once**. The private parent directory belongs to you. Only the dedicated file is relabeled for SELinux and mounted read-only. File bind mounts retain host ownership, so a mode 0400 file owned by your login would be unreadable by Barkup.

```sh
export IMAGE=collie-barkup:local
docker build -f Containerfile -t "$IMAGE" .
(
  set -eu
  umask 077
  mkdir -p "$HOME/.config"
  cd "$HOME/.config"
  mkdir barkup-compose
  openssl rand -hex 32 > barkup-compose/token
  chmod 0400 barkup-compose/token
  sudo chown 65532:65532 barkup-compose/token
)
```

The second `mkdir` deliberately fails if the directory exists. Resolve any provisioning errors before starting. Keep the same `IMAGE` export for later Compose commands.

```sh
docker compose -f deploy/compose.yml config -q
docker compose -f deploy/compose.yml up -d --wait
docker compose -f deploy/compose.yml ps
docker compose -f deploy/compose.yml exec barkup /collie-barkup healthcheck
```

## Rootless Podman Quadlet

Use Podman **4.7.0 or newer**, cgroup v2, a systemd user session and subordinate UID/GID ranges covering container ID 65532. The [4.4 generator](https://github.com/containers/podman/blob/v4.4.0/pkg/systemd/quadlet/quadlet.go) supports the basic isolation and port settings. [4.5](https://github.com/containers/podman/blob/v4.5.0/pkg/systemd/quadlet/quadlet.go) added health checks and `Secret=`, [4.6](https://github.com/containers/podman/blob/v4.6.0/pkg/systemd/quadlet/quadlet.go) added `Pull=`, and [4.7](https://github.com/containers/podman/blob/v4.7.0/pkg/systemd/quadlet/quadlet.go) added `VolumeName=`.

Run without sudo. Podman maps the [secret's owner and mode](https://github.com/containers/podman/blob/v4.7.0/docs/source/markdown/options/secret.md) inside the container. The empty named volume inherits the image's private `/data` permissions. Do not chown host files to the unmapped numeric ID. The [JSON health command](https://github.com/containers/podman/blob/v4.7.0/docs/source/markdown/options/health-cmd.md) runs directly because the image has no shell.

```sh
export IMAGE=localhost/collie-barkup:local
podman build --format docker -f Containerfile -t "$IMAGE" .
# First install only. Keep the secret across upgrades.
openssl rand -hex 32 | podman secret create barkup-token -
```

Render the image reference before installing the units. Quadlet does not perform Compose interpolation. Use the same image reference when rebuilding.

```sh
(
  set -eu
  units="${XDG_CONFIG_HOME:-$HOME/.config}/containers/systemd"
  mkdir -p "$units"
  cp deploy/quadlet/collie-barkup.volume "$units/"
  sed "s|@IMAGE@|${IMAGE:?Set IMAGE first}|g" deploy/quadlet/collie-barkup.container > "$units/collie-barkup.container"
  systemctl --user daemon-reload
  systemctl --user restart collie-barkup.service
  timeout 120s sh -c 'until podman healthcheck run collie-barkup; do sleep 2; done'
)
```

Opening existing data can take time. If Barkup is still unhealthy after two minutes, `timeout` exits with status 124. Check the service before continuing.

The generated service starts with your user manager. For startup before login, have the administrator enable lingering for this account.

## Verify and maintain

```sh
curl -fsS http://127.0.0.1:18082/health
curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:18082/v1/files
```

Expect `{"ready":true}` and `401`. Back up the entire named volume (`collie-barkup_data` for Compose or `collie-barkup-data` for Podman) with the service stopped. Preserve ownership and permissions, including private device state. Keep the static token private and separate from backups. Avoid `down -v` and volume pruning. After replacing the token, recreate the container with Compose `up -d --wait --force-recreate` or restart the Quadlet service so the new mount is loaded.

## HTTPS and pairing

On the same host, use a supported release of [Caddy](reverse-proxy/Caddyfile.example) **2.5.0 or newer** or [nginx](reverse-proxy/nginx.conf.example) **1.7.11 or newer**. Earlier Caddy releases can log unredacted `Authorization` headers even on handled upstream errors. Keep [credential redaction](https://github.com/caddyserver/caddy/blob/v2.5.0/modules/caddyhttp/marshalers.go) enabled. nginx needs [`proxy_request_buffering off`](https://nginx.org/en/docs/http/ngx_http_proxy_module.html#proxy_request_buffering) for streaming uploads.

Replace the hostname and, for nginx, supply certificate paths. Validate with `caddy validate --config /etc/caddy/Caddyfile` or `nginx -t` before reloading. Keep access and debug logging disabled, including on any outer proxy. The nginx example also discards virtual-host errors because they can include request URLs.

Forward only `/v1/`, including `POST /v1/pair/redeem`. Keep `/health` and token-file probes local. Preserve `Authorization`, `Range`, `Content-Range` and `Upload-Offset` in transit. Allow 34 MiB requests and streaming in both directions. PATCH chunks can be 32 MiB. Check that public `/health` returns 404 and unauthenticated `/v1/files` returns 401.

Run **one** pairing command in a private terminal. The one-time offer and QR code grant access. Keep them out of logs and use a separate offer for each device.

```sh
docker compose -f deploy/compose.yml exec barkup /collie-barkup pair create --url https://backup.example.com --qr
# Or with Quadlet
podman exec -it collie-barkup /collie-barkup pair create --url https://backup.example.com --qr
```

For an isolated account, save the device ID, server URL and backup decryption key in a separately protected recovery copy. To pair a replacement phone, add `--restore-device ID` with the old device ID to the pairing command. The phone still needs the saved key to decrypt the backup. Barkup cannot recover a lost key. See [per-account recovery](../docs/PER-ACCOUNT-DESIGN.md).

See [device management](../INSTALL.md#pair-and-manage-devices) for isolated accounts and revocation.
