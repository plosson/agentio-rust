import {withDashboard} from "./with-dashboard";
import catalog from "../catalog.json";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys((await import("node:os")).networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/status-checks-");
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",NODE_ENV:"test",AGENTIO_PASSPHRASE:"disposable status fixture",AGENTIO_NO_AUTO_UPDATE:"1"});
assert.equal(catalog.services.length,33);
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const init=Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env:process.env,stdin:"ignore"});assert.equal(init.exitCode,0,init.stderr.toString());
const {updateVault}=await import("../../src/vault/vault");
function run(cmd:string[],args:string[]){
  const r=Bun.spawnSync([...cmd,...args],{env:process.env,stdin:"ignore",timeout:60000});
  const result={code:r.exitCode,out:r.stdout.toString(),err:r.stderr.toString()};
  assert.notEqual(result.code,null);
  return result;
}

// Check the entire registry together. A bad profile must not prevent
// later services from reporting their own status or setup instructions.
await updateVault(v=>{
  v.config.profiles={};
  v.credentials={};
  for(const id of catalog.services){
    v.config.profiles[id]=[{name:"absent"},{name:"blank",readOnly:true,description:"Incomplete setup"}];
    v.credentials[id]={blank:{}};
  }
});
for(const flags of [["status","--json"],["status","--no-test","--json"],["status"]]){
  const expected=run(reference,flags),actual=run(rust,flags);
  assert.equal(expected.code,0,expected.err);
  if(flags.includes("--json")){
    const services=JSON.parse(expected.out).services,checked=JSON.parse(actual.out).services;
    for(const id of catalog.services){
      assert.equal(services[id][0].status,"no-creds",id);
      assert.equal(services[id].length,2);
      assert.deepEqual(checked[id],services[id],id);
    }
  }
  assert.deepEqual(actual,expected);
}
console.log("Matched status with missing and blank credentials for all "+catalog.services.length+" profile services");

function dashboard(cmd:string[]){
  return withDashboard(cmd,async(base,cookie)=>{
    const reports=[];
    for(const route of ["services","status?test=false","status"]){
      const res=await fetch(base+route,{headers:{cookie},signal:AbortSignal.timeout(30000)});
      const value=await res.json();
      assert.equal(res.status,200,JSON.stringify(value));
      for(const id of catalog.services)assert(value.services[id],route+" "+id);
      reports.push(value);
    }
    for(const id of catalog.services){
      const res=await fetch(base+"profiles/"+id+"/blank/status",{headers:{cookie},signal:AbortSignal.timeout(30000)});
      const value=await res.json();
      assert.equal(res.status,200,id+" "+JSON.stringify(value));
      assert.equal(value.profile,"blank");
      reports.push(value);
    }
    return reports;
  });
}
const dashboardExpected=await dashboard(reference);
assert.deepEqual(await dashboard(rust),dashboardExpected);
console.log("Dashboard service capabilities, aggregate and individual status reports matched Bun");

// Populate the dashboard from the same credentials as the hook comparisons.
// The preview must not contact a provider or include raw grant fields.
const {rows}=await import("./admin-details");
const examples=rows.filter(row=>catalog.services.includes(row.service));
await updateVault(v=>{
  v.config.profiles={};
  v.credentials={};
  for(const [index,{service,credentials}] of examples.entries()){
    const name="preview-"+index;
    (v.config.profiles[service]??=[]).push({name,readOnly:true,description:"Preview"});
    if(credentials!==null)(v.credentials[service]??={})[name]=credentials;
  }
});
async function preview(cmd:string[]){
  return withDashboard(cmd,async(base,cookie)=>{
    const res=await fetch(base+"status?test=false",{headers:{cookie},signal:AbortSignal.timeout(15000)});
    assert.equal(res.status,200);
    const text=await res.text();
    assert(!text.includes("PRIVATE"),"Dashboard exposed a private fixture field");
    return JSON.parse(text).services;
  });
}
const expectedPreview=await preview(reference),actualPreview=await preview(rust);
for(const id of catalog.services){
  assert.equal(expectedPreview[id].length,examples.filter(row=>row.service===id).length,id);
  assert.deepEqual(actualPreview[id],expectedPreview[id],id);
}
console.log("Matched "+examples.length+" dashboard profile previews across "+catalog.services.length+" services");

