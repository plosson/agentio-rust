import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/atlassian-cli-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",
  AGENTIO_PASSPHRASE:"synthetic fixture only",AGENTIO_NO_AUTO_UPDATE:"1",
  AGENTIO_ATLASSIAN_CLIENT_ID:"demo-id",AGENTIO_ATLASSIAN_CLIENT_SECRET:"demo-secret"};
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env}).exitCode,0);
function run(client:string[],service:string,redirect:string,busy=false){
  const child=Bun.spawnSync([...client,"profile","add",service,"--no-browser"],{
    env,stdin:Buffer.from(redirect+"\n"),timeout:10000
  });
  const err=child.stderr.toString();
  const url=err.match(/https:\/\/auth\.atlassian\.com\/authorize\?\S+/)?.[0];
  assert.equal(!!url,!busy);
  if(url){
    const params=new URL(url).searchParams;
    assert.equal(params.get("redirect_uri"),"http://localhost:9999/callback");
    assert(params.get("state"));
    assert(!params.has("client_secret"));
  }
  assert((child.exitCode??0)>0);
  return {status:child.exitCode,out:child.stdout.toString(),err:url?err.replace(url,"<url>"):err};
}
for(const service of ["jira","confluence"]){
  for(const redirect of ["","https://[","http://localhost:9999/callback?state=bad&code=x",
    "http://localhost:9999/callback?error=access_denied&error_description=Cancelled"]){
    const expected=run(bun,service,redirect);
    assert.deepEqual(run(rust,service,redirect),expected);
  }
}
const occupied=Bun.serve({hostname:"::",port:9999,fetch(){return new Response(null,{status:500})}});
try{
  for(const service of ["jira","confluence"]){
    const expected=run(bun,service,"",true);
    assert.deepEqual(run(rust,service,"",true),expected);
  }
}finally{occupied.stop(true)}
console.log("Matched 10 Jira and Confluence CLI failures for pasted redirects and busy callback ports");

Object.assign(process.env,env);
const {saveProfile}=await import("../../src/config/profile-store");
for(const service of ["jira","confluence"] as const){
  await saveProfile(service,"viewer",{
    accessToken:"synthetic",cloudId:"team",siteUrl:"https://team.example.org",
    expiryDate:Date.now()+3600000
  },{readOnly:true});
}
function execute(client:string[],argv:string[],input:string){
  const child=Bun.spawnSync([...client,...argv],{env,stdin:input?Buffer.from(input):"ignore",timeout:10000});
  return {status:child.exitCode,out:child.stdout.toString(),err:child.stderr.toString()};
}
let comparisons=0;
for(const args of [
  ["confluence","create","--title","New","--space","OPS"],
  ["confluence","update","77"],["confluence","comment","77"],["jira","comment","OPS-1"]
]){
  for(const [suffix,stdin] of [
    [[], "\ufeff  "],
    [[], "text via stdin\n"],[args[1]==="comment"?["text"]:["--content","text"],""],
    [[], " \n"]
  ] as const){
    const argv=[...args,...suffix,"--profile","viewer"];
    const expected=execute(bun,argv,stdin);
    assert.equal(expected.status,stdin.trim()||suffix.length?2:1,expected.err);
    assert.deepEqual(execute(rust,argv,stdin),expected);
    comparisons++;
  }
}
for(const argv of [
  ["jira","transition","OPS-1","12"],
  ["jira","search","--profile","missing","--json"],
  ["confluence","get","77","--profile","missing"],
  ["confluence","create","--title","New","--content","text"],
  ["confluence","get","77","--format","html"]
]){
  const expected=execute(bun,argv,"");
  assert.notEqual(expected.status,0);
  assert.deepEqual(execute(rust,argv,""),expected);
  comparisons++;
}
console.log("Matched "+comparisons+" Jira and Confluence profile and write checks with a disposable vault");
