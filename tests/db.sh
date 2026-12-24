#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" AGENTIO_PASSPHRASE='docker test fixture passphrase'
r() { ./target/release/agentio "$@"; }
ts() { bun ../src/index.ts "$@"; }
compare() {
  r "$@" > "$HOME/r"
  ts "$@" > "$HOME/b"
  diff -u "$HOME/b" "$HOME/r"
}
r vault init --no-migrate
compare usage --json
printf 'sqlite://%s/data.db\n' "$HOME" | r sql profile add --profile demo
r sql query 'CREATE TABLE records (id INTEGER PRIMARY KEY, label TEXT)' >/dev/null
r sql query "INSERT INTO records (label) VALUES ('first'),('second')" >/dev/null
r sql profile update --profile demo --read-only
if r sql query "INSERT INTO records (label) VALUES ('hidden')"; then exit 1; fi
if r sql query 'PRAGMA query_only=OFF; DELETE FROM records'; then exit 1; else [ $? = 2 ]; fi
normalize() { sed -E 's/untrusted-data-[a-f0-9-]+/untrusted-data-ID/g'; }
query="SELECT id,label,'; commit' AS quoted,NULL AS nothing_here FROM records ORDER BY id"
printf '%s' "$query" | r sql query --limit 1 > "$HOME/raw"
normalize < "$HOME/raw" > "$HOME/r"
ts sql query "$query" --limit 1 > "$HOME/raw"
normalize < "$HOME/raw" > "$HOME/b"
diff -u "$HOME/b" "$HOME/r"
grep -q 'showing first 1 of 2 rows' "$HOME/r"
r profile rename sql demo renamed
for group in command service profile day key machine; do
  compare usage --by "$group" --json
done
compare usage
r usage --by profile --json | grep -q 'sql/renamed'
if grep -a -q 'first\|hidden\|sqlite://' "$AGENTIO_HOME/usage.db"; then exit 1; fi
echo 'SQL, read-only isolation and usage report interoperability checks passed'
