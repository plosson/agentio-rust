import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/google-setup-");
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:"Google test passphrase",
  AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"fixture",
  AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
function denied(cmd:string[],args:string[]){
  const child=Bun.spawnSync([...cmd,...args],{env,timeout:6000,
    stdin:Buffer.from("http://localhost/?error=access_denied\n")});
  const err=child.stderr.toString();
  const link=err.match(/https:\/\/accounts.google.com\/[^\s]+/)?.[0];
  assert(link,args.join(" ")+" did not enter OAuth");
  const url=new URL(link);
  const redirect=new URL(url.searchParams.get("redirect_uri")!);
  assert(["localhost","127.0.0.1"].includes(redirect.hostname));
  assert(redirect.port);
  assert(url.searchParams.has("client_id"));
  for(const key of ["client_id","state","redirect_uri"])url.searchParams.delete(key);
  assert(err.includes("access_denied"));
  return {status:child.exitCode,out:child.stdout.toString(),err:err.replace(link,"AUTH-URL"),
    path:url.origin+url.pathname,query:[...url.searchParams].sort()};
}
try{
  assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env}).exitCode,0);
  let count=0;
  for(const service of ["gmail","gcal","gtasks","gchat","gdrive","gdocs","gsheets","gslides","gscript"]){
    for(const flags of service==="gdrive"?[[],["--full"],["--readonly"],["--read-only"]]:[[]]){
      const args=[service,"profile","add","--profile","demo",...flags];
      const expected=denied(reference,args);
      assert.deepEqual(denied(rust,args),expected);
      count++;
    }
  }
  console.log(count+" Google setup prompts, scopes and denied redirect comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
