import assert from "node:assert/strict";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
import {https,listener} from "./provider-https";
import {googleCli} from "./google-terminal";
import {withDashboard} from "./with-dashboard";

assert(https);
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/google-bulk-"),phrase="temporary team vault",vault=home+"/vault.enc";
writeFileSync(home+"/vault.path",vault);
writeFileSync(home+"/xdg-open","#!/bin/sh\nexit 0\n",{mode:0o700});
const env={...process.env,PATH:home+":"+process.env.PATH,HOME:home,AGENTIO_HOME:home,
  AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_KEEPALIVE_HOURS:"0",
  NODE_ENV:"test",AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"test-secret"};
const services=["gmail","gcal","gtasks","gchat","gdrive","gdocs","gsheets","gslides","gscript"];
const snake=(id:string)=>["gmail","gcal","gtasks"].includes(id);
const profiles=Object.fromEntries(services.map(id=>[id,[{name:"team",description:"Keep "+id,readOnly:id!=="gdrive"}]]));
const credentials=Object.fromEntries(services.map(id=>[id,id==="gslides"?{}:{team:{
  email:"previous@example.org",custom:id,scope:"old",
  ...(id==="gdrive"?{accessLevel:"full"}:id==="gchat"?{type:"oauth"}:{}),
  [snake(id)?"access_token":"accessToken"]:"old-"+id,
  [snake(id)?"refresh_token":"refreshToken"]:"previous-"+id,
  [snake(id)?"expiry_date":"expiryDate"]:1
}}]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
const failures=["gmail","gdocs","gsheets"];
const calls:string[]=[],redirects=new Map<string,string>();
let first=false,port=3000;
const server=Bun.serve({...listener,async fetch(req){
  const u=new URL(req.url);
  if(u.pathname==="/token"){
    assert.equal(u.hostname,"oauth2.googleapis.com");
    const grant=new URLSearchParams(await req.text());
    assert.equal(grant.get("client_id"),"fixture");
    assert.equal(grant.get("client_secret"),"test-secret");
    if(grant.get("grant_type")==="refresh_token"){
      const token=grant.get("refresh_token")!;
      calls.push("refresh "+token);
      if(token==="previous-gtasks")return Response.json({access_token:"auto-gtasks",expires_in:3600});
      return Response.json({error:"invalid_grant"},{status:400});
    }
    assert.equal(grant.get("grant_type"),"authorization_code");
    const id=grant.get("code")!.slice("answer-".length);
    assert.equal(grant.get("redirect_uri"),redirects.get(id));
    calls.push("exchange "+id);
    if(first&&id==="gdocs")return Response.json({error:"invalid_grant"},{status:400});
    return Response.json({access_token:"new-"+id,expires_in:3600,scope:"granted-"+id,
      ...(id==="gcal"||id==="gdrive"?{}:{refresh_token:"replacement-"+id})});
  }
  const access=req.headers.get("authorization")!;
  calls.push([access,u.hostname,decodeURIComponent(u.pathname),[...u.searchParams].sort()].join(" "));
  if(u.pathname==="/oauth2/v2/userinfo"){
    if(first&&access==="Bearer new-gsheets")return Response.json({});
    return Response.json({email:access.slice("Bearer new-".length)+"@example.org"});
  }
  assert.match(access,/^Bearer (new-|auto-)/);
  return Response.json({emailAddress:"owner@example.org",id:"owner@example.org",files:[],spaces:[]});
}});

async function renew(native:boolean,expected:string[]){
  const before=readFileSync(vault,"utf8");
  const prior=JSON.parse(await decryptVault(before,phrase)).credentials;
  const start=Date.now();
  calls.length=0;
  redirects.clear();
  const links:string[]=[],states=new Set<string>();
  const child=Bun.spawn(googleCli(native,["reauth","--all"]),{env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:30000});
  let err="",cursor=0;
  async function prompts(){
    for await(const part of child.stderr.pipeThrough(new TextDecoderStream())){
      err+=part;
      const pending=err.slice(cursor);
      if(!pending.includes("Redirect URL (or code):"))continue;
      cursor=err.length;
      const id=pending.match(/Re-authenticating (\w+) \/ team\.\.\./)![1];
      assert(expected.includes(id)&&!redirects.has(id),id);
      const url=new URL(pending.match(/https:\/\/accounts\.google\.com\/\S+/)![0]);
      const params=url.searchParams;
      const redirect=params.get("redirect_uri")!;
      assert.equal(redirect,"http://localhost:"+port+"/callback",id);
      redirects.set(id,redirect);
      const callback=new URL(redirect);
      const state=params.get("state");
      if(native||state){
        assert(state&&!states.has(state));
        states.add(state);
        callback.searchParams.set("state",state);
      }
      const scopes=params.get("scope")!.split(" ");
      assert(scopes.includes("https://www.googleapis.com/auth/userinfo.email"));
      if(id==="gdrive")assert(scopes.includes("https://www.googleapis.com/auth/drive"));
      params.delete("state");
      params.sort();
      links.push(url.href);
      const denied=first&&id==="gmail";
      if(denied)callback.searchParams.set("error","access_denied");
      else callback.searchParams.set("code","answer-"+id);
      const page=await fetch(callback,{signal:AbortSignal.timeout(3000)});
      assert.equal(page.status,200);
      assert((await page.text()).includes(denied?"Authorization Failed":"Authorization Successful!"));
    }
  }
  const [status,out]=await Promise.all([child.exited,new Response(child.stdout).text(),prompts()])
    .finally(()=>{if(child.exitCode===null)child.kill()});
  assert.equal(status,0);
  assert.doesNotMatch(err+out,/test-secret|previous-|replacement-|answer-/);
  assert.deepEqual([...redirects.keys()].sort(),expected.slice().sort());
  const after=readFileSync(vault,"utf8");
  const data=JSON.parse(await decryptVault(after,phrase));
  assert.deepEqual(data.config.profiles,profiles);
  if(!expected.length){
    assert.equal(before,after);
    assert.match(out,/All profiles are valid/);
  }
  for(const id of services){
    const team=data.credentials[id].team;
    const expiry=snake(id)?"expiry_date":"expiryDate";
    const failed=first&&failures.includes(id);
    assert.equal(err.includes("Failed to reauth "+id+" / team"),failed);
    if(failed||!first&&!expected.includes(id))assert.deepEqual(team,prior[id].team,id);
    else assert(team[expiry]>=start+3600000&&team[expiry]<=Date.now()+3600000,id);
    assert.equal(team.custom,id==="gslides"?undefined:id);
    if(id==="gdrive")assert.equal(team.accessLevel,"full");
    if(id==="gchat")assert.equal(team.type,"oauth");
    if(!failed){
      assert.equal(team[snake(id)?"access_token":"accessToken"],id==="gtasks"?"auto-gtasks":"new-"+id);
      if(id!=="gtasks")assert.equal(team.email,id+"@example.org");
      if(id==="gcal"||id==="gdrive")assert.equal(team[snake(id)?"refresh_token":"refreshToken"],undefined);
    }
    delete team[expiry];
  }
  return {out,links,calls:calls.slice(),credentials:data.credentials,errors:err.match(/Failed to reauth [^\r\n]+/g)??[]};
}

async function exercise(native:boolean){
  writeFileSync(vault,seed,{mode:0o600});
  first=true;
  const partial=await renew(native,services.filter(id=>id!=="gtasks"));
  first=false;
  const retry=await renew(!native,failures);
  const valid=await renew(native,[]);
  calls.length=0;
  const snapshot=readFileSync(vault,"utf8");
  const rows=await withDashboard(googleCli(!native,[]),async(base,cookie)=>{
    const response=await fetch(base+"status",{headers:{cookie}});
    assert.equal(response.status,200);
    const report=await response.json();
    for(const id of services)assert.equal(report.services[id][0].status,"ok",id);
    return report.services;
  },env);
  assert.equal(readFileSync(vault,"utf8"),snapshot);
  return {partial,retry,valid,rows,calls:calls.slice()};
}
try{
  for(port of [3000,3001]){
    // A real listener must be skipped. A previous denied sign-in must not
    // cause an otherwise free port to be skipped for the next service.
    const occupied=port===3001?Bun.serve({hostname:"127.0.0.1",port:3000,
      fetch(){throw Error("Unexpected request to occupied callback port")}}):null;
    try{
      const reference=await exercise(false);
      assert.deepEqual(await exercise(true),reference);
    }finally{occupied?.stop(true)}
  }
  console.log("Google bulk renewal, declined consent, cross-CLI retries and dashboard checks matched across nine services");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
