// Run from lifecycle.sh in the disposable development container.
import { strict as assert } from "node:assert";
import { existsSync,readFileSync,writeFileSync,unlinkSync,renameSync,readdirSync,readlinkSync } from "node:fs";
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
async function run(hours:string,locked:boolean,task:(ctx:any)=>Promise<void>,cmd=[cli]){
  let logs="";
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--host","127.0.0.1","--port","0","--json"],{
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
    await task({url,call,unlock,logs:()=>logs,pid:child.pid});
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

// Keep plugin insertion order deliberately different from profile-list order.
const plugins=process.env.AGENTIO_PLUGIN_PATHS!;
const extra=plugins+"/alpha.ts";
writeFileSync(extra,readFileSync(plugins+"/rotating.ts","utf8").replaceAll("rotating","alpha"));
const traces:string[]=[];
for(const cmd of [["bun","../src/index.ts"],[cli]]){
  await seed(["stale","idle"]);
  await updateVault(v=>{
    v.credentials.rotating.stale.track=true;
    v.credentials.rotating.idle.track=true;
    v.config.profiles.alpha=[{name:"idle"}];
    v.credentials.alpha={idle:{name:"idle",count:0,secret:"fixture",track:true}};
  });
  await run("1",false,async({logs})=>{
    await waitFor(()=>logs().includes("outcome=pass"));
    traces.push(events());
  },cmd);
}
assert.equal(traces[0],"idle refresh 0\nidle step-1 0\nstale refresh 0\nstale step-1 0\nidle refresh 0\nidle step-2 0\n");
assert.equal(traces[1],traces[0]);
await updateVault(v=>{delete v.config.profiles.alpha;delete v.credentials.alpha});
unlinkSync(extra);
console.log("Scheduled refresh order and per-module state matched Bun");

// The pass uses the initial list of authorized profiles. A grant added after
// the list was read waits for the next pass. A removed grant fails only its row.
for(const cmd of [["bun","../src/index.ts"],[cli]]){
  unlinkSync(home+"/release-blocked");
  await seed(["blocked","missing","idle","stale"]);
  await run("1",false,async({logs})=>{
    await waitFor(()=>events().includes("blocked refresh"));
    await updateVault(v=>{
      delete v.credentials.rotating.idle;
      v.credentials.rotating.missing={name:"idle",count:0,secret:"fixture"};
    });
    writeFileSync(home+"/release-blocked","ok");
    await waitFor(()=>logs().includes("outcome=pass"));
    assert.match(logs(),/profile=rotating\/idle outcome=failed reason=AUTH_FAILED/);
    assert.match(logs(),/outcome=pass refreshed=2 fresh=0 skipped=1 failed=1/);
    assert.equal(events(),"blocked refresh 0\nblocked completed 0\nstale refresh 0\n");
    const saved=(await loadVault()).credentials.rotating;
    assert.equal(saved.missing.count,0);
    assert.equal(saved.stale.count,1);
    assert(!saved.idle);
  },cmd);
}
console.log("Scheduled refresh eligibility and removal during the pass matched Bun");

// Authenticate the dashboard immediately. A report can start checking earlier
// profiles while a later row waits for the scheduler's exchange.
for(const cmd of [["bun","../src/index.ts"],[cli]]){
  unlinkSync(home+"/release-blocked");
  await seed(["static","blocked","missing","idle"]);
  await run("1",true,async({url,unlock,call,logs})=>{
    await unlock();
    await waitFor(()=>events().includes("blocked refresh"));
    for(const path of ["/ui/api/status","/ui/api/profiles/rotating/blocked/status"]){
      const res=await fetch(url+path,{signal:AbortSignal.timeout(2000)});
      assert.equal(res.status,401);
    }
    const report=call("/ui/api/status");
    await waitFor(()=>events().includes("static validate"));
    assert(!events().includes("blocked validate"));
    await updateVault(v=>{
      delete v.credentials.rotating.idle;
      v.credentials.rotating.missing={name:"idle",count:1,secret:"fixture"};
    });
    writeFileSync(home+"/release-blocked","ok");
    const result=await report;
    assert.equal(result.services.rotating.length,4);
    assert.equal(result.services.rotating[2].status,"ok");
    assert.equal(result.services.rotating[3].status,"no-creds");
    assert(events().includes("blocked validate 1"));
    await waitFor(()=>logs().includes("outcome=pass"));
  },cmd);
}
console.log("Dashboard authorization and row-level waits during keepalive matched Bun");

// A failed lock acquisition must leave a per-profile reason as well as a
// failure count. Only the Rust worker uses filesystem refresh locks.
await seed(["idle","missing"]);
const locks=process.env.AGENTIO_HOME+"/refresh-locks";
renameSync(locks,locks+".saved");
try{
  writeFileSync(locks,"unavailable");
  await run("1",false,async({logs})=>{
    await waitFor(()=>logs().includes("outcome=pass"));
    assert.match(logs(),/profile=rotating\/idle outcome=failed reason=CONFIG_ERROR/);
    assert.match(logs(),/outcome=pass refreshed=0 fresh=0 skipped=1 failed=1/);
    assert.equal(events(),"");
  });
} finally {
  unlinkSync(locks);
  renameSync(locks+".saved",locks);
}

for(const cmd of [["bun","../src/index.ts"],[cli]]){
  await seed(["missing","static","unset","zero","empty"]);
  await updateVault(v=>{
    Object.assign(v.credentials.rotating,{unset:false,zero:0,empty:""});
  });
  await run("1",true,async({call,unlock,logs})=>{
    await unlock();
    await waitFor(()=>logs().includes("outcome=pass"));
    assert.match(logs(),/outcome=pass refreshed=0 fresh=1 skipped=4 failed=0/);
    const rows=(await call("/ui/api/status?test=false")).services.rotating;
    assert.deepEqual(rows.map(row=>row.status),["no-creds","skipped","no-creds","no-creds","no-creds"]);
  },cmd);
}
console.log("Keepalive failure logging and missing credential checks passed");

// A pointer switch leaves the old vault file and its timestamp unchanged.
// Use the same passphrase so decryption alone cannot distinguish the two.
unlinkSync(home+"/release-blocked");
await seed(["blocked","idle"]);
const owner=process.env.AGENTIO_HOME!,other=home+"/second";
const command=(dir:string,...args:string[])=>{
  const result=Bun.spawnSync([cli,...args],{env:{...process.env,AGENTIO_HOME:dir},timeout:6000});
  assert.equal(result.exitCode,0,result.stderr.toString());
  return result.stdout.toString().trim();
};
const pointer=(dir:string)=>readFileSync(dir+"/vault.path","utf8").trim();
const original=pointer(owner);
command(other,"vault","init","--no-migrate");
command(other,"secrets","profile","add","--profile","new");
const second=pointer(other);
await run("1",true,async({url,call,unlock,logs,pid})=>{
  const handles="/proc/"+pid+"/fd";
  const hasWriter=(dir:string)=>readdirSync(handles).some(fd=>{
    try{return readlinkSync(handles+"/"+fd)===dir+"/usage.db"}catch{return false}
  });
  await unlock();
  await waitFor(()=>events().includes("blocked refresh"));
  const old=command(owner,"key","create","prior","--url",url,"--all");
  const next=command(other,"key","create","current","--url",url,"--all");
  const missing=await fetch(url+"/v1/profiles/secrets/missing/credentials",{
    method:"POST",headers:{authorization:"Bearer "+old}});
  assert.equal(missing.status,404);
  assert(hasWriter(owner));
  const active=await call("/v1/device",{name:"pending"});
  const before=readFileSync(original);
  const oldSession=await call("/ui/api/session");
  assert(oldSession.authenticated);
  command(owner,"vault","set",second);
  const after=await call("/ui/api/session");
  assert(after.locked && !after.authenticated,"old session survived a vault switch");
  assert(!hasWriter(owner),"usage writer survived vault switch");
  await unlock();
  assert.deepEqual((await call("/ui/api/authorize")).requests,[]);
  const poll=await fetch(url+"/v1/device/token",{method:"POST",body:JSON.stringify({deviceCode:active.deviceCode})});
  assert.equal(poll.status,404);
  const profiles=async(token:string)=>fetch(url+"/v1/profiles",{headers:{authorization:"Bearer "+token}});
  assert.equal((await profiles(old)).status,401);
  assert.equal((await profiles(next)).status,200);
  assert.deepEqual((await call("/ui/api/profiles")).profiles.map(p=>p.name),["new"]);
  writeFileSync(home+"/release-blocked","ok");
  await waitFor(()=>events().includes("blocked completed"));
  await waitFor(()=>logs().includes("outcome=pass refreshed=0 fresh=1"));
  assert(!events().includes("idle refresh"));
  assert(readFileSync(original).equals(before));
  const result=await fetch(url+"/v1/profiles/secrets/new/credentials",{
    method:"POST",headers:{authorization:"Bearer "+next}});
  assert.equal(result.status,200);
  assert(existsSync(other+"/usage.db"));
  assert(hasWriter(other));
  command(other,"secrets","profile","add","--profile","later");
  assert.deepEqual((await call("/ui/api/profiles")).profiles.map(p=>p.name),["new","later"]);
  command(owner,"vault","set",original);
  assert((await call("/health")).locked);
  assert.equal((await profiles(next)).status,503);
  assert(!hasWriter(other));
});
console.log("Live vault switches isolated browser sessions, device approvals, refreshes, API keys and usage");
