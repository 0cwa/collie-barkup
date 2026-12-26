#!/usr/bin/env bash
# Exercise the default entrypoint and a fresh volume, then extract the tested binary.
set -euo pipefail
engine=${ENGINE:-docker}
image=$1
binary=$2
volume=$("$engine" volume create)
cleanup() {
    if [[ -n ${cid:-} ]]; then "$engine" rm -f "$cid"; fi
    "$engine" volume rm "$volume"
}
trap cleanup EXIT
[[ $("$engine" image inspect --format '{{.Config.User}}' "$image") == 65532:65532 ]]
cid=$("$engine" run -d --memory=256m --cpus=1 -e BARKUP_TOKEN=ci-token \
    -p 127.0.0.1::8082 -v "$volume:/data" "$image")
url=http://$("$engine" port "$cid" 8082/tcp)
for _ in {1..30}; do
    if "$engine" exec "$cid" /collie-barkup healthcheck; then break; fi
    sleep 1
done
"$engine" exec "$cid" /collie-barkup healthcheck
"$engine" cp -a "$cid:/data" - | python3 -c '
import sys, tarfile
with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as archive:
    root = archive.next()
    if not root.isdir() or (root.uid, root.gid, root.mode) != (65532, 65532, 0o700):
        sys.exit(f"Unexpected data directory permissions: {root.uid}:{root.gid} {root.mode:o}")
    for member in archive:
        pass
'
curl -fsS "$url/health" | grep -q '"ready":true'
[[ $(curl -s -o /dev/null -w '%{http_code}' "$url/v1/files") == 401 ]]
curl -fsS "$url/v1/files" -H 'Authorization: Bearer ci-token' | grep -q '"files":{}'
logs=$("$engine" logs "$cid" 2>&1)
[[ $logs != *ci-token* ]]
"$engine" cp "$cid:/collie-barkup" "$binary"
