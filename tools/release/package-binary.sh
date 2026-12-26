#!/usr/bin/env bash
# Package the executable extracted from the tested scratch image.
set -euo pipefail
export LC_ALL=C
umask 022
[[ $# == 4 ]] || { echo "Usage: $0 amd64|arm64 TAG BINARY OUTPUT_DIR" >&2; exit 2; }
arch=$1 tag=$2 binary=$3 out=$4
case "$arch" in
    amd64) machine='Advanced Micro Devices X86-64' ;;
    arm64) machine='AArch64' ;;
    *) echo "Unsupported architecture" >&2; exit 2 ;;
esac
repo=$(cd "$(dirname "$0")/../.." && pwd)
python3 "$repo/tools/release/check-tag.py" "$tag"
[[ -f "$binary" && -x "$binary" ]]
elf=$(readelf -Whld -- "$binary")
if ! grep -Eq "Machine: +$machine$" <<<"$elf" || grep -Eq 'INTERP|NEEDED' <<<"$elf"; then
    echo "Expected a static linux/$arch executable" >&2
    exit 1
fi

mkdir -p "$out"
stage=$(mktemp -d "$out/.stage.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
name="collie-barkup-$tag-linux-$arch"
mkdir "$stage/$name"
install -m 0755 "$binary" "$stage/$name/collie-barkup"
install -m 0644 "$repo"/{LICENSE,INSTALL.md,collie-barkup.service} "$stage/$name/"
tar --format=gnu --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
    -C "$stage" -cf - "$name" | gzip -n > "$out/$name.tar.gz"
(cd "$out" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
