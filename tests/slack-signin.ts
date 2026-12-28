import assert from "node:assert/strict";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";
import {https,listener} from "./provider-https";

assert(https);
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/slack-signin-"),phrase="temporary Slack fixture passphrase";
const token="xoxp-synthetic-signin",vault=home+"/vault.enc";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
  AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
const bun=["bun","../src/index.ts"],rust=["./target/release/agentio"];
const empty=await encryptVault(JSON.stringify({version:1,config:{profiles:{}},credentials:{}}),phrase);
writeFileSync(home+"/vault.path",vault);
let reply:object={},calls:unknown[]=[];
const server=Bun.serve({...listener,async fetch(req){
  calls.push([req.method,req.url,await req.text(),req.headers.get("authorization")==="Bearer "+token]);
  return Response.json(reply);
}});
const valid={ok:true,team:"Blue Team",team_id:"T01",user:"alice",user_id:"U01"};
const invalid={toString:null};
const cases=[
  valid,{...valid,user:undefined},{...valid,user:null},{...valid,user:42},{...valid,user:false},
  {...valid,user:{name:"alice"}},{...valid,user:["alice",null,"bob"]},{...valid,team_id:invalid},
  {...valid,user:invalid},{...valid,user:["alice",invalid]},{...valid,user:{toString:"hidden"}},
  {...valid,team:null,user:invalid},{...valid,team:42,user:invalid},{ok:false,error:"invalid_auth"}
];
async function run(client:string[],settings:NodeJS.ProcessEnv,name:string){
  calls=[];
  const child=Bun.spawn([...client,"slack","profile","add","--token","--profile",name,"--read-only"],{
    env:settings,stdin:Buffer.from(token+"\n"),stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert(!child.signalCode);
  assert(!(out+err).includes(token));
  assert.deepEqual(calls,[["POST","https://slack.com/api/auth.test","",true]]);
  return {code,out,err,calls};
}
async function local(client:string[]){
  writeFileSync(vault,empty);
  const result=await run(client,env,"demo");
  const after=readFileSync(vault,"utf8");
  if(result.code!==0){
    assert(after===empty,"Rejected Slack sign-in changed the vault");
    return result;
  }
  const data=JSON.parse(await decryptVault(after,phrase));
  const profiles=data.config.profiles.slack;
  const credentials=data.credentials.slack.demo;
  assert.equal(credentials.token,token);
  assert.equal(profiles[0].readOnly,true);
  return {...result,profiles,credentials};
}
async function remote(daemon:string[],client:string[]){
  writeFileSync(vault,empty);
  const dir=mkdtempSync(home+"/client-");
  return withDashboard(daemon,async(base,cookie)=>{
    const grant=Bun.spawnSync([...daemon,"key","create","manager","--url",new URL(base).origin,
      "--all","--can-manage-profiles","--requests-per-minute","unlimited"],{env,stdin:"ignore",timeout:12000});
    assert.equal(grant.exitCode,0,grant.stderr.toString());
    const settings={...env,AGENTIO_TOKEN:grant.stdout.toString().trim(),AGENTIO_PASSPHRASE:"",HOME:dir,AGENTIO_HOME:dir};
    async function profiles(){
      const res=await fetch(base+"status?test=false",{headers:{cookie}});
      assert.equal(res.status,200);
      return (await res.json()).services.slack??[];
    }
    reply={...valid,user:["alice",invalid]};
    const rejected=await run(client,settings,"work");
    assert.equal(rejected.code,1);
    assert.match(rejected.err,/No default value/);
    assert.deepEqual(await profiles(),[]);
    reply=valid;
    const added=await run(client,settings,"work");
    assert.equal(added.code,0,added.err);
    const origin=new URL(base).origin;
    assert(added.err.includes("Stored on the vault hub at "+origin));
    added.err=added.err.replace(origin,"HUB");
    const rows=await profiles();
    assert.deepEqual(rows.map(row=>[row.profile,row.readOnly]),[["work",true]]);
    const checks=[];
    for(const identity of [valid,{...valid,user:invalid},{...valid,team:[invalid]},valid]){
      reply=identity;
      calls=[];
      const res=await fetch(base+"profiles/slack/work/status",{headers:{cookie}});
      assert.equal(res.status,200);
      assert.deepEqual(calls,[["POST","https://slack.com/api/auth.test","",true]]);
      const result=await res.json();
      assert.equal(result.status==="ok",identity===valid);
      if(identity!==valid)assert.match(result.error,/No default value/);
      checks.push(result);
    }
    return {rejected,added,rows,checks};
  },env);
}
try{
  for(const [index,body] of cases.entries()){
    reply=body;
    const expected=await local(bun),actual=await local(rust);
    assert.equal(expected.code===0,index<8);
    assert.deepEqual(actual,expected,"Slack sign-in case "+index);
  }
  console.log("Matched",cases.length,"Slack HTTPS sign-ins and vault outcomes");
  const reference=await remote(bun,bun);
  for(const [daemon,client] of [[bun,rust],[rust,bun],[rust,rust]]){
    assert.deepEqual(await remote(daemon,client),reference);
  }
  console.log("Verified Slack setup rejection and retry with both clients against both hubs");
}finally{
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
