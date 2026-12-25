import assert from "node:assert/strict";
import {existsSync,mkdtempSync} from "node:fs";
assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys((await import("node:os")).networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/status-checks-");
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",NODE_ENV:"test",AGENTIO_PASSPHRASE:"disposable status fixture",AGENTIO_NO_AUTO_UPDATE:"1"});
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const init=Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env:process.env,stdin:"ignore"});assert.equal(init.exitCode,0,init.stderr.toString());
const {updateVault}=await import("../../src/vault/vault");
const services=["jira","confluence","falco","spotify","github","dropbox","slack","gcal","gmail","gtasks","gchat","gdrive","gdocs","gslides","gscript","gsheets","revolut","higgsfield","jev","picsi"];
await updateVault(v=>{
  for(const id of services){
    v.config.profiles[id]=[{name:"sample"}];
    v.credentials[id]={sample:{token:"dummy-static",accessToken:"dummy-access",organizationId:"fixture",access_token:"dummy-access",apiKey:"dummy-key",type:"oauth",cloudId:"fixture",environment:"sandbox",siteUrl:"https://site.invalid"}};
  }
});
function run(cmd:string[],args:string[]){
  const r=Bun.spawnSync([...cmd,...args],{env:process.env,stdin:"ignore",timeout:60000});
  const result={code:r.exitCode,out:r.stdout.toString(),err:r.stderr.toString()};
  assert(!JSON.stringify(result).includes("dummy-"));
  return result;
}
const commands=["jira projects","confluence spaces","falco customers list","spotify account","dropbox list","revolut accounts"];
const args=["status","--json"];
const expected=run(reference,args),actual=run(rust,args);
assert.equal(expected.code,0,expected.err);
const rows=JSON.parse(expected.out).services;
for(const id of services){
  assert.equal(rows[id][0].status,id==="slack"?"ok":"invalid");
  assert.deepEqual(JSON.parse(actual.out).services[id],rows[id],id+" "+JSON.stringify(JSON.parse(actual.out).services[id])+" vs "+JSON.stringify(rows[id]));
}
assert.deepEqual(actual,expected);
for(const command of commands){
  const args=command.split(" ");
  const expected=run(reference,args);
  assert.match(expected.err,/getaddrinfo/);
  assert.deepEqual(run(rust,args),expected);
}
console.log(services.length+" offline status rows and "+commands.length+" provider command failures matched Bun");
