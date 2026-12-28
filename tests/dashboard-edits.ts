import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv"));
const phrase="temporary dashboard concurrent edits";
const home=mkdtempSync("/tmp/dashboard-edits-");
const path=home+"/vault.enc";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
  AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const calls:string[]=[];
let started:()=>void,gate:Promise<void>;
const provider=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const route=new URL(req.url).pathname;
  calls.push(route);
  if(route==="/first/healthcheck"){
    started();
    await gate;
  }
  return Response.json({status:"healthy"});
}});
const names=["first","second","last"];
const memory=Object.fromEntries(names.map(name=>[name,{baseUrl:provider.url.origin+"/"+name,token:"PRIVATE"}]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{memory:names}},credentials:{memory}}),phrase);

async function exercise(cmd:string[],edit:string){
  calls.length=0;
  writeFileSync(home+"/vault.path",path);
  writeFileSync(path,seed,{mode:0o600});
  return withDashboard(cmd,async(base,cookie)=>{
    async function request(route:string,method="GET",body?:object){
      const response=await fetch(base+route,{method,headers:{cookie,"content-type":"application/json"},
        body:JSON.stringify(body),signal:AbortSignal.timeout(10000)});
      const value=await response.text();
      assert(!value.includes("PRIVATE"));
      assert(response.ok,route+" "+response.status+" "+value.slice(0,200));
      return value?JSON.parse(value):null;
    }
    const ready=new Promise<void>(resolve=>{started=resolve});
    let resume:()=>void;
    gate=new Promise<void>(resolve=>{resume=resolve});
    const pending=request(edit==="single"?"profiles/memory/first/status":"status");
    try{
      await Promise.race([ready,pending.then(()=>assert.fail("report returned before provider"))]);
      await request("profiles/memory/second","DELETE");
      if(edit==="rename")await request("profiles/memory/first","PATCH",{name:"renamed"});
      if(["remove","single","replace"].includes(edit))await request("profiles/memory/first","DELETE");
      if(edit==="replace")await request("profiles/memory/last","PATCH",{name:"first"});
    }finally{resume!()}
    const report=await pending;
    const next=await request("status?test=false");
    return {report,next,calls:[...calls]};
  },env);
}
try{
  for(const edit of ["later","rename","remove","single"]){
    const expected=await exercise(["bun","../src/index.ts"],edit);
    if(edit==="single"){
      assert.deepEqual(expected.calls,["/first/healthcheck"]);
      assert.equal(expected.report.status,"ok");
    }else{
      assert.deepEqual(expected.calls,["/first/healthcheck","/last/healthcheck"]);
      assert.deepEqual(expected.report.services.memory.map(row=>[row.profile,row.status]),
        [["first","ok"],["second","no-creds"],["last","ok"]]);
    }
    assert.deepEqual(expected.next.services.memory.map(row=>row.profile),
      ["remove","single"].includes(edit)?["last"]:[edit==="rename"?"renamed":"first","last"]);
    assert.deepEqual(await exercise(["./target/release/agentio"],edit),expected);
  }
  // Never apply the old provider's response to a different grant that
  // acquired the same name during validation.
  await assert.rejects(exercise(["./target/release/agentio"],"replace"),/Profile changed during validation/);
  console.log("Dashboard status matched Bun during profile removals and renames");
}finally{provider.stop(true);rmSync(home,{recursive:true,force:true})}
