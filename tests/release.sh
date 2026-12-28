#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
# Never attempt a real pairing or update outside the isolated test network.
# Docker may expose dormant tunnel interfaces even with --network none.
for flags in /sys/class/net/*/flags; do
    [ "$flags" = /sys/class/net/lo/flags ] && continue
    test "$(( $(cat "$flags") & 1 ))" = 0
done
export HOME="$(mktemp -d)" AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config"
case "$(uname -m)" in aarch64) arch=arm64;; x86_64) arch=x64;; *) exit 1;; esac
cd /dist
# sha256sum -c alone also accepts a manifest missing one of the downloads.
manifest="SHA256SUMS-linux-$arch"
printf '%s\n' "agentio-linux-$arch" "agentio-session-linux-$arch" "agentio-linux-$arch.tar.gz" >"$HOME/files"
test "$(awk '{print $2}' "$manifest" | sort)" = "$(sort "$HOME/files")"
sha256sum --strict -c "$manifest"
version=$("./agentio-linux-$arch" --version)
bundle="$HOME/Install directory/agentio-$version-linux-$arch"
mkdir "$HOME/Install directory"
tar -xzf "agentio-linux-$arch.tar.gz" -C "$HOME/Install directory"
test -s "$bundle/LICENSE"
grep -Fxq 'UNICODE LICENSE V3' "$bundle/LICENSE-UNICODE"
test -x "$bundle/agentio"
test -x "$bundle/agentio-session"
for name in agentio agentio-session; do
    test "$(sha256sum "$bundle/$name" | cut -d' ' -f1)" = "$(sha256sum "$name-linux-$arch" | cut -d' ' -f1)"
done
cd "$HOME"
ln -s "$bundle/agentio" agentio
test "$(./agentio --version)" = "$version"
test "$("$bundle/agentio-session" --version </dev/null)" = "$version"
test ! -e device.db && test ! -e messages.db
./agentio docs --service gmail >docs.md
test "$(head -1 docs.md)" = "# agentio CLI v$version"
export AGENTIO_PASSPHRASE="temporary distribution smoke test"
./agentio vault init --no-migrate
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
grep -Fq "\"version\": \"$version\"" docs.json
test -s "$state"
grep -q 'automatic update skipped' warning
./agentio logout >/dev/null 2>warning
test ! -s warning
{ printf '{"key":"%064d","offline":true}\n' 1; echo '{"op":"contacts"}'; } |
    timeout 15 "$bundle/agentio-session" >out
grep -q '"result":\[\]' out
echo 'Paired release checksums, CLI and encrypted offline worker passed'

# No worker on PATH or next to the symlink. Start the installed daemon
# through the link and observe the actual SQLCipher process in /proc.
export AGENTIO_NO_AUTO_UPDATE=1 AGENTIO_KEEPALIVE_HOURS=0
./agentio secrets profile add --profile demo
printf 'local value\n' | ./agentio secrets set EXAMPLE
test "$(./agentio secrets get EXAMPLE)" = 'local value'
# Exercise the embedded ICU data in the installed binary. Bun orders this
# pair by radical and stroke, opposite to insertion and code point order.
./agentio secrets profile add --profile 世
./agentio secrets profile add --profile 丗
test "$(./agentio secrets profile list)" = "$(printf 'demo\n丗\n世')"
printf ':memory:\n' | ./agentio sql profile add --profile local
./agentio sql query 'SELECT 42 AS value' | grep -q '"value": 42'
./agentio daemon start --json --host 127.0.0.1 --port 0 >events 2>log &
daemon=$!
pair=
cleanup() {
  if [ -n "$pair" ]; then kill "$pair" 2>/dev/null || true; fi
  kill "$daemon" 2>/dev/null || true
}
trap cleanup EXIT
for i in $(seq 1 100); do grep -q '"event":"listening"' events && break; sleep .1; done
grep -q '"event":"listening"' events
./agentio whatsapp profile add --profile demo --json >pairing 2>pair-error &
pair=$!
found=false
is_worker() {
  exe=$(readlink "/proc/$1/exe") || return 1
  if [ "$exe" = '/mnt/rv/[rosetta]' ]; then
    # Rosetta exposes the translator as exe. Check the mapped guest binary.
    grep -Fq " $bundle/agentio-session" "/proc/$1/maps"
  else
    [ "$exe" = "$bundle/agentio-session" ]
  fi
}
for i in $(seq 1 200); do
  for pid in $(cat /proc/"$daemon"/task/*/children 2>/dev/null); do
    if is_worker "$pid" &&
       [ -s "/proc/$pid/cwd/device.db" ] && [ -s "/proc/$pid/cwd/messages.db" ]; then
      found=true
      break 2
    fi
  done
  sleep .05
done
test "$found" = true
kill -INT "$pair"
if wait "$pair"; then exit 1; else test "$?" = 130; fi
pair=
kill -TERM "$daemon"
wait "$daemon"
trap - EXIT
grep -q '"event":"stopped"' events
test ! -e "$AGENTIO_HOME/daemon.json"
test ! -e "/proc/$pid/exe"
echo 'Release archive, symlinked CLI, SQL, secrets, daemon and session worker discovery passed'
