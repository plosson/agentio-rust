import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";
import {decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/native-setup-");
const config=home+"/config",pass="fixture setup passphrase";
const env={...process.env,HOME:home,AGENTIO_HOME:config,NODE_ENV:"test",
  AGENTIO_PASSPHRASE:pass,AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_TOKEN:""};
const binary="./target/release/agentio";
let release:(()=>void)|undefined;
const pager=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  assert.equal(await req.text(),"{");
  if(req.url===slow)await new Promise<void>(resolve=>{release=resolve});
  return Response.json({},{status:400});
}});
const slow=pager.url.origin+"/p/SlowPager0000001",fast=pager.url.origin+"/p/FastPager0000001";
async function saved(dir=config){
  return JSON.parse(await decryptVault(readFileSync(dir+"/vault.enc","utf8"),pass));
}
async function run(args:string[],input="",dir=config,timeout=6000){
  const child=Bun.spawn([binary,...args],{env:{...env,AGENTIO_HOME:dir},timeout,
    stdin:input?Buffer.from(input+"\n"):"ignore",stdout:"pipe",stderr:"pipe"});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert(![fast,slow,pass].some(v=>out.includes(v)||err.includes(v)));
  return {code,out,err};
}
async function ok(args:string[],input="",dir=config){
  const result=await run(args,input,dir);
  assert.equal(result.code,0,result.err);
  return result.out;
}
async function held(args:string[],task:()=>Promise<void>){
  release=undefined;
  const pending=run(args,slow,config,16000);
  try{
    for(let i=0;i<200&&!release;i++)await Bun.sleep(20);
    assert(release,"setup did not reach provider");
    await task();
  }finally{release?.()}
  return pending;
}
const init=["vault","init","--no-migrate"],add=["pagerio","profile","add"];
const explicit=[...add,"--profile","device"];
try{
  await ok(init);
  await ok(init,"",home+"/other");
  await ok(["secrets","profile","add"]);
  const implicit=await held(["profile","add","pagerio"],async()=>{
    await ok(["secrets","set","CONCURRENT","kept"]);
    assert.match(await ok([...add,"--url",fast]),/Profile "default"/);
  });
  assert.equal(implicit.code,0,implicit.err);
  assert.match(implicit.out,/Profile "default-2"/);
  const data=await saved();
  assert.equal(data.credentials.pagerio.default.url,fast);
  assert.equal(data.credentials.pagerio["default-2"].url,slow);
  assert.equal((await ok(["secrets","get","CONCURRENT"])).trim(),"kept");

  const collision=await held(explicit,async()=>{await ok(explicit,fast)});
  assert.notEqual(collision.code,0);
  assert.match(collision.err,/Profile changed during sign-in/);
  assert.equal((await saved()).credentials.pagerio.device.url,fast);

  const metadata=await held(explicit,async()=>{
    await ok(["pagerio","profile","update","--profile","device","--description","shared","--read-only"]);
  });
  assert.equal(metadata.code,0,metadata.err);
  const updated=await saved();
  assert.equal(updated.credentials.pagerio.device.url,slow);
  const profile=updated.config.profiles.pagerio.find(p=>p.name==="device");
  assert.equal(profile.readOnly,true);
  assert.equal(profile.description,"shared");

  const rotation=await held(explicit,async()=>{await ok(explicit,fast)});
  assert.notEqual(rotation.code,0);
  assert.match(rotation.err,/Profile changed during sign-in/);
  assert.equal((await saved()).credentials.pagerio.device.url,fast);
  const removal=await held(explicit,async()=>{await ok(["profile","remove","pagerio","device"])});
  assert.notEqual(removal.code,0);
  assert.match(removal.err,/Profile changed during sign-in/);
  assert.equal((await saved()).credentials.pagerio.device,undefined);

  const switched=await held(explicit,async()=>{await ok(["vault","set",home+"/other/vault.enc","--passphrase",pass])});
  assert.notEqual(switched.code,0);
  assert.match(switched.err,/Vault changed while waiting for input/);
  assert.equal((await saved(home+"/other")).credentials.pagerio,undefined);
  assert.equal((await saved()).credentials.pagerio.device,undefined);
  console.log("Native sign-in allowed concurrent writers, preserved metadata and rejected profile and vault conflicts");
}finally{release?.();pager.stop(true);rmSync(home,{recursive:true,force:true})}
