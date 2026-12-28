#!/bin/sh
set -eu
test -f /.dockerenv
mkdir /tmp/previous
tar -xf - -C /tmp/previous
# Reuse the cached build dependencies, with the old source and lockfile.
cargo test --manifest-path /tmp/previous/Cargo.toml --target-dir "$PWD/target" \
    --locked --offline --release --no-run --message-format=json >/tmp/artifacts
RUST_TEST_BIN=$(sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' /tmp/artifacts)
test -x "$RUST_TEST_BIN"
export RUST_TEST_BIN
exec bun tests/upgrade.ts
