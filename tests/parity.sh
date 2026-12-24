#!/bin/sh
set -eu
[ -f /.dockerenv ] || { echo 'Run in Docker only' >&2; exit 1; }
export HOME="$(mktemp -d)" NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" AGENTIO_PASSPHRASE='docker test fixture passphrase'
unset AGENTIO_TOKEN AGENTIO_PLUGIN_PATHS AGENTIO_PASSPHRASE_STORE
r() { ./target/release/agentio "$@"; }
ts() { bun ../src/index.ts "$@"; }
compare() {
  r "$@" > "$HOME/r" 2>"$HOME/re"
  ts "$@" > "$HOME/b" 2>"$HOME/be"
  diff -u "$HOME/b" "$HOME/r"
  diff -u "$HOME/be" "$HOME/re"
}
(
  export AGENTIO_HOME="$HOME/memory" AGENTIO_PASSPHRASE_STORE="memory:$HOME/provider.json"
  r vault init --no-migrate
  unset AGENTIO_PASSPHRASE
  test ! -f "$AGENTIO_HOME/vault.passphrase"
  compare vault status --json
  r secrets profile add --profile demo
  ts secrets set SAMPLE fixture
  test "$(r secrets get SAMPLE)" = fixture
  r vault reset --force
  test "$(cat "$HOME/provider.json")" = '{}'
)
diff -q catalog.json ../catalog.json
compare --version
compare --help
compare gmail list --help
compare docs
compare docs --format json
compare docs --service gmail,secrets --format json
compare docs --service vault
compare vault status --json
r vault init
compare vault status --json
compare skill --list
compare skill gmail
compare gmail archive a b c --dry-run --chunk-size 2
compare gmail label a b --apply work --remove INBOX --dry-run
r secrets profile add --profile demo
r secrets set SAMPLE fixture
[ "$(ts secrets get SAMPLE)" = fixture ]
ts secrets set BETA second
[ "$(r secrets get BETA)" = second ]
compare secrets list --json
compare status --json
compare status --no-test
compare doctor
compare secrets list --reveal
compare profile list
r secrets profile update --profile demo --read-only
if r secrets set SAMPLE forbidden; then exit 1; else [ $? = 2 ]; fi
r secrets profile update --profile demo --no-read-only
[ "$(r secrets exec -- printenv SAMPLE)" = fixture ]
r key create demo --url https://test.invalid --profiles secrets/demo >"$HOME/token"
compare key list
r profile rename secrets demo renamed
compare key list
compare profile list
if AGENTIO_PASSPHRASE=wrong r secrets set SAMPLE bad; then exit 1; else [ $? = 2 ]; fi
[ "$(ts secrets get SAMPLE)" = fixture ]
key=$(r vault export --all --file "$HOME/out" | cut -d= -f2)
export AGENTIO_HOME="$HOME/second"
ts vault import "$HOME/out" --key "$key"
compare secrets list --reveal --json
key=$(ts vault export --all --file "$HOME/reverse" | cut -d= -f2)
export AGENTIO_HOME="$HOME/third"
r vault import "$HOME/reverse" --key "$key"
compare secrets list --reveal --json
[ "$(stat -c %a "$AGENTIO_HOME/vault.enc")" = 600 ]
echo 'Docker parity checks passed'
r secrets profile add --profile hidden
r secrets set OTHER hidden --profile hidden
./target/release/agentio daemon start --host 127.0.0.1 --port 0 --json > "$HOME/listener" 2>"$HOME/audit" &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
for i in $(seq 1 100); do [ -s "$HOME/listener" ] && break; sleep .1; done
url=$(bun -e 'console.log(JSON.parse(await Bun.stdin.text()).url)' < "$HOME/listener")
token=$(r key create reader --profiles secrets/renamed --url "$url" --read-only)
id=$(r key list | cut -d' ' -f1)
remote() { AGENTIO_HOME="$HOME/remote" AGENTIO_TOKEN="$token" r "$@"; }
TOKEN="$token" URL="$url" bun -e '
import assert from "node:assert/strict";
import {Database} from "bun:sqlite";
const headers={authorization:"Bearer "+process.env.TOKEN,"X-Agentio-Command":"secrets get"};
for (const [name,status] of [["renamed",200],["hidden",403],["absent",404]]) {
  headers["X-Agentio-Version"]=name==="hidden"?"private.header.value":"1.0.0-beta.3+build-2";
  const url=process.env.URL+"/v1/profiles/secrets/"+name;
  const response=await fetch(url,{headers});
  assert.equal(response.status,status);
  if(status===200)assert.deepEqual(await response.json(),{status:"ok",readOnly:true});
  else assert.equal((await fetch(url+"/credentials",{method:"POST",headers})).status,status);
}
const db=new Database(process.env.AGENTIO_HOME+"/usage.db",{readonly:true});
assert.deepEqual(db.query("select version from events where key_name=? order by rowid").all("reader"),[{version:"unknown"},{version:"1.0.0-beta.3+build-2"}]);
const rows=db.query("select profile,outcome,refreshed from events where key_name=? order by rowid").all("reader");
assert.deepEqual(rows,[{profile:"hidden",outcome:"permission_denied",refreshed:null},{profile:"absent",outcome:"profile_not_found",refreshed:null}]);
db.close();
console.log("Scoped hub status and failed credential usage checks passed");
'
AGENTIO_HOME="$HOME/remote" AGENTIO_TOKEN="$token" compare doctor
[ "$(remote secrets get SAMPLE)" = fixture ]
[ "$(remote profile list)" = "$(printf 'secrets:\n  renamed [read-only]')" ]
if remote secrets get OTHER --profile hidden; then exit 1; fi
compare_denied() {
  if remote "$@" >"$HOME/r" 2>"$HOME/re"; then exit 1; else test "$?" = 2; fi
  if AGENTIO_HOME="$HOME/remote" AGENTIO_TOKEN="$token" ts "$@" >"$HOME/b" 2>"$HOME/be"; then exit 1; else test "$?" = 2; fi
  diff -u "$HOME/b" "$HOME/r"
  diff -u "$HOME/be" "$HOME/re"
}
compare_denied secrets set SAMPLE forbidden
r key revoke "$id"
if remote secrets get SAMPLE; then exit 1; else [ $? = 2 ]; fi
if remote doctor; then exit 1; else [ $? = 1 ]; fi
echo 'Hub scope and revocation checks passed'
bun tests/mock.ts > "$HOME/mock" &
mock=$!
trap 'kill "$mock" "$pid" 2>/dev/null || true' EXIT
for i in $(seq 1 100); do [ -s "$HOME/mock" ] && break; sleep .1; done
base=$(cat "$HOME/mock")
compare rss info "$base/blog"
compare rss get "$base/news.xml" article1
compare rss articles "$base/news.xml"
compare notes profile add --url "$base" --api-key test-key --profile lab
compare notes folders --json
compare notes list
compare notes get x-coredata://one --format text
compare notes create --title New --body '&' --format text --json
compare elastic profile add --es-url "$base" --es-api-key test-key --read-only --profile default
compare elastic search 'logs-*' --query 'status:error' --sort 'time:desc' --size 3 --json
compare elastic health
if r elastic index logs --body '{}'; then exit 1; else [ $? = 2 ]; fi
echo 'Loopback RSS, Notes and Elastic checks passed'
AGENTIO_MEMORY_TOKEN=test-key compare memory profile add --url "$base" --group work --profile lab
compare memory episodes --json
compare memory search Alex --json
compare memory entity Alex --json
r memory add --ref 'doc 1' --text 'a note' --json | grep -q '"queued": true'
r memory forget --ref 'doc 1' --yes --json | grep -q '"shared"'
bun -e 'const r=await fetch(process.argv[1]+"/deleted",{headers:{authorization:"Bearer test-key"}}); if(JSON.stringify(await r.json())!==JSON.stringify(["/entity-edge/exclusive","/episode/e1"])) process.exit(1)' "$base"
echo 'Memory source and shared fact checks passed'
token=$(r key create manager --profiles secrets/renamed --url "$url" --can-manage-profiles)
remote secrets profile add --profile created
remote secrets set NEW example --profile created
[ "$(r secrets get NEW --profile created)" = example ]
remote secrets profile rename --profile created --to edited
[ "$(remote secrets get NEW --profile edited)" = example ]
if remote secrets profile add --profile hidden; then exit 1; else [ $? = 2 ]; fi
remote secrets profile remove --profile edited
if r secrets get NEW --profile edited; then exit 1; fi
echo 'Hub management checks passed'
remote notes profile add --url "$base" --api-key test-key --profile remote-lab --read-only
remote notes profile list --strict >"$HOME/remote-list"
grep -Fq "remote-lab [read-only] - $base" "$HOME/remote-list"
remote notes folders --profile remote-lab --json > "$HOME/remote-notes"
r notes folders --profile remote-lab --json > "$HOME/local-notes"
diff -u "$HOME/local-notes" "$HOME/remote-notes"
compare_denied notes create --profile remote-lab --title blocked --body blocked
remote profile rename notes remote-lab remote-renamed
r usage --by profile --json | grep -q 'notes/remote-renamed'
r usage --by key --json | grep -q 'manager'
remote profile remove notes remote-renamed
echo 'Shared service setup and remote usage checks passed'
for action in save rename delete credentials; do
  grep -Eq "action=$action .*profile=secrets/(created|edited) outcome=ok" "$HOME/audit"
done
grep -Eq 'action=credentials .*profile=notes/remote-lab outcome=ok refreshed=false' "$HOME/audit"
if grep -Eq 'agio1\.|test-key|private.header.value|NEW example' "$HOME/audit"; then exit 1; fi
echo 'Credential and profile audit checks passed'
