import {strict as assert} from "node:assert";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {withDashboard,keepalivePass} from "./with-dashboard";

import {listener,providerCli} from "./provider-https";
const home=mkdtempSync("/tmp/local-dashboard-"), phrase="disposable dashboard fixture";
const vault=home+"/vault.enc", now=Date.now();
const accounts=["chatgpt","claude"];
const credentials:Record<string,Record<string,any>>={
  secrets:{empty:{values:{}},mixed:{values:{HIDDEN_NAME:"private-value",ignored:42,empty:""}}},
  sql:{memory:{url:"sqlite://:memory:",displayName:"Local database"},
    missing:{url:"sqlite://"+home+"/missing?mode=ro",displayName:"Offline database"}},
};
for(const id of accounts){
  const chat=id==="chatgpt";
  credentials[id]={
    key:chat?{kind:"apiKey",apiKey:"private-key"}:{kind:"apiKey",token:"sk-ant-api-private"},
    missing:chat?{kind:"apiKey"}:{kind:"oauth",token:"invalid"},
  };
  if(!chat){
    credentials[id].subscription={kind:"oauth",token:"sk-ant-oat-private"};
    credentials[id].imported={kind:["oauth"],token:"sk-ant-oat-private"};
  }
  for(const name of ["fresh","soon","expired","unknown","typed","retained","denied","refused"]){
    credentials[id][name]={
      ...(chat?{kind:"chatgpt",accessToken:"private-access",accountId:"demo"}:
        {kind:"account",token:"sk-ant-oat-private"}),
      model:"demo-model",email:"old@example.invalid",refreshToken:"private-"+id+"-"+name,
      expiresAt:name==="fresh"?now+3600000:name==="soon"?now+120000:name==="unknown"?undefined:1,
    };
  }
}
const profiles=Object.fromEntries(Object.entries(credentials).map(([id,entries])=>
  [id,Object.keys(entries).map(name=>({name,readOnly:true,description:id+" "+name}))]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
writeFileSync(home+"/vault.path",vault);
const jwt=(v:object)=>"fixture."+Buffer.from(JSON.stringify(v)).toString("base64url")+".test";
const calls:any[]=[];
const server=Bun.serve({...listener,async fetch(req){
  const path=new URL(req.url).pathname;
  const body=await req.json();
  calls.push({path,method:req.method,body});
  const refresh=body.refresh_token;
  if(refresh.endsWith("-denied"))return Response.json({error:"invalid_grant"},{status:401});
  const account="updated@example.invalid";
  return Response.json({
    ...(path==="/oauth/token"?{access_token:jwt({exp:2100000000}),id_token:jwt({email:account})}:
      {access_token:"sk-ant-oat-renewed",account:{email_address:account},expires_in:3600}),
    refresh_token:refresh.endsWith("-typed")?[refresh+"-rotated"]:refresh.endsWith("-retained")?null:refresh.endsWith("-refused")?false:refresh+"-rotated",
  });
}});
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  NODE_ENV:"test",ACCOUNT_FIXTURE:server.url.origin,AGENTIO_NO_AUTO_UPDATE:"1"};
const command=(native:boolean)=>providerCli(native,[],"status::comparison::probe_cli","account-oauth");
async function run(native:boolean){
  calls.length=0;
  writeFileSync(vault,seed);
  return withDashboard(command(native),async(base,cookie)=>{
    async function report(route:string){
      const response=await fetch(base+route,{headers:{cookie},signal:AbortSignal.timeout(20000)});
      assert.equal(response.status,200,route);
      const text=await response.text();
      assert(!/private-|HIDDEN_NAME|sk-ant-|fixture\./.test(text),route+" exposed a credential");
      return JSON.parse(text);
    }
    const skipped=await report("status?test=false");
    assert.equal(calls.length,0);
    assert.equal(readFileSync(vault,"utf8"),seed);
    const checked=await report("status");
    const exchanges=calls.splice(0);
    const after=readFileSync(vault,"utf8");
    const saved=JSON.parse(await decryptVault(after,phrase));
    const individual=[];
    for(const [id,entries] of Object.entries(credentials)){
      for(const name of Object.keys(entries))individual.push(await report("profiles/"+id+"/"+name+"/status"));
    }
    const repeated=await report("status");
    assert.equal(readFileSync(vault,"utf8"),after,"repeat validation rewrote the vault");
    for(const id of accounts){
      for(const name of ["soon","expired","unknown","typed","retained"]){
        const grant=saved.credentials[id][name];
        assert.equal(grant.email,"updated@example.invalid");
        for(const report of [checked,repeated]){
          const row=report.services[id].find(r=>r.profile===name);
          assert.equal(row.status,"ok");
          assert.equal(row.info,id==="chatgpt"?grant.email:"account sign-in");
        }
        const token="private-"+id+"-"+name+(name==="retained"?"":"-rotated");
        assert.deepEqual(grant.refreshToken,name==="typed"?[token]:token);
        assert(grant.expiresAt>now+3500000);
        if(id==="claude")grant.expiresAt="renewed";
      }
      for(const name of ["fresh","denied","refused"])assert.deepEqual(saved.credentials[id][name],credentials[id][name]);
      for(const name of ["denied","refused"])
        assert.equal(checked.services[id].find(r=>r.profile===name).status,"invalid");
    }
    assert.equal(exchanges.length,14);
    assert.equal(calls.length,8);
    assert(calls.every(c=>/-(denied|refused)$/.test(c.body.refresh_token)));
    return {skipped,checked,individual,repeated,saved,exchanges,retries:calls.slice()};
  },env);
}
async function background(native:boolean,locked:boolean){
  calls.length=0;
  const logs=await keepalivePass(command(native),env,locked,()=>assert.deepEqual(calls,[]));
  assert(!/private-|HIDDEN_NAME|sk-ant-|fixture\./.test(logs),"daemon log exposed a credential");
  const saved=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
  for(const name of ["soon","expired","unknown","typed","retained"]){
    const grant=saved.credentials.claude[name];
    assert(grant.expiresAt>now+3500000);
    grant.expiresAt="renewed";
  }
  return {events:logs.match(/keepalive (?:profile|outcome)=.*/g),saved,requests:calls.slice()};
}
try{
  const expected=await run(false),actual=await run(true);
  assert.deepEqual(actual,expected);
  console.log(expected.individual.length+" local dashboard profiles matched Bun across skipped, checked, individual and repeated reports");
  // Cross implementation restarts must only retry failures. A successful
  // exchange (including one retaining the old refresh token) is already durable.
  for(const locked of [false,true]){
    writeFileSync(vault,seed);
    const first=await background(false,locked);
    assert.deepEqual(first.saved,expected.saved);
    assert.equal(first.requests.length,14);
    const bunVault=readFileSync(vault);
    const second=await background(false,!locked);
    assert.deepEqual(second.saved,first.saved);
    assert.equal(second.requests.length,4);
    assert(second.requests.every(c=>/-(denied|refused)$/.test(c.body.refresh_token)));
    writeFileSync(vault,seed);
    assert.deepEqual(await background(true,locked),first);
    const rustVault=readFileSync(vault);
    assert.deepEqual(await background(true,!locked),second);
    writeFileSync(vault,bunVault);
    assert.deepEqual(await background(true,!locked),second);
    writeFileSync(vault,rustVault);
    assert.deepEqual(await background(false,!locked),second);
  }
  console.log("ChatGPT and Claude background refresh matched on locked and unlocked starts and cross-daemon restarts");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
