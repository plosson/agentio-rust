// Run from lifecycle.sh in the disposable development container.
import { strict as assert } from "node:assert";
import { existsSync,readFileSync,writeFileSync,unlinkSync } from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
assert(existsSync("/.dockerenv"));
const home=process.env.HOME!,trace=process.env.TRACE!;
assert(home.startsWith("/tmp/") && trace===home+"/events");
const {updateVault}=await import("../../src/vault/vault");
const cli="./target/release/agentio";
const events=()=>readFileSync(trace,"utf8");
const waitFor=async (test:()=>boolean)=>{
  for(let i=0;i<300;i++){if(test())return;await Bun.sleep(50)}
  throw Error("Timed out: "+events());
};
async function seed(names:string[]){
  await updateVault(v=>{
    v.config.profiles.rotating=names.map(name=>({name,readOnly:name==="interactive"}));
    v.credentials.rotating=Object.fromEntries(names.filter(n=>n!=="missing").map(name=>[name,{name,count:0,secret:"fixture"}]));
  });
  writeFileSync(trace,"");
}
async function run(hours:string,locked:boolean,task:(ctx:any)=>Promise<void>){
  let logs="";
  const child=spawn(cli,["daemon","start","--host","127.0.0.1","--port","0","--json"],{
    env:{...process.env,AGENTIO_KEEPALIVE_HOURS:hours,AGENTIO_PASSPHRASE:locked?"":process.env.AGENTIO_PASSPHRASE}
  });
  const lines=createInterface({input:child.stdout});
  child.stderr.on("data",s=>logs+=s);
  const timeout=setTimeout(()=>child.kill(),45000);
  try{
    const first=JSON.parse((await once(lines,"line"))[0]);
    assert.equal(first.locked,locked);
    const url=first.url;
    let cookie="";
    async function call(path:string,body?:object){
      const res=await fetch(url+path,{method:body?"POST":"GET",headers:{cookie,"content-type":"application/json"},body:body?JSON.stringify(body):undefined,signal:AbortSignal.timeout(6000)});
      assert(res.ok,path+" "+res.status);
      if(res.headers.has("set-cookie"))cookie=res.headers.get("set-cookie")!.split(";")[0];
      return res.status===204?null:res.json();
    }
    const unlock=()=>call("/ui/api/unlock",{passphrase:process.env.AGENTIO_PASSPHRASE});
    await task({url,call,unlock,logs:()=>logs});
  }catch(e){console.error(logs,events());throw e}
  finally{
    clearTimeout(timeout);
    if(child.exitCode===null && child.signalCode===null){
      const ended=once(child,"exit"),stopped=once(lines,"line");
      child.kill(hours==="0"?"SIGINT":"SIGTERM");
      assert.deepEqual(JSON.parse((await stopped)[0]),{v:1,event:"stopped"});
      assert.equal((await ended)[0],0);
      assert(!existsSync(process.env.AGENTIO_HOME+"/daemon.json"));
    }
    lines.close()
  }
}
await seed(["slow","idle","static","expired","missing","interactive"]);
await run("0",false,async({call,logs})=>{
  await call("/health");await waitFor(()=>logs().includes("keepalive is off"));
  assert.equal(events(),"");
});
await run("",true,async({url,call,unlock,logs})=>{
  assert((await call("/health")).locked);
  assert(!events());
  await unlock();
  await waitFor(()=>events().includes("slow refresh"));
  const manager=Bun.spawnSync([cli,"key","create","manager","--url",url,"--all","--can-manage-profiles"]);
  assert.equal(manager.exitCode,0,manager.stderr.toString());
  const token=manager.stdout.toString().trim();
  const env={...process.env,AGENTIO_TOKEN:token,AGENTIO_HOME:home+"/remote"};
  function remote(...args:string[]){
    const r=Bun.spawnSync([cli,...args],{env});
    assert.equal(r.exitCode,0,r.stderr.toString());
    return r.stdout.toString()
  }
  const credentials=fetch(url+"/v1/profiles/rotating/slow/credentials",{method:"POST",headers:{authorization:"Bearer "+token}});
  await Bun.sleep(100);
  assert.equal((await call("/health")).locked,false);
  writeFileSync(home+"/release-slow","ok");
  const reply=await (await credentials).json();
  assert.equal(reply.credentials.count,1);
  assert(!("secret" in reply.credentials));
  await waitFor(()=>logs().includes("outcome=pass"));
  assert(logs().includes("every 168h"));
  assert(logs().includes("refreshed=2 fresh=2 skipped=1 failed=1"));
  assert.equal(events().match(/slow refresh/g)?.length,1);
  const meta=(await call("/ui/api/services")).services.rotating;
  assert(meta.reauth && meta.addable && !meta.session);
  assert.equal((await call("/ui/api/profiles/rotating/idle/status")).info,"healthy 1");
  const rows=JSON.parse(remote("status","--json")).services.rotating;
  assert.equal(rows.find(r=>r.profile==="expired").error,"refresh token rejected, re-authenticate");
  assert.equal(rows.find(r=>r.profile==="missing").status,"no-creds");
  assert(!events().includes("interactive refresh"));
  for(const name of ["interactive","missing","expired"])remote("profile","reauth","rotating",name);
  const renewed=JSON.parse(remote("status","--json")).services.rotating;
  assert(renewed.find(r=>r.profile==="interactive").readOnly);
  assert.equal(renewed.find(r=>r.profile==="interactive").info,"healthy 10");
  assert.equal(renewed.find(r=>r.profile==="missing").info,"healthy 10");
  assert.equal(renewed.find(r=>r.profile==="slow").info,"healthy 1");
});
await seed(["blocked","idle"]);
await run("1",true,async({call,unlock})=>{
  await unlock();
  await waitFor(()=>events().includes("blocked refresh"));
  await call("/ui/api/lock",{});
  writeFileSync(home+"/release-blocked","ok");
  await waitFor(()=>events().includes("blocked completed"));
  assert((await call("/health")).locked);
  assert(!events().includes("idle refresh"));
});
const {loadVault}=await import("../../src/vault/vault");
assert.equal((await loadVault()).credentials.rotating.blocked.count,0);
unlinkSync(home+"/release-blocked");
await seed(["blocked"]);
await run("1",false,async({logs})=>{
  await waitFor(()=>events().includes("blocked refresh"));
  await updateVault(v=>{v.credentials.rotating.blocked.count=99});
  writeFileSync(home+"/release-blocked","ok");
  await waitFor(()=>logs().includes("outcome=pass"));
  assert(logs().includes("failed=1"));
  assert.equal((await loadVault()).credentials.rotating.blocked.count,99);
});
console.log("Keepalive schedule, refresh serialization, hub renewal, dashboard metadata and locking checks passed");
