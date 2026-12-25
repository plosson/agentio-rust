import assert from "node:assert/strict";
import {existsSync,mkdtempSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/status-checks-");
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",NODE_ENV:"test",AGENTIO_PASSPHRASE:"disposable status fixture",AGENTIO_NO_AUTO_UPDATE:"1"});
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const init=Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env:process.env,stdin:"ignore"});assert.equal(init.exitCode,0,init.stderr.toString());
const {updateVault}=await import("../../src/vault/vault");
const commands = {
  gmail:"list", gcal:"list", gtasks:"lists", gdocs:"list", gdrive:"list",
  gsheets:"list", gslides:"list", gscript:"list", gchat:"spaces"
};
await updateVault(v=>{
  for(const id of Object.keys(commands)){
    const snake=["gmail","gcal","gtasks"].includes(id);
    const wrong=snake?"accessToken":"access_token";
    const field=snake?"access_token":"accessToken";
    v.config.profiles[id]=["incomplete","wrong-field","empty"].map(name=>({name}));
    v.credentials[id]={
      incomplete:{}, "wrong-field":{[wrong]:"unused-private-fixture"}, empty:{[field]:""}
    };
  }
});
function run(cmd:string[],args:string[]){
  const r=Bun.spawnSync([...cmd,...args],{env:process.env,stdin:"ignore",timeout:10000});
  const result={status:r.exitCode,out:r.stdout.toString(),err:r.stderr.toString()};
  assert(!JSON.stringify(result).includes("unused-private-fixture"));
  return result;
}
for(const flags of [[],["--json"],["--no-test","--json"]]){
  const args=["status",...flags];
  const expected=run(reference,args);
  assert.equal(expected.status,0,expected.err);
  assert.deepEqual(run(rust,args),expected);
}
for(const [id,op] of Object.entries(commands)){
  for(const name of ["incomplete","wrong-field","empty"]){
    const args=[id,op,"--profile",name];
    const expected=run(reference,args);
    assert.equal(expected.status,5,expected.err);
    assert.match(expected.err,/No access, refresh token/);
    assert.deepEqual(run(rust,args),expected);
  }
}
console.log("Google credential field selection matched Bun for 27 profiles and 3 status modes");
