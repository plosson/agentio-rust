#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" AGENTIO_PASSPHRASE='docker plugin fixture'
r() { ./target/release/agentio "$@"; }
r vault init --no-migrate
mkdir "$HOME/plugins"
cat > "$HOME/plugins/fixture.ts" <<'PLUGIN'
const id:string="fixture";
export default {
  apiVersion:1,id,displayName:"Example",description:"Synthetic external plugin",
  profile:{
    addOptions:[{flags:"--label <value>",description:"Test label"}],
    async setup(o,ctx){return {credentials:{label:o.label,token:await ctx.prompt("Secret",{secret:true})},suggestedProfileName:"demo"}},
    async reauthenticate(c,p,ctx){return {...c,label:"renewed "+p}},
    async validate(ctx){return {valid:ctx.credentials.token==="synthetic",info:ctx.credentials.label}}
  },
  commands:[{
    path:"example list",description:"List examples",examples:["agentio fixture example list one"],
    arguments:[{name:"name",required:true,description:"Name"}],
    options:[{flags:"--extra-value <value>",description:"Option",repeatable:true}],
    input:"json",
    async run({args,options,stdin},ctx){return {profile:ctx.profile,label:ctx.credentials.label,name:args.name,extra:options.extraValue,data:stdin}}
  },{
    path:"write",description:"Write",examples:["agentio fixture write"],access:"write",
    async run(){throw Error("Read-only guard failed")}
  }]
}
PLUGIN
export AGENTIO_PLUGIN_PATHS="$HOME/plugins"
r plugin verify "$HOME/plugins" >"$HOME/r"
bun ../src/index.ts plugin verify "$HOME/plugins" >"$HOME/b"
diff -u "$HOME/b" "$HOME/r"
printf 'synthetic\n' | r fixture profile add --label example --read-only
compare() {
  printf '{"fixture":1}' | r "$@" >"$HOME/r"
  printf '{"fixture":1}' | bun ../src/index.ts "$@" >"$HOME/b"
  diff -u "$HOME/b" "$HOME/r"
}
compare fixture example list test --extra-value one --extra-value two --json
if r fixture write 2>"$HOME/err"; then exit 1; fi
grep -q PERMISSION_DENIED "$HOME/err"
if AGENTIO_SAFE_MODE=1 r fixture example list test; then exit 1; fi
if r plugin verify "$HOME/plugins" "$HOME/plugins"; then exit 1; fi
r status --json > "$HOME/status"
grep -q '"info": "example"' "$HOME/status"
r profile reauth fixture demo
r status --json > "$HOME/status"
grep -q '"info": "renewed demo"' "$HOME/status"
echo 'External plugin validation, credential, input and permission checks passed'
cat > "$HOME/plugins/rotating.ts" <<'PLUGIN'
export default {
  apiVersion:1,id:"rotating",displayName:"Rotating",description:"Hub fixture",
  profile:{
    async setup(){return {credentials:{access:"old",privateKey:"synthetic"},suggestedProfileName:"remote"}},
    async validate(ctx){return {valid:ctx.credentials.access==="fresh",info:"rotated"}},
    refresh:{
      secretFields:["privateKey"],
      applies:()=>true,
      isStale:(c,now,buffer)=>buffer===600000&&c.access==="old",
      async run(c){if(c.privateKey==="expired")throw Object.assign(Error("Expired!"),{code:"TOKEN_EXPIRED"});if(!c.privateKey)throw Error("Missing secret");return {...c,access:"fresh"}}
    }
  },
  commands:[{
    path:"inspect",description:"Inspect",examples:["agentio rotating inspect"],
    async run(_,ctx){return {access:ctx.credentials.access,redacted:ctx.credentials.privateKey===undefined}}
  }]
}
PLUGIN
./target/release/agentio daemon start --host 127.0.0.1 --port 0 --json > "$HOME/listener" &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
for i in $(seq 1 100); do [ -s "$HOME/listener" ] && break; sleep .1; done
url=$(bun -e 'console.log(JSON.parse(await Bun.stdin.text()).url)' < "$HOME/listener")
token=$(r key create manager --profiles fixture/demo --url "$url" --can-manage-profiles)
remote() { AGENTIO_HOME="$HOME/remote" AGENTIO_TOKEN="$token" r "$@"; }
remote rotating profile add
URL="$url" TOKEN="$token" bun -e '
import assert from "node:assert/strict";
const call=async (path,method="GET",body,status=200)=>{
 const res=await fetch(process.env.URL+"/v1/profiles/"+path,{method,headers:{authorization:"Bearer "+process.env.TOKEN,"content-type":"application/json"},body:body?JSON.stringify(body):undefined});
 assert.equal(res.status,status,path);
 return res.status===204?null:res.json();
};
assert.deepEqual(await call("fixture/demo"),{status:"ok",readOnly:true});
assert.deepEqual(await call("rotating/remote?refresh=false"),{status:"ok",readOnly:false});
const saved=await call("rotating/remote/credentials?refresh=false","POST");
assert.deepEqual(saved.credentials,{access:"fresh"});
assert.equal(saved.refreshed,false);
assert.equal((await call("rotating/missing","GET",undefined,404)).code,"PROFILE_NOT_FOUND");
await call("rotating/expired","PUT",{credentials:{access:"old",privateKey:"expired"}},201);
assert.deepEqual(await call("rotating/expired"),{status:"needs_reauth",readOnly:false});
await call("rotating/expired","DELETE",undefined,204);
console.log("Hub profile status refresh, read-only, redaction and expiry checks passed");
'
remote rotating inspect --json > "$HOME/inspect"
grep -q '"access": "fresh"' "$HOME/inspect"
grep -q '"redacted": true' "$HOME/inspect"
if remote fixture write 2>"$HOME/err"; then exit 1; fi
grep -q PERMISSION_DENIED "$HOME/err"
remote status --json > "$HOME/status"
grep -q '"info": "rotated"' "$HOME/status"
remote rotating profile remove --profile remote
echo 'Remote external plugin setup, refresh, redaction and read-only checks passed'
