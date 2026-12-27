#!/bin/sh
# Use a disposable OS account whose home is different from the working
# directory. Service managers can start the CLI and daemon without HOME.
set -eu
[ -f /.dockerenv ] || exit 1
if [ "$(id -u)" = 0 ]; then
  useradd -M -d /tmp/service-home -U agentio-test
  install -d -m 700 -o agentio-test /tmp/service-home
  exec setpriv --reuid=agentio-test --regid=agentio-test --clear-groups sh "$0"
fi
unset HOME AGENTIO_HOME AGENTIO_TOKEN
export AGENTIO_NO_AUTO_UPDATE=1 NODE_ENV=test AGENTIO_PASSPHRASE='account home fixture passphrase'
r=$PWD/target/release/agentio
reference=$PWD/../src/index.ts
cd "$(mktemp -d)"
bun "$reference" vault init --no-migrate
bun "$reference" secrets profile add --profile demo
bun "$reference" secrets set SAMPLE before
test -s /tmp/service-home/.config/agentio/vault.path
for mode in unset empty; do
  if [ "$mode" = empty ]; then export HOME=''; fi
  bun "$reference" vault status --json >expected
  "$r" vault status --json >actual
  diff -u expected actual
  test "$("$r" secrets get SAMPLE)" = before
  AGENTIO_HOME=./other "$r" vault status --json | grep -q '"configured":false'
  HOME="$PWD/other" "$r" vault status --json | grep -q '"configured":false'
done
"$r" secrets set SAMPLE after
test "$(bun "$reference" secrets get SAMPLE)" = after
"$r" daemon start --json --host 127.0.0.1 --port 0 >events &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
for i in $(seq 1 100); do
  grep -q listening events && break
  kill -0 "$pid"
  sleep .1
done
grep -q listening events
test -s /tmp/service-home/.config/agentio/daemon.json
unset HOME
"$r" daemon status --json | grep -q '"running":true'
kill -TERM "$pid"
wait "$pid"
trap - EXIT
test ! -e /tmp/service-home/.config/agentio/daemon.json
test ! -e .config
echo 'Non-root account home, vault handoff, overrides and daemon discovery passed'
