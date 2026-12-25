#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" AGENTIO_PASSPHRASE="synthetic lifecycle fixture"
export AGENTIO_HOME="$HOME/owner" AGENTIO_PLUGIN_PATHS="$HOME/plugins" TRACE="$HOME/events"
mkdir "$AGENTIO_PLUGIN_PATHS"
r() { ./target/release/agentio "$@"; }
b() { bun ../src/index.ts "$@"; }
cat >"$AGENTIO_PLUGIN_PATHS/rotating.ts" <<'PLUGIN'
import {appendFileSync} from "node:fs";
let refreshStep=0;
const trace=(c,event)=>appendFileSync(process.env.TRACE,c.name+" "+event+" "+c.count+"\n");
export default {
  apiVersion:1,id:"rotating",displayName:"Rotating",description:"Test validation and refresh",
  profile:{
    async setup(){return {credentials:{name:"normal",count:0,secret:"fixture"}}},
    async reauthenticate(c,p){return {name:p,count:10,secret:"replacement"}},
    async validate({credentials:c}){
      trace(c,"validate");
      if(c.name==="stale" && await Bun.file(process.env.HOME+"/pause").exists()){
        await Bun.write(process.env.HOME+"/waiting","1");
        for(let i=0;i<200 && await Bun.file(process.env.HOME+"/pause").exists();i++)await Bun.sleep(50);
      }
      if(c.count>=10 || (["idle","slow"].includes(c.name)&&c.count===1) || (c.name==="retry" && c.count>0) || (c.name==="stale" && c.count>=2)) return {valid:true,info:"healthy "+c.count};
      if(c.name==="interactive")return {valid:false,error:"re-authenticate first"};
      return {valid:false,error:"denied",info:"attempt "+c.count};
    },
    refresh:{
      secretFields:["secret"],
      applies:c=>c.name!=="static" && !!c.secret,
      isStale(c,now,buffer){return c.count===0 && buffer===600000 && ["slow","idle","blocked"].includes(c.name) || c.name==="stale" && c.count===0 || c.name==="expired" || c.name==="failure"},
      async run(c){
        trace(c,"refresh");
        if(c.track)trace(c,"step-"+(++refreshStep));
        if(c.name==="slow"||c.name==="blocked"){
          for(let n=0;n<400&&!await Bun.file(process.env.HOME+"/release-"+c.name).exists();n++)await Bun.sleep(50);
          trace(c,"completed");
        }
        if(c.name==="expired")throw Object.assign(Error("Expired!"),{code:"TOKEN_EXPIRED"});
        if(c.name==="failure")throw Error("exchange failed");
        if(c.secret!=="fixture")throw Error("missing private field");
        return {...c,count:c.count+1};
      }
    }
  },
  commands:[{path:"inspect",description:"Inspect",examples:["agentio rotating inspect"],async run(_,ctx){return {count:ctx.credentials.count,private:!!ctx.credentials.secret}}}]
}
PLUGIN
r vault init --no-migrate
seed(){
 bun -e '
import {saveProfile} from "../src/config/profile-store";
for(const name of ["retry","stale","static","interactive","invalid","expired","failure"])await saveProfile("rotating",name,{name,count:0,secret:"fixture"},{readOnly:name==="retry"});
'
 : > "$TRACE"
}
seed
b status --json > "$HOME/bun"
cp "$TRACE" "$HOME/bun-events"
seed
r status --no-test --json > "$HOME/skipped"
test ! -s "$TRACE"
r status --json > "$HOME/rust"
diff -u "$HOME/bun-events" "$TRACE"
bun -e '
import assert from "node:assert/strict";
const read=async n=>(await Bun.file(process.env.HOME+"/"+n).json()).services.rotating;
const actual=await read("rust");
assert.deepEqual(actual,await read("bun"));
assert((await read("skipped")).every(x=>x.status==="skipped"));
assert.equal(actual.find(x=>x.profile==="retry").info,"healthy 1");
assert.equal(actual.find(x=>x.profile==="stale").info,"healthy 2");
assert.equal(actual.find(x=>x.profile==="failure").error,"refresh token rejected, re-authenticate");
'
r rotating inspect --profile retry --json | grep -q '"count": 1'
echo "Bun and Rust matched validation order, forced refresh, persistence, failed refresh and no-test behavior"
seed
b status > "$HOME/bun-text"
seed
touch "$HOME/pause"
r status > "$HOME/stream" 2> "$HOME/stderr" &
status_pid=$!
for i in $(seq 1 200); do
  [ -f "$HOME/waiting" ] && break
  sleep .05
done
test -f "$HOME/waiting"
grep -q 'retry .*healthy 1' "$HOME/stream"
! grep -q 'stale ' "$HOME/stream" || exit 1
# Another writer can update an unrelated profile while the validator waits.
timeout 5 ./target/release/agentio rotating profile update --profile static --description "concurrent edit"
test -f "$HOME/pause"
rm "$HOME/pause"
wait "$status_pid"
test ! -s "$HOME/stderr"
diff -u "$HOME/bun-text" "$HOME/stream"
echo "Status output matched Bun and streamed the first result before the next validation completed"
r status --json --no-test | grep -q 'concurrent edit'
# A simultaneous sign-in replaces the checked profile. Do not retry using
# its obsolete credentials or overwrite the replacement with a late result.
seed
rm -f "$HOME/waiting"
touch "$HOME/pause"
r status --json > "$HOME/race" &
status_pid=$!
for i in $(seq 1 200); do
  [ -f "$HOME/waiting" ] && break
  sleep .05
done
test -f "$HOME/waiting"
timeout 5 ./target/release/agentio profile reauth rotating stale --no-browser
rm "$HOME/pause"
wait "$status_pid"
grep -q 'Profile changed during refresh' "$HOME/race"
r rotating inspect --profile stale --json | grep -q '"count": 10'
echo "Local validation allowed concurrent edits and preserved replacement credentials"
bun tests/keepalive.ts
