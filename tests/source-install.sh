#!/bin/sh
# Exercise the dashboard's Cargo command against the real two-package tree
# in a disposable, offline Git repository. Keep both projects independent.
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" CARGO_TARGET_DIR=/work/session/target
cd /work/source
# Cargo requires a cached checkout for --offline, even for file:// URLs.
# Use a dependency-free package to populate it without contacting crates.io.
mkdir -p preload/src
printf '[package]\nname="preload"\nversion="0.1.0"\nedition="2024"\n' >preload/Cargo.toml
echo 'fn main() {}' >preload/src/main.rs
git init -q
git add Cargo.toml Cargo.lock catalog.json src vendor session preload
git -c user.name=fixture -c user.email=fixture@example.invalid commit -qm fixture
cargo install --root "$HOME/cache" --git "file://$PWD" preload
cargo install --locked --offline --root "$HOME" --git "file://$PWD" agentio agentio-session -j 4
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
test "$("$HOME/bin/agentio" --version)" = "$version"
cd "$HOME"
export AGENTIO_PASSPHRASE="isolated source build test"
"$HOME/bin/agentio" vault init --no-migrate >/dev/null
echo "sqlite://$HOME/test.db" | "$HOME/bin/agentio" sql profile add --profile demo >/dev/null 2>&1
"$HOME/bin/agentio" sql query 'SELECT sqrt(4) AS root, median(3) AS med, percentile(2,50) AS p, ?40000 AS unset' | grep -q '"root": 2'
"$HOME/bin/agentio" sql query 'CREATE TABLE queue (id INTEGER PRIMARY KEY)' >/dev/null
"$HOME/bin/agentio" sql query 'INSERT INTO queue VALUES(1),(2)' >/dev/null
"$HOME/bin/agentio" sql query 'DELETE FROM queue RETURNING id ORDER BY id DESC LIMIT 1' | grep -q '"id": 2'
{ printf '{"key":"%064d","offline":true}\n' 1; echo '{"op":"contacts"}'; } |
  timeout 15 ./bin/agentio-session >out
grep -q '"result":\[\]' out
echo "Cargo installed the Rust CLI and encrypted session worker together"
