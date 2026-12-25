#!/bin/sh
# Run in each final image with tests/runtime.sh passed to sh -c.
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" AGENTIO_PASSPHRASE="synthetic smoke test fixture"
r=/usr/local/bin/agentio
worker=/usr/local/bin/agentio-session
cd "$HOME"
test ! -e /opt/agentio
test -x "$worker"
case "$1" in
  standalone) if command -v bun; then exit 1; fi ;;
  compatibility) test -x /usr/local/bin/bun ;;
  *) exit 1 ;;
esac
# Every built-in route must still work when invoking Bun is a hard failure.
mkdir bin
cat >bin/bun <<'SH'
#!/bin/sh
touch "$HOME/attempted-bun"
exit 99
SH
chmod +x bin/bun
original_path=$PATH
export PATH="$HOME/bin:$PATH"
"$r" vault init --no-migrate
"$r" secrets profile add --profile demo
"$r" secrets set TEST sample
[ "$("$r" secrets get TEST)" = sample ]
"$r" profile list
"$r" status --no-test --json
"$r" docs --format json > docs.json
test -s docs.json
if "$r" gmail list; then exit 1; else [ $? = 3 ]; fi
printf ':memory:\n' | "$r" profile add sql --profile local
"$r" sql query 'SELECT 17 AS n' | grep -q '"n": 17'
"$r" daemon start --json --host 127.0.0.1 --port 0 >listener &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
for i in $(seq 1 100); do [ -s listener ] && break; sleep .1; done
test -s listener
url=$(head -1 listener | sed -n 's/.*"url":"\([^"]*\)".*/\1/p')
test -n "$url"
token=$("$r" key create reader --profiles secrets/demo --url "$url" --read-only)
[ "$(AGENTIO_HOME="$HOME/client" AGENTIO_TOKEN="$token" "$r" secrets get TEST)" = sample ]
kill "$pid"
wait "$pid"
trap - EXIT
{ printf '{"key":"%064d","offline":true}\n' 1; echo '{"op":"contacts"}'; } |
  timeout 15 "$worker" >worker.out
grep -q '"result":\[\]' worker.out
test ! -e attempted-bun
export PATH=$original_path
if [ "$1" = compatibility ]; then
  cat >example.ts <<'PLUGIN'
const id:string = "example";
export default {
  apiVersion:1,id,displayName:"Example",description:"Offline fixture",
  commands:[{path:"hello",description:"Greet",examples:["agentio example hello"],
    async run(){return {worked:true}}}]
}
PLUGIN
  export AGENTIO_PLUGIN_PATHS="$HOME/example.ts"
  "$r" plugin verify "$AGENTIO_PLUGIN_PATHS"
  "$r" example hello --json | grep -q '"worked": true'
  "$r" secrets get TEST | grep -qx sample
fi
echo "$1 image passed native CLI, hub, worker and runtime checks"
