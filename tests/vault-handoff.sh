#!/bin/sh
# Run in three separate containers with only the disposable home shared.
set -eu
[ -f /.dockerenv ] || exit 1
export HOME=/tmp/handoff NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" AGENTIO_PASSPHRASE='synthetic handoff passphrase'
url=http://127.0.0.1:18437
case "$1" in
  seed|rollback) cli() { bun /work/src/index.ts "$@"; } ;;
  upgrade)
    if command -v bun; then exit 1; fi
    cli() { /usr/local/bin/agentio "$@"; } ;;
  *) exit 1 ;;
esac
remote() (
  unset AGENTIO_PASSPHRASE
  export AGENTIO_HOME=/tmp/client AGENTIO_TOKEN="$(cat "$HOME/reader")"
  cli "$@"
)
if [ "$1" = seed ]; then
  cli vault init --no-migrate
  cli secrets profile add --profile original
  cli secrets set SAMPLE before --profile original
  cli secrets profile add --profile hidden
  cli secrets set PRIVATE private --profile hidden
  cli key create reader --profiles secrets/original --url "$url" --read-only >"$HOME/reader"
  printf 'sqlite://%s/data.db\n' "$HOME" | cli sql profile add --profile local
  cli sql query "CREATE TABLE handoff AS SELECT 17 AS value"
elif [ "$1" = upgrade ]; then
  test "$(cli secrets get SAMPLE --profile original)" = before
  cli sql query 'SELECT value FROM handoff' | grep -q '"value": 17'
  cli sql query 'UPDATE handoff SET value=42'
  cli profile rename secrets original renamed
  cli secrets set SAMPLE after --profile renamed
  cli usage --by profile --json | grep -q 'secrets/renamed'
else
  cli sql query 'SELECT value FROM handoff' | grep -q '"value": 42'
  test "$(cli secrets get PRIVATE --profile hidden)" = private
  cli usage --by key --json | grep -q reader
  # One successful read on each side of the upgrade, both attributed to
  # the renamed profile. Check before the rollback client adds its own.
  bun -e '
    import {Database} from "bun:sqlite";
    const db = new Database(process.env.AGENTIO_HOME + "/usage.db", {readonly:true});
    const rows = db.query("SELECT profile FROM events WHERE key_name=? AND outcome=?").all("reader","ok");
    if (rows.length !== 2 || rows.some(row => row.profile !== "renamed")) throw Error(JSON.stringify(rows));
  '
fi
# Keep the address identical across network namespaces so the original
# scoped key must survive both the implementation change and profile rename.
start() {
  set -- daemon start --json --host 127.0.0.1 --port 18437
  if command -v bun >/dev/null; then exec bun /work/src/index.ts "$@"; fi
  exec /usr/local/bin/agentio "$@"
}
start >/tmp/events &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
for i in $(seq 1 100); do
  grep -q listening /tmp/events && break
  kill -0 "$pid"
  sleep .1
done
grep -q listening /tmp/events
if [ "$1" = seed ]; then
  test "$(remote secrets get SAMPLE --profile original)" = before
else
  test "$(remote secrets get SAMPLE --profile renamed)" = after
  if remote secrets set SAMPLE forbidden --profile renamed 2>/tmp/write; then exit 1; else test "$?" = 2; fi
  grep -q PERMISSION_DENIED /tmp/write
  test "$(cli secrets get SAMPLE --profile renamed)" = after
fi
if remote secrets get PRIVATE --profile hidden 2>/tmp/hidden; then exit 1; fi
grep -q PROFILE_NOT_FOUND /tmp/hidden
kill -TERM "$pid"
wait "$pid"
trap - EXIT
grep -q stopped /tmp/events
echo "Vault handoff $1 passed"
