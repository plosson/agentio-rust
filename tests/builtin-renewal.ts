import catalog from "../catalog.json";
import {decryptVault} from "../../src/vault/crypto";
import {mkdtempSync,readFileSync,existsSync,rmSync} from "node:fs";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {createInterface} from "node:readline";
import assert from "node:assert/strict";
assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys((await import("node:os")).networkInterfaces()),["lo"]);
assert.equal(catalog.services.length,33);

const home=mkdtempSync("/tmp/reauth-all-");
const phrase="disposable renewal fixture";
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",NODE_ENV:"test",AGENTIO_TOKEN:"",
  AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_PASSPHRASE:phrase});
for(const provider of ["GOOGLE","GITHUB","ATLASSIAN"]){
  process.env["AGENTIO_"+provider+"_CLIENT_ID"]="fixture";
  process.env["AGENTIO_"+provider+"_CLIENT_SECRET"]="synthetic";
}
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const path=home+"/config/vault.enc";
const snapshot=async()=>{
  const data=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
  return {profiles:data.config.profiles,credentials:data.credentials};
};

// Compare the actual provider, callback, scopes and consent parameters.
// Registrations vary by build, and the random values vary by invocation.
function normalize(raw:string,native:boolean){
  const url=new URL(raw);
  if(!url.searchParams.has("client_id"))return raw;
  const google=url.hostname==="accounts.google.com";
  if(native||!google)assert(url.searchParams.get("state"));
  url.searchParams.delete("state");
  if(url.searchParams.has("code_challenge")){
    assert.match(url.searchParams.get("code_challenge")!,/^[\w-]{43}$/);
    url.searchParams.set("code_challenge","generated");
  }
  assert(url.searchParams.get("client_id"));
  url.searchParams.set("client_id","registration");
  url.searchParams.sort();
  return url.href;
}

function run(cmd:string[],service:string,token:string){
  const env=token?{...process.env,AGENTIO_HOME:home+"/client",AGENTIO_TOKEN:token}:process.env;
  const answer=service==="picsi"?"\x04":"http://127.0.0.1/callback?error=access_denied&error_description=cancelled\n";
  const child=Bun.spawnSync([...cmd,"profile","reauth",service,"absent","--no-browser"],
    {env,timeout:10000,stdin:Buffer.from(answer)});
  assert.notEqual(child.exitCode,null,service);
  const err=child.stderr.toString().replace(/https?:\/\/[^\s]+/g,raw=>normalize(raw,cmd===rust));
  return {code:child.exitCode,out:child.stdout.toString(),err};
}

const missing:Record<string,RegExp>={
  dropbox:/Dropbox app key is missing/,revolut:/Revolut client configuration is missing/,
  spotify:/Spotify client ID is missing/,falco:/no stored Falco credentials/,kite:/has no URL/,
  claude:/Paste the whole code/
};
const skip=new Set(["slack","discourse","sql","whatsapp","memory","notes","pagerio","metube",
  "higgsfield","jev","secrets","elastic","recommand"]);

async function compare(label:string,token=""){
  const before=await snapshot();
  for(const id of catalog.services){
    // Rust accepts manual entry for Picsi. Cancel without supplying a token.
    if(id==="picsi"){
      const result=run(rust,id,token);
      assert.equal(result.code,0);
      assert.match(result.out,/Picsi session token/);
      assert.equal(result.err,"");
      continue;
    }
    const expected=run(reference,id,token);
    assert.deepEqual(run(rust,id,token),expected,label+" "+id);
    if(skip.has(id)){
      assert.equal(expected.code,0,id);
      assert(expected.err.includes("Skipping "+id+" / absent:"),id);
    }else{
      assert.notEqual(expected.code,0,id);
      assert.match(expected.err,missing[id]??/denied the authorization: access_denied - cancelled/,id);
    }
  }
  assert.deepEqual(await snapshot(),before,label);
  console.log(label,"matched 32 missing-credential renewals and verified Picsi cancellation");
}

async function hub(cmd:string[],label:string){
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env:process.env});
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  child.stderr!.resume();
  try{
    const {url}=JSON.parse((await once(lines,"line",{signal:AbortSignal.timeout(15000)}))[0]);
    const key=Bun.spawnSync([...cmd,"key","create",label,"--url",url,"--all","--can-manage-profiles",
      "--requests-per-minute","unlimited"],{env:process.env,stdin:"ignore",timeout:12000});
    assert.equal(key.exitCode,0,key.stderr.toString());
    const token=key.stdout.toString().trim();
    assert(token.startsWith("agio1."));
    await compare(label,token);
  }finally{child.kill();await exit}
}

try{
  const init=Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env:process.env,stdin:"ignore"});
  assert.equal(init.exitCode,0,init.stderr.toString());
  const {updateVault}=await import("../../src/vault/vault");
  await updateVault(v=>{
    v.config.profiles={};
    v.credentials={};
    for(const id of catalog.services){
      v.config.profiles[id]=[{name:"absent",readOnly:true,description:"Incomplete setup"}];
    }
  });
  const original=readFileSync(path);
  await compare("local");
  // No sign-in can start when every supported callback port is in use.
  const ports=[...Array.from({length:11},(_,i)=>3000+i),9999,1455];
  const busy=ports.map(port=>Bun.serve({hostname:"localhost",port,fetch:()=>new Response("busy")}));
  try{
    for(const id of ["gmail","github","jira","confluence","chatgpt"]){
      const expected=run(reference,id,"");
      assert.match(expected.err,/No available port|another program is using it/);
      assert.deepEqual(run(rust,id,""),expected,id);
    }
  }finally{for(const server of busy)server.stop(true)}
  assert(original.equals(readFileSync(path)));
  await hub(reference,"bun-hub");
  await hub(rust,"rust-hub");
}finally{rmSync(home,{recursive:true,force:true})}
