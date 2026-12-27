import {withDashboard} from "./with-dashboard";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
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
async function checkDashboard(rows:Record<string,any[]>){
  const report=(cmd:string[])=>withDashboard(cmd,async(base,cookie)=>{
    const res=await fetch(base+"status",{headers:{cookie},signal:AbortSignal.timeout(60000)});
    assert.equal(res.status,200);
    const value=await res.json();
    assert(!JSON.stringify(value).includes("dummy-"));
    for(const [id,entries] of Object.entries(rows)){
      assert.deepEqual(value.services[id].map(row=>row.status),entries.map(row=>row.status),id);
    }
    return value;
  });
  const expected=await report(reference);
  assert.deepEqual(await report(rust),expected);
  console.log(Object.values(rows).flat().length+" offline dashboard rows matched Bun");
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
await checkDashboard(rows);
for(const command of commands){
  const args=command.split(" ");
  const expected=run(reference,args);
  assert.match(expected.err,/getaddrinfo/);
  assert.deepEqual(run(rust,args),expected);
}
console.log(services.length+" offline status rows and "+commands.length+" provider command failures matched Bun");

const incomplete=["github","dropbox","falco","jev","revolut"];
await updateVault(v=>{
  v.config.profiles={};
  v.credentials={};
  for(const id of incomplete){
    const grants={blank:{},partial:{environment:"sandbox"},empty:{apiKey:"",accessToken:"",environment:"production"},nil:{apiKey:null,accessToken:null}};
    v.config.profiles[id]=Object.keys(grants).map(name=>({name}));
    v.credentials[id]=grants;
  }
});
const missing=run(reference,args),checked=run(rust,args);
assert.equal(missing.code,0,missing.err);
for(const id of incomplete){
  const rows=JSON.parse(missing.out).services[id];
  assert.equal(rows.length,4);
  assert(rows.every(row=>row.status==="invalid"));
  assert.deepEqual(JSON.parse(checked.out).services[id],rows,id);
}
assert.deepEqual(checked,missing);
console.log("Matched 20 incomplete account profiles across GitHub, Dropbox, Falco, Jev and Revolut");

// A probe uses the URL's mode, independently of profile write access.
// Remove files between clients so both have to open a missing database.
const modes=["default","rwc","rw","ro"];
const filename=(mode:string)=>home+"/probe-"+mode+".db";
await updateVault(v=>{
  v.config.profiles={sql:modes.map(name=>({name,readOnly:true}))};
  v.credentials={sql:Object.fromEntries(modes.map(name=>[name,{
    url:"sqlite://"+filename(name)+(name==="default"?"":"?mode="+name),
    displayName:name==="default"?"":name
  }]))};
});
function probe(client:string[]){
  const files=()=>modes.map(name=>existsSync(filename(name)));
  const skipped=run(client,["status","--json","--no-test"]);
  assert.equal(skipped.code,0,skipped.err);
  assert.deepEqual(files(),[false,false,false,false]);
  const checked=run(client,args);
  assert.equal(checked.code,0,checked.err);
  assert.deepEqual(files(),[true,true,false,false]);
  assert.deepEqual(JSON.parse(checked.out).services.sql.map(row=>row.status),["ok","ok","invalid","invalid"]);
  const denied=run(client,["sql","query","CREATE TABLE forbidden (x INTEGER)","--profile","default"]);
  assert.notEqual(denied.code,0);
  for(const name of modes)rmSync(filename(name),{force:true});
  return {skipped,checked,denied};
}
const referenceProbe=probe(reference);
assert.deepEqual(probe(rust),referenceProbe);
console.log("Matched SQL status file creation, skipped checks and read-only rejection");

// Imported JSON can predate today's credential schema. Compare both the
// raw info field and its text rendering, including explicit null and false.
const labels=[null,"",false,0,42,true,[],["demo"],{}];
const imported={
  slack:labels.map(channelName=>({type:"webhook",channelName})),
  gdrive:[0,false,42].map(accessToken=>({accessToken})),
  gmail:[0,false,42].map(access_token=>({access_token})),
  sql:[{},...labels.map(displayName=>({url:"sqlite://:memory:",displayName})),...["",null,":memory:","sqlite://:memory:","sqlite::memory:",
    "file::memory:","sqlite://:memory:?mode=ro","sqlite://:memory:?cache=shared",
    "sqlite://"+home+"/missing?mode=ro","sqlite://"+home+"/missing?mode=rw",
    "sqlite://"+home+"/missing?mode=bad","mariadb://demo:dummy-password@127.0.0.1:1/db",
    "postgres://demo:dummy-password@127.0.0.1:1/db","mysql://demo:dummy-password@127.0.0.1:1/db",
    "postgresql://demo:dummy-password@site.invalid/db","mysql://demo:dummy-password@site.invalid/db",
    "https://site.invalid"].map(url=>({url,displayName:"db"}))],
  claude:[{},{token:null},{token:13},{token:"sk-ant-oat-test"},{token:"sk-ant-api-test",kind:"unknown"},{token:""}],
  chatgpt:[{},{kind:"invalid"},{kind:"chatgpt",accessToken:"fixture",email:""},{kind:"chatgpt"},{kind:"apiKey"},
    ...labels.map(email=>({kind:"chatgpt",accessToken:"fixture",email}))]
};
await updateVault(v=>{
  v.config.profiles={};
  v.credentials={};
  for(const [id,grants] of Object.entries(imported)){
    v.config.profiles[id]=grants.map((_,i)=>({name:"p"+i}));
    v.credentials[id]=Object.fromEntries(grants.map((c,i)=>["p"+i,c]));
  }
});
for(const flags of [args,["status"]]){
  const expected=run(reference,flags);
  assert.equal(expected.code,0,expected.err);
  assert.deepEqual(run(rust,flags),expected);
  if(flags===args)await checkDashboard(JSON.parse(expected.out).services);
}
for(const profile of ["p3","p4"]){
  const cmd=["chatgpt","ask","test","--profile",profile];
  const expected=run(reference,cmd);
  assert.notEqual(expected.code,0);
  assert.deepEqual(run(rust,cmd),expected);
}
console.log("Matched SQL connection diagnostics, legacy ChatGPT and Claude status and missing prompt credentials");

// Exercise multiple incomplete services in one report. A bad row must
// neither stop validation nor change the order of subsequent profiles.
const all=[...services,"chatgpt","claude","discourse","elastic","kite","memory","metube","notes","pagerio","recommand","secrets","sql"];
await updateVault(v=>{
  v.config.profiles={};
  v.credentials={};
  for(const id of all){
    const grants={
      blank:{},
      partial:{baseUrl:"https://site.invalid",url:"https://site.invalid",
        type:"token",token:"dummy-static",email:"sample@example.org"},
      nil:{accessToken:null,token:null,apiKey:null,url:null},
      malformed:{accessToken:12,apiKey:true,email:10,token:5,url:12,kind:"oauth",type:"oauth"},
    };
    v.config.profiles[id]=Object.keys(grants).map(name=>({name}));
    v.credentials[id]=grants;
  }
});
const mixed=run(reference,args);
assert.equal(mixed.code,0,mixed.err);
assert.equal(Object.values(JSON.parse(mixed.out).services).flat().length,all.length*4);
assert.deepEqual(run(rust,args),mixed);
await checkDashboard(JSON.parse(mixed.out).services);
console.log("Matched "+all.length*4+" incomplete and malformed profiles in one status report");

// Imported entries can predate validation. A broken name must not hide
// later rows in JSON. Text output measures all names before any checks.
let comparisons=0;
for(const entry of [{},{name:null},{name:42},{name:false,readOnly:true},{name:["group"]},false,
  {name:{length:"17.5"}},{name:{length:null}},{name:{length:"unknown"}}]){
  await updateVault(v=>{
    v.config.profiles={secrets:["first",entry,"last"]};
    v.credentials={secrets:{last:{values:{}},42:{values:{A:"dummy-value"}}}};
  });
  for(const flags of [[],["--json"],["--no-test"],["--no-test","--json"]]){
    const args=["status",...flags];
    const expected=run(reference,args);
    if(flags.includes("--json")){
      assert.equal(expected.code,0);
      assert.equal(JSON.parse(expected.out).services.secrets[2].profile,"last");
    }
    assert.deepEqual(run(rust,args),expected);
    comparisons++;
  }
}
console.log("Matched",comparisons,"status reports with imported profile names");
