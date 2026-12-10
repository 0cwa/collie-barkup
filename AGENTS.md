# Collie Barkup agent notes

- Keep the binary standalone; do not add dependencies on other Collie projects.
- Preserve Android archive bytes exactly and reject malformed or unsupported manifests.
- Store uploads and snapshots under the configured data directory; protect published media from overwrite.
- Do not log credentials, authorization headers, request bodies, or pairing tokens.
- Use `agent-heavy --` for builds and full test runs, with a persistent shared Cargo target directory.
- Checks: `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked --all-targets`, `python3 conformance/check.py`, and `BARKUP_BIN=target/debug/collie-barkup bash conformance/run.sh` after `cargo build --locked --bin collie-barkup`. A test run that collected 0 tests failed.
- This repo is public. Name only projects with a public repo, or Collie Pack, and describe anything else generically ("the push provider", "the distributor").
