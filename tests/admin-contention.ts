import {holdWriter} from "./hold-writer";
import {strict as assert} from "node:assert";
import {copyFileSync,existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/admin-contention-");
const passphrase="disposable dashboard fixture";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:passphrase,
  AGENTIO_TOKEN:"",AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
// Observe the reference implementation before its first await completes.
// Force a validation failure after the claim so no real key is issued.
async function referenceDecision(){
  const auth=await import("../../src/daemon/device-auth");
  const {userCode,deviceCode}=auth.startDeviceAuth("fixture",Date.now(),{scopes:["profiles:read"]});
  const approval=auth.approveDeviceAuth(userCode,{name:"fixture",allowedProfiles:"*"},"bad");
  const rejected=assert.rejects(approval,{code:"INVALID_PARAMS"});
  const list=auth.listDeviceAuth();
  const description=assert.rejects(auth.describeDeviceAuth(userCode),{code:"NOT_FOUND"});
  const duplicate=assert.rejects(auth.approveDeviceAuth(userCode,{name:"other",allowedProfiles:"*"},"bad"),{code:"NOT_FOUND"});
  assert.throws(()=>auth.denyDeviceAuth(userCode),{code:"NOT_FOUND"});
  const response=auth.pollDeviceAuth(deviceCode);
  await Promise.all([description,duplicate,rejected]);
  assert.equal((await auth.describeDeviceAuth(userCode)).userCode,userCode);
  return {requests:await list,response};
}
Object.assign(process.env,env);
const reference=await referenceDecision();
const cli="./target/release/agentio";
for(const args of [["vault","init","--no-migrate"],["secrets","profile","add","--profile","demo"]]){
  const p=Bun.spawnSync([cli,...args],{env,stdin:"ignore",timeout:10000});
  assert.equal(p.exitCode,0,p.stderr.toString());
}
const hub=Bun.spawn([cli,"daemon","start","--json","--host","127.0.0.1","--port","0"],{
  env,stdout:"pipe",stderr:"pipe",timeout:45000});
try{
  const {url}=JSON.parse(new TextDecoder().decode((await hub.stdout.getReader().read()).value).split("\n")[0]);
  let cookie="";
  async function send(path:string,method="GET",body?:unknown){
    return fetch(url+path,{method,headers:{"content-type":"application/json",cookie},
      body:JSON.stringify(body),signal:AbortSignal.timeout(8000)});
  }
  async function login(){
    const res=await send("/ui/api/unlock","POST",{passphrase});
    assert.equal(res.status,200);
    cookie=res.headers.get("set-cookie")!.split(";")[0];
  }
  const path="/ui/api/profiles/secrets/demo";
  const busy=(test:()=>Promise<void>)=>holdWriter(home,test);
  await login();
  let first:Promise<Response>,second:Promise<Response>;
  const keys="/ui/api/keys",authorize="/ui/api/authorize";
  const listKeys=async()=> (await (await send(keys)).json()).keys;
  // Invalid key requests never depend on the vault writer. A failed
  // rotation must not need a key lookup when the URL itself is invalid.
  await busy(async()=>{
    const valid={name:"remote",url,allowedProfiles:"*"};
    for(const patch of [{name:" "},{readOnly:"true"},{canManageProfiles:42},
      {requestsPerMinute:-1},{url:"bad"},{allowedProfiles:[]},{allowedProfiles:["secrets/missing"]}]){
      const response=await send(keys,"POST",{...valid,...patch});
      assert.equal(response.status,400);
      assert.equal((await response.json()).code,"INVALID_PARAMS");
    }
    assert.equal((await send(keys+"/absent/rotate","POST",{url:"bad"})).status,400);
    assert.deepEqual(await listKeys(),[]);
  });
  const manager=await (await send(keys,"POST",{name:"remote",url,allowedProfiles:"*",
    canManageProfiles:true,requestsPerMinute:14})).json();
  const management=keys+"/"+manager.key.id;
  const remote=(path:string,method="GET",body?:unknown,token=manager.token)=>fetch(url+"/v1/"+path,{
    method,headers:{authorization:"Bearer "+token,"content-type":"application/json"},
    body:JSON.stringify(body),signal:AbortSignal.timeout(8000)});
  async function responsive(){
    await Bun.sleep(100);
    assert.equal((await fetch(url+"/health",{signal:AbortSignal.timeout(1500)})).status,200);
  }
  // The first read must persist lastUsedAt without blocking the server.
  await busy(async()=>{
    first=remote("profiles");
    await responsive();
    assert(!(await listKeys())[0].lastUsedAt);
  });
  assert.equal((await first!).status,200);
  assert((await listKeys())[0].lastUsedAt);
  await busy(async()=>{
    // A recently used key needs no last-used write. Invalid requests must
    // finish while this lock is still held, and consume one request each.
    for(const [route,method,body] of [
      ["secrets/temp","PUT",{credentials:{}}],
      ["secrets/demo","PATCH",{name:4}],
      ["whatsapp/temp","PUT",{credentials:{paired:true}}],
    ] as const){
      const reply=await remote("profiles/"+route,method,body);
      assert.equal(reply.status,400);
      assert.equal((await reply.json()).code,"INVALID_PARAMS");
    }
    for(const body of [{kind:"other"},{kind:"mcp",ifHash:42},{kind:"mcp"},
      {kind:"mcp",definition:{v:1,url:"file:///tmp",catalog:{tools:[]}}}]){
      const reply=await remote("services/sample","PUT",body);
      assert.equal(reply.status,400);
      assert.equal((await reply.json()).code,"INVALID_PARAMS");
    }
    assert.equal((await remote("services/sample/extra","DELETE")).status,404);
    first=remote("profiles/secrets/temp","PUT",{credentials:{values:{}}});
    await responsive();
    assert.equal((await remote("profiles")).status,200);
  });
  assert.equal((await first!).status,201);
  await busy(async()=>{
    first=remote("services/sample","DELETE");
    await responsive();
  });
  assert.equal((await first!).status,404);
  let queuedDefinition:Promise<Response>;
  await busy(async()=>{
    first=send(management,"PATCH",{canManageProfiles:false});
    await Bun.sleep(100);
    second=remote("profiles/secrets/temp","DELETE");
    queuedDefinition=remote("services/sample","PUT",{kind:"mcp",definition:{
      v:1,displayName:"Sample",url:"https://example.test/mcp",
      catalog:{fromProfile:"one",fetchedAt:"2026-01-01",hash:"fixture",tools:[]}
    }});
    await responsive();
  });
  assert.equal((await first!).status,200);
  assert.equal((await second!).status,403);
  assert.equal((await queuedDefinition!).status,403);
  // Exactly fourteen API calls, including both denied writes.
  assert.equal((await remote("profiles")).status,429);
  assert.equal((await send("/ui/api/profiles/secrets/temp","DELETE")).status,204);
  assert.equal((await send(management,"DELETE")).status,204);
  async function start(extra:object={}){
    const res=await send("/v1/device","POST",{name:"fixture",scopes:["profiles:read"],...extra});
    assert.equal(res.status,201);
    return res.json();
  }
  const poll=(deviceCode:string)=>send("/v1/device/token","POST",{deviceCode});
  const device=await start();
  const decision=authorize+"/"+device.userCode;
  await busy(async()=>{
    assert.equal((await send(decision,"POST",{approve:true,url:"bad"})).status,400);
    assert.equal((await send(decision)).status,200);
    assert.equal((await (await poll(device.deviceCode)).json()).status,"pending");
    first=send(decision,"POST",{approve:true,url,readOnly:false,name:"override"});
    await Bun.sleep(100);
    const health=await fetch(url+"/health",{signal:AbortSignal.timeout(1500)});
    assert.equal(health.status,200);
    assert.deepEqual((await (await send(authorize)).json()).requests,reference.requests);
    assert.equal((await send(decision)).status,404);
    for(const approve of [false,true])assert.equal((await send(decision,"POST",{approve,url})).status,404);
    assert.deepEqual(await (await poll(device.deviceCode)).json(),reference.response);
    assert.deepEqual(await listKeys(),[]);
  });
  const granted=await first!;
  assert.equal(granted.status,201);
  const approved=await granted.json();
  assert.equal(approved.key.name,"fixture");
  assert.equal(approved.key.readOnly,true);
  assert(!("token" in approved));
  const result=await (await poll(device.deviceCode)).json();
  assert.equal(result.status,"approved");
  assert.equal((await poll(device.deviceCode)).status,404);
  const key=keys+"/"+result.key.id;
  const replacement=await start({replaces:result.token,nameIsDefault:true});
  // A queued rotation invalidates the replacement proof before approval.
  await busy(async()=>{
    first=send(key+"/rotate","POST",{url});
    await Bun.sleep(100);
    second=send(authorize+"/"+replacement.userCode,"POST",{approve:true,url});
    await Bun.sleep(100);
    assert.equal((await listKeys()).length,1);
  });
  assert.equal((await first!).status,200);
  assert.equal((await (await second!).json()).replaced,null);
  assert.equal((await listKeys()).length,2);
  const issued=await (await poll(replacement.deviceCode)).json();
  assert.equal(issued.status,"approved");
  const unusedKeyRead=()=>remote("profiles","GET",undefined,issued.token);
  await busy(async()=>{
    first=send(path,"PATCH",{description:"queued"});
    await Bun.sleep(100);
    second=send(path,"PATCH",{readOnly:true});
    const health=await fetch(url+"/health",{signal:AbortSignal.timeout(1500)});
    assert.equal(health.status,200);
    assert.equal((await send(path+"/unknown")).status,404);
    assert.equal((await send(path,"PATCH",{description:12})).status,400);
    const rows=(await (await send("/ui/api/profiles")).json()).profiles;
    assert.equal(rows[0].description,undefined);
    assert.equal(rows[0].readOnly,false);
  });
  assert.equal((await first!).status,200);
  assert.equal((await second!).status,200);
  const rows=(await (await send("/ui/api/profiles")).json()).profiles;
  assert.equal(rows[0].description,"queued");
  assert.equal(rows[0].readOnly,true);
  // Resolve the target against the latest committed profile list. A second
  // request using the old name cannot edit or recreate the renamed entry.
  await busy(async()=>{
    first=send(path,"PATCH",{name:"moved"});
    await Bun.sleep(100);
    second=send(path,"PATCH",{description:"stale"});
    await Bun.sleep(100);
  });
  assert.equal((await first!).status,200);
  assert.equal((await second!).status,404);
  assert.equal((await send("/ui/api/profiles/secrets/moved","PATCH",{name:"demo"})).status,200);
  assert.deepEqual((await (await send("/ui/api/profiles")).json()).profiles,rows);
  let staleCreation:Promise<Response>;
  // Key scope validation sees the earlier rename even when both were
  // requested while the same writer held the vault.
  await busy(async()=>{
    first=send(path,"PATCH",{name:"moved"});
    await Bun.sleep(100);
    staleCreation=send(keys,"POST",{name:"stale",url,allowedProfiles:["secrets/demo"]});
    second=send(key,"PATCH",{allowedProfiles:["secrets/moved"]});
    await Bun.sleep(100);
  });
  assert.equal((await first!).status,200);
  assert.equal((await second!).status,200);
  assert.equal((await send("/ui/api/profiles/secrets/moved","PATCH",{name:"demo"})).status,200);
  assert.equal((await staleCreation!).status,400);
  assert(!(await listKeys()).some(k=>k.name==="stale"));
  assert.deepEqual((await listKeys()).find(k=>k.id===result.key.id).allowedProfiles,["secrets/demo"]);
  // A different session at the head of the queue must neither delay
  // cancellation nor lose its own edit when this browser signs out.
  const owner=cookie;
  // Verifying a passphrase only requires a consistent snapshot.
  await busy(login);
  let surviving:Promise<Response>;
  await busy(async()=>{
    const other=cookie;
    cookie=owner;
    surviving=send(path,"PATCH",{description:"other browser"});
    await Bun.sleep(100);
    cookie=other;
    const deletion=send(path,"DELETE");
    await Bun.sleep(100);
    assert.equal((await send("/ui/api/logout","POST",{})).status,204);
    assert.equal((await deletion).status,401);
  });
  assert.equal((await surviving!).status,200);
  cookie=owner;
  rows[0].description="other browser";
  assert.deepEqual((await (await send("/ui/api/profiles")).json()).profiles,rows);
  for(const action of ["logout","lock"]){
    await busy(async()=>{
      const read=action==="lock"?unusedKeyRead():null;
      const deletion=send(path,"DELETE");
      const login=await start();
      const access=[
        send(keys,"POST",{name:"cancelled",url,allowedProfiles:"*"}),
        send(key,"PATCH",{name:"cancelled"}),
        send(key,"DELETE"),
        send(authorize+"/"+login.userCode,"POST",{approve:true,url}),
      ];
      await Bun.sleep(100);
      assert.equal((await send("/ui/api/"+action,"POST",{})).status,204);
      assert.equal((await deletion).status,401);
      if(read)assert.equal((await read).status,503);
      for(const res of await Promise.all(access))assert.equal(res.status,401);
      assert.equal((await (await poll(login.deviceCode)).json()).status,"pending");
    });
    await login();
    assert.deepEqual((await listKeys()).map(k=>k.name),["fixture","fixture"]);
    const pending=(await (await send(authorize)).json()).requests;
    assert.equal(pending.length,1);
    assert.equal((await send(authorize+"/"+pending[0].userCode,"POST",{approve:false})).status,204);
    assert.deepEqual((await (await send("/ui/api/profiles")).json()).profiles,rows);
  }
  // Even an identical copy opened with the same passphrase is a different vault.
  const file=readFileSync(home+"/vault.path","utf8").trim();
  const copy=home+"/other.enc";
  const before=readFileSync(file);
  await busy(async()=>{
    const read=unusedKeyRead();
    const rename=send(path,"PATCH",{name:"unwanted"});
    const revoke=send(key,"DELETE");
    const device=await start();
    const approval=send(authorize+"/"+device.userCode,"POST",{approve:true,url});
    await Bun.sleep(100);
    copyFileSync(file,copy);
    writeFileSync(home+"/vault.path",copy+"\n");
    assert.equal((await read).status,503);
    assert.equal((await rename).status,401);
    assert.equal((await revoke).status,401);
    assert.equal((await approval).status,401);
    assert.equal((await poll(device.deviceCode)).status,404);
  });
  await login();
  assert.deepEqual((await (await send("/ui/api/profiles")).json()).profiles,rows);
  assert(before.equals(readFileSync(file)) && before.equals(readFileSync(copy)));
  console.log("Dashboard and remote writes respected grants, rate limits, logout, lock and vault switch");
}finally{
  hub.kill();
  await hub.exited;
  rmSync(home,{force:true,recursive:true});
}
