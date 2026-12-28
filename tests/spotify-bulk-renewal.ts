import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {https,listener} from "./provider-https";
import {withDashboard} from "./with-dashboard";

assert(https);
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/spotify-bulk-"),phrase="temporary Spotify test vault";
const vault=home+"/vault.enc";
writeFileSync(home+"/vault.path",vault);
writeFileSync(home+"/xdg-open","#!/bin/sh\nexit 0\n",{mode:0o700});
const profiles={spotify:["fresh","stale","broken","expired","missing"].map(name=>({
  name,readOnly:name!=="broken",description:"Keep "+name
}))};
const original=Object.fromEntries(profiles.spotify.slice(0,-1).map(({name,readOnly})=>[name,{
  clientId:"app-"+name,accessToken:"old-"+name,refreshToken:"refresh-"+name,readOnly,
  userId:"previous-"+name,displayName:"Previous",extra:"keep",scopes:["user-library-read"],
  authorizedAt:new Date(Date.now()-(name==="expired"?190:10)*86400000).toISOString(),
  expiryDate:name==="stale"||name==="expired"?1:Date.now()+86400000
}]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials:{spotify:original}}),phrase);
const env={...process.env,PATH:home+":"+process.env.PATH,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",
  AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const calls:string[]=[],challenges=new Map<string,string>();
const redirect="http://127.0.0.1:3010/callback";
let decline=false,identityFailure=false;
const server=Bun.serve({...listener,async fetch(req){
  const url=new URL(req.url);
  if(url.hostname==="accounts.spotify.com"){
    assert.equal(url.pathname,"/api/token");
    assert.equal(req.method,"POST");
    const fields=Object.fromEntries(new URLSearchParams(await req.text()));
    const name=fields.client_id.slice(4);
    if(fields.grant_type==="refresh_token"){
      calls.push("refresh "+name);
      assert.equal(fields.refresh_token,"refresh-"+name);
      if(name==="stale")return Response.json({access_token:"auto-stale",refresh_token:"rotated",expires_in:3600});
      return Response.json({error:"invalid_grant"},{status:400});
    }
    calls.push("exchange "+name);
    assert.equal(fields.grant_type,"authorization_code");
    assert.equal(fields.code,"fixture-"+name);
    assert.equal(fields.redirect_uri,redirect);
    assert.equal(createHash("sha256").update(fields.code_verifier).digest("base64url"),challenges.get(name));
    if(!decline&&!identityFailure&&name==="broken")return Response.json({error:"invalid_grant"},{status:400});
    return Response.json({access_token:"new-"+name,refresh_token:"replacement-"+name,expires_in:3600,
      scope:name==="broken"?"user-read-private user-library-modify":""});
  }
  assert.equal(url.href,"https://api.spotify.com/v1/me");
  const token=req.headers.get("authorization")!.slice("Bearer ".length);
  calls.push("check "+token);
  if(token==="new-broken"&&identityFailure){
    return Response.json({error:{message:"Identity unavailable\nSuggestion: try again"}},{status:503});
  }
  if(token==="old-broken")return Response.json({error:{message:"Invalid access token"}},{status:401});
  return Response.json({id:"id-"+token,display_name:"User "+token});
}});

async function run(cli:string[],interactive:boolean){
  writeFileSync(vault,seed,{mode:0o600});
  calls.length=0;
  challenges.clear();
  const start=Date.now();
  const cmd=interactive?["script","-qec",cli.join(" ")+" reauth","/dev/null"]:[...cli,"reauth","--all"];
  const child=Bun.spawn(cmd,{env:{...env,TERM:"xterm"},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:20000});
  let log="",cursor=0,selected=false;
  const links:string[]=[],states=new Set<string>();
  async function prompts(){
    for await(const part of (interactive?child.stdout:child.stderr).pipeThrough(new TextDecoderStream())){
      log+=part;
      if(interactive&&!selected&&log.includes("Select profiles to re-authenticate:")){
        selected=true;
        await Bun.sleep(100);
        child.stdin.write("a21\r");
        await child.stdin.flush();
      }
      const pending=log.slice(cursor);
      if(!pending.includes("Redirect URL (or code)"))continue;
      cursor=log.length;
      const link=new URL(pending.match(/https:\/\/accounts\.spotify\.com\/authorize\?\S+/)![0]);
      const params=link.searchParams;
      const name=["broken","expired"][links.length];
      assert.equal(params.get("client_id"),"app-"+name);
      assert.equal(params.get("redirect_uri"),redirect);
      assert.equal(params.get("code_challenge_method"),"S256");
      assert.equal(params.get("scope")!.includes("user-library-modify"),name==="broken");
      challenges.set(name,params.get("code_challenge")!);
      const state=params.get("state")!;
      assert(state&&!states.has(state));
      states.add(state);
      const callback=new URL(redirect);
      callback.searchParams.set("state",state);
      const denied=decline&&name==="expired";
      if(denied)callback.searchParams.set("error","access_denied");
      else callback.searchParams.set("code","fixture-"+name);
      const page=await fetch(callback);
      assert.equal(page.status,200);
      assert((await page.text()).includes(denied?"Authorization Failed":"Authorization Successful!"));
      params.delete("state");
      params.delete("code_challenge");
      links.push(link.href);
    }
  }
  const [status,other]=await Promise.all([child.exited,new Response(interactive?child.stderr:child.stdout).text(),prompts()])
    .finally(()=>{if(child.exitCode===null)child.kill()});
  log=(log+other).replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
  assert.equal(status,0);
  assert.equal(links.length,2);
  assert.doesNotMatch(log,/fixture-|replacement-|refresh-/);
  const unchanged=decline?"expired":"broken",renewed=decline?"broken":"expired";
  assert(log.includes("Failed to reauth spotify / "+unchanged));
  assert(log.includes("Done (User new-"+renewed+")"));
  assert.equal(log.includes("Spotify client ID is missing"),!interactive);
  assert.deepEqual(calls,["check old-fresh","refresh stale","check auto-stale","check old-broken","refresh broken",
    "exchange broken",...(identityFailure?["check new-broken"]:[]),...(decline?[]:["exchange expired"]),"check new-"+renewed]);
  const snapshot=readFileSync(vault,"utf8");
  const data=JSON.parse(await decryptVault(snapshot,phrase));
  assert.deepEqual(data.config.profiles,profiles);
  const grants=data.credentials.spotify;
  assert.deepEqual(grants.fresh,original.fresh);
  assert.deepEqual(grants[unchanged],original[unchanged]);
  assert.equal(grants.missing,undefined);
  assert.equal(grants.stale.authorizedAt,original.stale.authorizedAt);
  assert.equal(grants.stale.refreshToken,"rotated");
  assert.equal(grants[renewed].refreshToken,"replacement-"+renewed);
  assert.equal(grants[renewed].userId,"id-new-"+renewed);
  assert.deepEqual(grants[renewed].scopes,decline?["user-read-private","user-library-modify"]:original.expired.scopes);
  const signed=Date.parse(grants[renewed].authorizedAt);
  assert(signed>=start&&signed<=Date.now());
  delete grants[renewed].authorizedAt;
  for(const name of ["stale",renewed]){
    assert(grants[name].expiryDate>=start+3600000&&grants[name].expiryDate<=Date.now()+3600000);
    delete grants[name].expiryDate;
  }
  const diagnostics=log.split(/\r?\n/).filter(line=>/Failed to reauth|^Suggestion:|Done \(/.test(line));
  return {snapshot,result:{grants,calls:calls.slice(),links,diagnostics}};
}

async function dashboard(cli:string[],snapshot:string){
  writeFileSync(vault,snapshot);
  calls.length=0;
  return withDashboard(cli,async(base,cookie)=>{
    const reports=[];
    for(const route of ["status","profiles/spotify/expired/status","profiles/spotify/stale/status"]){
      const response=await fetch(base+route,{headers:{cookie}});
      assert.equal(response.status,200);
      const report=await response.json();
      delete report.version;
      reports.push(report);
    }
    assert.equal(readFileSync(vault,"utf8"),snapshot);
    return {reports,calls:calls.slice()};
  },env);
}
try{
  for(const [interactive,failure] of [[false,"grant"],[true,"grant"],[true,"decline"],[false,"identity"]] as const){
    decline=failure==="decline";
    identityFailure=failure==="identity";
    const expected=await run(bun,interactive);
    const actual=await run(rust,interactive);
    assert.deepEqual(actual.result,expected.result);
    const checked=await dashboard(bun,actual.snapshot);
    assert.deepEqual(checked.reports[0].services.spotify.map(row=>row.status),
      decline?["ok","ok","ok","invalid","no-creds"]:["ok","ok","invalid","ok","no-creds"]);
    assert.deepEqual(await dashboard(rust,expected.snapshot),checked);
  }
  console.log("Spotify bulk renewal, callback reuse, declined consent and cross-CLI dashboard checks matched");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
