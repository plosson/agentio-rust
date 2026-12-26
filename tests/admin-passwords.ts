import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,writeFileSync,renameSync,copyFileSync,rmSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/browser-login-");
const passphrase="disposable password fixture";
const cli="./target/release/agentio";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:passphrase,
  AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_TOKEN:"",NODE_ENV:"test",
  AGENTIO_TRUSTED_IP_HEADER:"X-Fixture-Client"};
const init=Bun.spawnSync([cli,"vault","init","--no-migrate"],{env,stdin:"ignore"});
assert.equal(init.exitCode,0,init.stderr.toString());
const hub=Bun.spawn([cli,"daemon","start","--json","--host","127.0.0.1","--port","0"],{
  env,stdout:"pipe",stderr:"pipe",timeout:45000});
try{
  const {url}=JSON.parse(new TextDecoder().decode((await hub.stdout.getReader().read()).value).split("\n")[0]);
  const send=(route:string,ip:string,body?:object,cookie="")=>fetch(url+route,{
    method:body?"POST":"GET",body:JSON.stringify(body),signal:AbortSignal.timeout(10000),
    headers:{host:"localhost:"+new URL(url).port,"content-type":"application/json","x-fixture-client":ip,cookie}});
  const unlock="/ui/api/unlock";
  async function login(){
    const response=await send(unlock,"owner",{passphrase});
    assert.equal(response.status,200);
    return response.headers.get("set-cookie")!.split(";")[0];
  }
  // The sixth attempt must see the address limit before all five verifications
  // finish. This also establishes that all five have entered the daemon loop.
  async function batch(ip:string,route=unlock,cookie=""){
    let finished=0;
    const pending=Array.from({length:6},()=>send(route,ip,{passphrase,name:"Fixture"},cookie)
      .then(res=>{finished++;return res}));
    const first=await Promise.race(pending);
    assert.equal(first.status,429,"Slow password verification blocked the request loop");
    assert.equal((await send("/health","health")).status,200);
    assert(finished<6);
    return pending;
  }
  const cookie=await login();
  const options=await batch("registration","/ui/api/passkeys/register/options",cookie);
  assert.equal((await send("/ui/api/logout","owner",{},cookie)).status,204);
  const registrations=await Promise.all(options);
  assert(registrations.some(r=>r.status===401));
  assert(registrations.every(r=>[200,401,429].includes(r.status)));
  const next=await login();
  const pending=await batch("browser");
  assert.equal((await send("/ui/api/lock","owner",{},next)).status,204);
  const locked=await Promise.all(pending);
  assert(locked.some(r=>r.status===503));
  assert(locked.every(r=>[200,429,503].includes(r.status)));
  assert.equal((await (await send("/health","health")).json()).locked,true);
  await login();
  const switching=await batch("other");
  const pointer=home+"/vault.path",copy=home+"/copy";
  copyFileSync(readFileSync(pointer,"utf8").trim(),copy);
  writeFileSync(pointer+".new",copy+"\n");
  renameSync(pointer+".new",pointer);
  const replies=await Promise.all(switching);
  assert(replies.some(r=>r.status===503));
  for(const res of replies)if(res.status!==200)assert(!res.headers.has("set-cookie"));
  assert.equal((await (await send("/health","health")).json()).locked,true);
  await login();
  console.log("Dashboard password checks allow concurrent health, logout, lock and vault switching");
}finally{
  hub.kill();
  await hub.exited;
  rmSync(home,{recursive:true,force:true});
}
