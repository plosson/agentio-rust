#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config"
case "$(uname -m)" in aarch64) arch=arm64;; x86_64) arch=x64;; *) exit 1;; esac
cd /dist
sha256sum -c "SHA256SUMS-linux-$arch"
cp "agentio-linux-$arch" "$HOME/agentio"
cp "agentio-session-linux-$arch" "$HOME/agentio-session"
cd "$HOME"
./agentio --version
AGENTIO_PASSPHRASE="temporary distribution smoke test" ./agentio vault init --no-migrate
state="$AGENTIO_HOME/update-check.json"
test ! -f "$state"
# The network is disabled. A due check fails once, and the command still runs.
unset AGENTIO_NO_AUTO_UPDATE
./agentio --help >/dev/null
./agentio daemon status >/dev/null 2>&1 || true
CI=1 ./agentio logout >/dev/null
AGENTIO_AUTO_UPDATED=1 ./agentio logout >/dev/null
test ! -f "$state"
lock="$AGENTIO_HOME/update.lock"
echo 12345 > "$lock"
./agentio docs --format json >docs.json 2>warning
test ! -s warning
test ! -f "$state"
test "$(cat "$lock")" = 12345
touch -d "11 minutes ago" "$lock"
./agentio docs --format json >docs.json 2>warning
test ! -e "$lock"
test -s docs.json
test -s "$state"
grep -q 'automatic update skipped' warning
./agentio logout >/dev/null 2>warning
test ! -s warning
{ printf '{"key":"%064d","offline":true}\n' 1; echo '{"op":"contacts"}'; } |
    timeout 15 ./agentio-session >out
grep -q '"result":\[\]' out
echo 'Paired release checksums, CLI and encrypted offline worker passed'
