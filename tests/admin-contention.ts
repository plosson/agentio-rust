import {strict as assert} from "node:assert";
import {copyFileSync,existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/admin-contention-");
const passphrase="disposable dashboard fixture";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:passphrase,
  AGENTIO_TOKEN:"",AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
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
  async function busy(test:()=>Promise<void>){
    const writer=Bun.spawn(["flock",home+"/rust.lock","sh","-c","echo ready; read line"],{
      env,stdin:"pipe",stdout:"pipe",timeout:12000});
    try{
      assert(!(await writer.stdout.getReader().read()).done);
      await test();
    }finally{
      writer.stdin.end("release\n");
      await writer.exited;
    }
  }
  await login();
  let first:Promise<Response>,second:Promise<Response>;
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
  // A different session at the head of the queue must neither delay
  // cancellation nor lose its own edit when this browser signs out.
  const owner=cookie;
  await login();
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
      const deletion=send(path,"DELETE");
      await Bun.sleep(100);
      assert.equal((await send("/ui/api/"+action,"POST",{})).status,204);
      assert.equal((await deletion).status,401);
    });
    await login();
    assert.deepEqual((await (await send("/ui/api/profiles")).json()).profiles,rows);
  }
  // Even an identical copy opened with the same passphrase is a different vault.
  const file=readFileSync(home+"/vault.path","utf8").trim();
  const copy=home+"/other.enc";
  const before=readFileSync(file);
  await busy(async()=>{
    const rename=send(path,"PATCH",{name:"unwanted"});
    await Bun.sleep(100);
    copyFileSync(file,copy);
    writeFileSync(home+"/vault.path",copy+"\n");
    assert.equal((await rename).status,401);
  });
  await login();
  assert.deepEqual((await (await send("/ui/api/profiles")).json()).profiles,rows);
  assert(before.equals(readFileSync(file)) && before.equals(readFileSync(copy)));
  console.log("Dashboard writes preserved other sessions and cancelled on logout, lock and vault switch");
}finally{
  hub.kill();
  await hub.exited;
  rmSync(home,{force:true,recursive:true});
}