// A vault imported from another client may have non-string credential kinds.
// Only a usable token reaches the label lookup, which converts the kind to a key.
const sampleToken="sk-ant-oat-PRIVATE";
const malformed={toString:null};
const imported={
  object:{kind:malformed,token:sampleToken},
  nested:{kind:[["oauth",malformed]],token:sampleToken},
  invalidFirst:{kind:malformed,token:"invalid"},
  wrongToken:{kind:"oauth",token:{startsWith:false}},
  nullMethod:{kind:"oauth",token:{startsWith:null}},
  arrayMethod:{kind:"oauth",token:{startsWith:["PRIVATE"]}},
  objectMethod:{kind:"oauth",token:{startsWith:{value:"PRIVATE"}}},
  missingKind:{token:sampleToken},
  subscription:{kind:["oauth"],token:sampleToken},
  account:{kind:"account",token:sampleToken},
  key:{kind:"apiKey",token:"sk-ant-api-PRIVATE"}
};
await updateVault(v=>{
  v.config.profiles={claude:Object.keys(imported).map(name=>({name}))};
  v.credentials={claude:imported};
});
async function importedStatus(cmd:string[]){
  const cli=run(cmd,["status","--json"]);
  assert.equal(cli.code,0,cli.err);
  assert(!cli.out.includes("PRIVATE")&&!cli.err.includes("PRIVATE"));
  return withDashboard(cmd,async(base,cookie)=>{
    async function read(route:string){
      const response=await fetch(base+route,{headers:{cookie}});
      assert.equal(response.status,200);
      const text=await response.text();
      assert(!text.includes("PRIVATE"));
      return JSON.parse(text);
    }
    const rows=(await read("status")).services.claude;
    const individual=[];
    for(const name of Object.keys(imported))individual.push(await read("profiles/claude/"+name+"/status"));
    return {cli:JSON.parse(cli.out),rows,individual};
  });
}
const expectedImports=await importedStatus(reference);
for(const rows of [expectedImports.cli.services.claude,expectedImports.rows,expectedImports.individual]){
  assert.deepEqual(rows.map(row=>row.status),Object.keys(imported).map(name=>
    ["missingKind","subscription","account","key"].includes(name)?"ok":"invalid"));
}
assert.deepEqual(await importedStatus(rust),expectedImports);
console.log("Matched imported Claude credential types in CLI, dashboard and individual status reports");

// Bun quotes a non-callable string verbatim. Rust must keep it private.
await updateVault(v=>{
  v.credentials.claude.wrongToken.token.startsWith=sampleToken;
});
const redacted=await importedStatus(rust);
for(const rows of [redacted.cli.services.claude,redacted.rows,redacted.individual]){
  const row=rows[Object.keys(imported).indexOf("wrongToken")];
  assert.equal(row.status,"invalid");
  assert.match(row.error,/startsWith' is a string/);
}

// A manager can request renewal, but the hub can still reject the grant
// read. No provider sign-in or profile write should follow that rejection.
const requests:string[]=[];
const profiles=catalog.services.map(service=>({service,name:"demo",readOnly:true,hasCredentials:true}));
const hub=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const u=new URL(req.url);
  requests.push(req.method+" "+u.pathname+u.search);
  if(u.pathname==="/v1/profiles")return Response.json({profiles,canManageProfiles:true});
  return Response.json({code:"PERMISSION_DENIED",error:"Renewal unavailable"},{status:403});
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:hub.url.origin,kid:"fixture"})).toString("base64url")+".demo";
async function renew(cmd:string[],id:string){
  requests.length=0;
  const child=Bun.spawn([...cmd,"profile","reauth",id,"demo","--no-browser"],{
    env:{...process.env,AGENTIO_HOME:home+"/client",AGENTIO_TOKEN:token},
    stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  return {code,out,err,requests:[...requests]};
}
try{
  for(const id of catalog.services){
    const expected=await renew(reference,id);
    assert.deepEqual(await renew(rust,id),expected,id);
    const automatic=dashboardExpected[0].services[id].reauth;
    const calls=["GET /v1/profiles"];
    if(automatic)calls.push("POST /v1/profiles/"+id+"/demo/credentials?refresh=false");
    assert.deepEqual(expected.requests,calls,id);
    assert.match(expected.err,automatic?/Renewal unavailable/:/Skipping/);
  }
  console.log("Matched reauthentication dispatch and denied credential reads for every profile service");
}finally{
  hub.stop(true);
  rmSync(home,{recursive:true,force:true});
}
