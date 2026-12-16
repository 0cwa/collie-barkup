---
name: verify-barkup
description: Run local verification checks for 0cwa/collie-barkup (fmt, strict clippy, unit tests, conformance schema + live binary suite, and container smoke).
---

# Verify `collie-barkup`

## Prerequisites
- Rust toolchain with `rustfmt` and `clippy` (use rustup toolchain in `~/.cargo/bin`; unset `RUSTC_WRAPPER` if `sccache` conflicts with rustup).
- Python 3.12+ for `conformance/check.py`; `bash` + `curl` for live binary conformance.

## Fast inner loop
```sh
cargo test --locked <test_name>
```

## Full local verification (matches `ci.yml`)
```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --locked --bin collie-barkup
python3 conformance/check.py
BARKUP_BIN=target/debug/collie-barkup bash conformance/run.sh
```

## Container smoke (optional when touching `Containerfile` or runtime config)
Build with `docker build -f Containerfile -t collie-barkup .` and verify `/v1/files` rejects missing auth and returns `{"files":{}}` with the configured bearer token.

## Repro-first and incident-to-check discipline
- Write a failing test or conformance case before fixing a bug (preserve archive bytes exactly; never log credentials, auth headers, request bodies, or pairing tokens).
- Any test run that collects 0 tests is a failure.
- Update this skill in the same PR when build, test, or conformance commands change.
