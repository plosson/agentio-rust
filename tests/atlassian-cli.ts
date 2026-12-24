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
