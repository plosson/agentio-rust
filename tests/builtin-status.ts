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

async function dashboard(cmd:string[]){
  const child=Bun.spawn([...cmd,"daemon","start","--json","--host","127.0.0.1","--port","0"],{
    env:{...process.env,AGENTIO_KEEPALIVE_HOURS:"0"},stdout:"pipe",stderr:"pipe",timeout:60000});
  try{
    let line="";
    for await(const part of child.stdout){
      line+=new TextDecoder().decode(part);
      if(line.includes("\n"))break;
    }
    const base=JSON.parse(line.split("\n")[0]).url+"/ui/api/";
    const login=await fetch(base+"unlock",{method:"POST",headers:{"content-type":"application/json"},
      body:JSON.stringify({passphrase:process.env.AGENTIO_PASSPHRASE})});
    assert(login.ok,await login.text());
    const cookie=login.headers.get("set-cookie")!.split(";")[0];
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
  }finally{
    child.kill();
    await child.exited;
  }
}
const dashboardExpected=await dashboard(reference);
assert.deepEqual(await dashboard(rust),dashboardExpected);
console.log("Dashboard service capabilities, aggregate and individual status reports matched Bun");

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
