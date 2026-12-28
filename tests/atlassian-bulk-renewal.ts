import assert from "node:assert/strict";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
import {https,listener} from "./provider-https";
import {withDashboard} from "./with-dashboard";

assert(https);
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/atlassian-bulk-"),phrase="temporary team vault",vault=home+"/vault.enc";
writeFileSync(home+"/vault.path",vault);
writeFileSync(home+"/xdg-open","#!/bin/sh\nexit 0\n",{mode:0o700});
const env={...process.env,PATH:home+":"+process.env.PATH,HOME:home,AGENTIO_HOME:home,
  AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_KEEPALIVE_HOURS:"0",
  NODE_ENV:"test",TERM:"xterm",AGENTIO_ATLASSIAN_CLIENT_ID:"demo-id",AGENTIO_ATLASSIAN_CLIENT_SECRET:"demo-secret"};
const bun=["bun","--preload","./tests/atlassian-test-app.ts","../src/index.ts"];
const rust=["./target/release/agentio"];
const services=["jira","confluence"];
const profiles=Object.fromEntries(services.map(service=>[service,[
  {name:"team",description:service+" workspace",readOnly:service==="confluence"},
  {name:"current",readOnly:true}
]]));
const credentials=Object.fromEntries(services.map(service=>[service,{
  team:{cloudId:"old",siteUrl:"https://old.example.org",accessToken:"old-"+service,
    refreshToken:"previous-"+service,expiryDate:1,extra:"keep-"+service},
  current:{cloudId:"current",siteUrl:"https://current.example.org",accessToken:"current-"+service}
}]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
const redirect="http://localhost:9999/callback";
let scenario="";
const calls:string[]=[];
function unchanged(service:string){
  return service==="jira"?["empty","skip"].includes(scenario):["decline","interrupt"].includes(scenario);
}
function chooseSites(){
  return scenario==="choose"||scenario==="interrupt";
}
const server=Bun.serve({...listener,async fetch(req){
  const u=new URL(req.url);
  if(u.hostname==="auth.atlassian.com"){
    assert.equal(u.pathname,"/oauth/token");
    assert.equal(req.method,"POST");
    const grant=await req.json();
    assert.equal(grant.client_id,"demo-id");
    assert.equal(grant.client_secret,"demo-secret");
    if(grant.grant_type==="refresh_token"){
      calls.push("refresh "+grant.refresh_token);
      return new Response("expired",{status:400});
    }
    assert.equal(grant.grant_type,"authorization_code");
    assert.equal(grant.redirect_uri,redirect);
    const service=grant.code.slice("answer-".length);
    assert(services.includes(service));
    calls.push("exchange "+service);
    return Response.json({access_token:"new-"+service,expires_in:3600,
      ...(service==="jira"?{refresh_token:"replacement-jira"}:{})});
  }
  assert.equal(u.hostname,"api.atlassian.com");
  const token=req.headers.get("authorization")!.slice("Bearer ".length);
  calls.push(token+" "+u.pathname+u.search);
  if(u.pathname==="/oauth/token/accessible-resources"){
    if(scenario==="empty"&&token==="new-jira")return Response.json([]);
    const site={id:token,url:"https://"+token+".example.org",name:"Selected"};
    return Response.json(chooseSites()?[{id:"first",url:"https://first.example.org",name:"First"},site]:[site]);
  }
  if(u.pathname.endsWith("/myself"))return Response.json({displayName:"User "+token});
  assert(u.pathname.endsWith("/spaces"));
  return Response.json({results:[]});
}});

async function run(cli:string[]){
  writeFileSync(vault,seed,{mode:0o600});
  calls.length=0;
  const interactive=chooseSites()||scenario==="skip";
  const args=interactive?["script","-qec",cli.join(" ")+" reauth","/dev/null"]:[...cli,"reauth","--all"];
  const start=Date.now();
  const child=Bun.spawn(args,{env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:20000});
  let log="",cursor=0,selected=false,choices=0;
  const links:string[]=[],states=new Set<string>();
  async function prompts(){
    for await(const part of (interactive?child.stdout:child.stderr).pipeThrough(new TextDecoderStream())){
      log+=part;
      const pending=log.slice(cursor).replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
      if(interactive&&!selected&&pending.includes("Select profiles to re-authenticate:")){
        selected=true;
        await Bun.sleep(100);
        child.stdin.write(scenario==="skip"?"1\r":"\r");
        await child.stdin.flush();
      }
      if(pending.includes("Selected (https://new-")&&choices<links.length){
        choices++;
        cursor=log.length;
        await Bun.sleep(100);
        child.stdin.write(scenario==="interrupt"&&choices===2?"\x03":"\x1b[B\r");
        await child.stdin.flush();
      }
      if(!pending.includes("Redirect URL (or code):"))continue;
      cursor=log.length;
      const service=pending.match(/Re-authenticating (jira|confluence) \/ team\.\.\./)![1];
      const url=new URL(pending.match(/https:\/\/auth\.atlassian\.com\/authorize\?\S+/)![0]);
      const params=url.searchParams;
      assert.equal(params.get("redirect_uri"),redirect);
      assert.equal(params.get("client_id"),"demo-id");
      assert(params.get("scope")!.includes(service==="jira"?"read:jira-work":"read:page:confluence"));
      const state=params.get("state")!;
      assert(state&&!states.has(state));
      states.add(state);
      params.delete("state");
      params.sort();
      links.push(url.href);
      const callback=new URL(redirect);
      callback.hostname=service==="jira"?"127.0.0.1":"[::1]";
      callback.searchParams.set("state",state);
      const denied=scenario==="decline"&&service==="confluence";
      if(denied)callback.searchParams.set("error","access_denied");
      else callback.searchParams.set("code","answer-"+service);
      const page=await fetch(callback,{signal:AbortSignal.timeout(3000)});
      assert.equal(page.status,200);
      assert((await page.text()).includes(denied?"Authorization Failed":"Authorization Successful!"));
    }
  }
  const [status,other]=await Promise.all([child.exited,new Response(interactive?child.stderr:child.stdout).text(),prompts()])
    .finally(()=>{if(child.exitCode===null)child.kill()});
  log=(log+other).replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
  assert.equal(status,0);
  assert.equal(links.length,scenario==="skip"?1:2);
  assert.equal(choices,chooseSites()?2:0);
  assert.doesNotMatch(log,/demo-secret|replacement-jira|previous-|answer-/);
  const snapshot=readFileSync(vault,"utf8");
  const data=JSON.parse(await decryptVault(snapshot,phrase));
  assert.deepEqual(data.config.profiles,profiles);
  for(const service of services){
    const {team,current}=data.credentials[service];
    assert.deepEqual(current,credentials[service].current);
    assert(calls.includes("refresh previous-"+service));
    if(unchanged(service)){
      assert.deepEqual(team,credentials[service].team);
      assert.equal(log.includes("Failed to reauth "+service+" / team"),scenario!=="skip");
      if(scenario==="skip")assert(!calls.includes("exchange jira"));
      continue;
    }
    assert.equal(team.cloudId,"new-"+service);
    assert.equal(team.siteUrl,"https://new-"+service+".example.org");
    assert.equal(team.extra,"keep-"+service);
    assert.equal(team.refreshToken,service==="jira"?"replacement-jira":undefined);
    assert(team.expiryDate>=start+3600000&&team.expiryDate<=Date.now()+3600000);
    delete team.expiryDate;
  }
  if(scenario==="interrupt")assert.match(log,/User force closed the prompt with SIGINT/);
  const failures=log.match(/Failed to reauth [^\r\n]+/g)??[];
  return {snapshot,result:{calls:calls.slice(),links,failures,credentials:data.credentials}};
}

async function dashboard(cli:string[],snapshot:string){
  calls.length=0;
  writeFileSync(vault,snapshot);
  return withDashboard(cli,async(base,cookie)=>{
    const response=await fetch(base+"status",{headers:{cookie}});
    assert.equal(response.status,200);
    const report=await response.json();
    assert.equal(readFileSync(vault,"utf8"),snapshot);
    for(const service of services){
      assert.deepEqual(report.services[service].map(row=>row.status),[unchanged(service)?"invalid":"ok","ok"]);
      if(!unchanged(service))assert(calls.some(call=>call.startsWith("new-"+service+" /ex/"+service+"/new-"+service+"/")));
    }
    return {services:report.services,calls:calls.slice()};
  },env);
}
try{
  for(scenario of ["both","empty","decline","choose","interrupt","skip"]){
    const expected=await run(bun);
    const actual=await run(rust);
    assert.deepEqual(actual.result,expected.result);
    assert.deepEqual(await dashboard(rust,expected.snapshot),await dashboard(bun,actual.snapshot));
  }
  console.log("Jira and Confluence bulk renewal matched for shared profile names, site selection, failures and dashboard checks");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
