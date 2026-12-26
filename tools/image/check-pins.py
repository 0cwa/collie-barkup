"""Offline cross-check of the registry index, Containerfile and workflow pins."""
import hashlib
import json
import re
from pathlib import Path

root = Path(__file__).resolve().parents[2]
pins = json.loads((root / "images/base-pins.json").read_text())


def require(ok, message):
    if not ok:
        raise SystemExit(message)


builder = pins["builder"]
raw = (root / builder["manifest_file"]).read_bytes()
digest = "sha256:" + hashlib.sha256(raw).hexdigest()
require(digest == builder["index_digest"], "Builder index digest mismatch")
platforms = {
    (m["platform"]["os"], m["platform"]["architecture"])
    for m in json.loads(raw)["manifests"]
    if re.fullmatch("sha256:[0-9a-f]{64}", m["digest"])
}
require({("linux", "amd64"), ("linux", "arm64")} <= platforms, "Missing native builder")
require(builder["repository"] == "docker.io/library/rust", "Unexpected builder")
require(builder["tag"] == "1.90.0-alpine", "Expected Rust 1.90.0 Alpine")
image = f"{builder['repository']}:{builder['tag']}@{digest}"
container = (root / "Containerfile").read_text()
stages = re.findall(r"^\s*FROM\s+(.+)$", container, re.I | re.M)
require(stages == [image + " AS build", "scratch"], "Containerfile base drift")

require(re.fullmatch(r"v\d+\.\d+\.\d+", pins["buildx"]), "Invalid Buildx version")
require(re.fullmatch(r"docker\.io/moby/buildkit:v\d+\.\d+\.\d+@sha256:[a-f0-9]{64}",
                     pins["buildkit"]), "Invalid BuildKit pin")
actions = set()
for name in ("ci", "release"):
    workflow = (root / f".github/workflows/{name}.yml").read_text()
    uses = re.findall(r"^\s*(?:-\s+)?uses:\s*(\S+)", workflow, re.M)
    for action in uses:
        if name == "release" and action == "./.github/workflows/ci.yml":
            continue
        repo, _, sha = action.partition("@")
        require(re.fullmatch("[a-f0-9]{40}", sha) and pins["actions"].get(repo) == sha,
                f"{name}: unexpected action {action}")
        actions.add(repo)
    setup = "docker/setup-buildx-action"
    require(f"{setup}@{pins['actions'][setup]}" in uses,
            f"{name}: missing Buildx setup")
    for key, value in (("version", pins["buildx"]), ("driver-opts", "image=" + pins["buildkit"])):
        require(re.findall(rf"^\s*{key}: (.+)$", workflow, re.M) == [value],
                f"{name}: {key} drift")
    require("run: python3 tools/image/check-pins.py" in workflow, f"{name}: missing pin check")
    if name == "release":
        require("./.github/workflows/ci.yml" in uses, "Release must reuse CI builds")
    else:
        native = re.findall(r"- runner: (\S+)\s+arch: (\S+)", workflow)
        require(native == [("ubuntu-24.04", "amd64"), ("ubuntu-24.04-arm", "arm64")],
                "CI native platform matrix drift")
        require("--file Containerfile" in workflow and "RUSTUP_TOOLCHAIN: 1.90.0" in workflow,
                "CI build drift")
require(actions == pins["actions"].keys(), "Unused action pin")
print("Builder index, native platforms, CI and release pins match")
