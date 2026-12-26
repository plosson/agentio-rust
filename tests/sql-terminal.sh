#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" AGENTIO_PASSPHRASE='docker sql test passphrase'
r() { ./target/release/agentio "$@"; }
r vault init --no-migrate >/dev/null
bun tests/answer-terminal.ts './target/release/agentio sql profile add --interactive --profile test' 'Database type' 3 'Database file path' "$HOME/data.db" > "$HOME/out"
grep -q 'Connected to: localhost/' "$HOME/out"
r sql query 'SELECT 123 AS answer' | grep -q '"answer": 123'
printf 'postgres://sample:fixture-password@127.0.0.1:1/db\n' > "$HOME/url"
if r sql profile add --profile broken < "$HOME/url" > "$HOME/error" 2>&1; then exit 1; fi
grep -q 'Failed to connect to sample@127.0.0.1/db' "$HOME/error"
if grep -q 'fixture-password' "$HOME/error"; then exit 1; fi
echo 'Interactive SQL setup and password redaction passed'
