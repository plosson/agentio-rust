// Imported profiles can refer to one linked phone with different scopes.
import assert from "node:assert/strict";
import {copyFileSync,existsSync,mkdirSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/shared-device-"),cli=home+"/agentio";
const phrase="temporary shared phone fixture";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
  AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
copyFileSync("./target/release/agentio",cli);
function run(...args:string[]){
  const child=Bun.spawnSync([cli,...args],{env,timeout:6000});
  assert.equal(child.exitCode,0,child.stderr.toString());
  return child.stdout.toString().trim();
}
run("vault","init","--no-migrate");
const credentials={sessionId:"a".repeat(64),sessionKey:"b".repeat(64)};
const dir=home+"/sessions/whatsapp/"+credentials.sessionId;
mkdirSync(dir,{recursive:true});
writeFileSync(dir+"/device.db","synthetic");
const payload={version:1,config:{profiles:{whatsapp:["main",{name:"reader",readOnly:true},"other","wrong"]}},
  credentials:{whatsapp:{main:credentials,reader:credentials,other:credentials,
    wrong:{...credentials,sessionKey:"c".repeat(64)}}}};
writeFileSync(home+"/vault.enc",await encryptVault(JSON.stringify(payload),phrase));
writeFileSync(cli+"-session",`#!/usr/local/bin/bun
import {appendFileSync,existsSync,writeFileSync} from "node:fs";
import {createInterface} from "node:readline";
const home=import.meta.dir;
const pairing=!existsSync("device.db");
if(!pairing)appendFileSync(home+"/starts",process.pid+"\\n");
for await(const line of createInterface({input:process.stdin})){
  const {op,params,readOnly}=JSON.parse(line);
  if(!op)continue;
  if(op==="logout"&&!pairing)appendFileSync(home+"/logout","logout\\n");
  if(op==="send")writeFileSync(home+"/sent","sent");
  if(op==="read"&&params.chat==="pause"){
    writeFileSync(home+"/paused","paused");
    while(!existsSync(home+"/release"))await Bun.sleep(10);
  }
  const result=op==="status"?(pairing?{state:"pairing",qr:"fixture"}:
    {state:"connected",account:"+12345678"}):{pid:process.pid,readOnly};
  console.log(JSON.stringify({result}));
}
`,{mode:0o700});
const daemon=Bun.spawn([cli,"daemon","start","--json","--host","127.0.0.1","--port","0"],
  {env,stdout:"pipe",stderr:"pipe",timeout:30000});
try{
  const first=await daemon.stdout.getReader().read();
  assert.equal(JSON.parse(new TextDecoder().decode(first.value)).event,"listening");
  const {url,token}=await Bun.file(home+"/daemon.json").json();
  const key=run("key","create","limited","--profiles","whatsapp/reader","--url",url);
  const api=(path:string,auth=token,body?:object)=>fetch(url+"/v1/sessions/whatsapp/"+path,{
    method:body?"POST":"GET",headers:{authorization:"Bearer "+auth},body:body?JSON.stringify(body):undefined,
    signal:AbortSignal.timeout(5000)});
  const read=async(name:string,auth=token)=> (await api(name+"/read",auth,{chat:"demo"})).json();
  const main=await read("main");
  assert(Number.isInteger(main.pid));
  assert.deepEqual(await read("reader",key),{pid:main.pid,readOnly:true});
  assert.deepEqual(await read("other"),{pid:main.pid,readOnly:false});
  assert.equal((await api("main",key)).status,403);
  assert.equal((await api("reader/send",key,{to:"demo",text:"blocked"})).status,403);
  assert.equal((await (await api("wrong")).json()).detail,"the store does not match its key");
  assert.equal((await api("wrong/read",token,{chat:"demo"})).status,409);
  assert.equal(readFileSync(home+"/starts","utf8"),main.pid+"\n");
  const login=await fetch(url+"/ui/api/unlock",{method:"POST",headers:{"content-type":"application/json"},
    body:JSON.stringify({passphrase:phrase})});
  const cookie=login.headers.get("set-cookie")!.split(";")[0];
  const health=await fetch(url+"/ui/api/profiles/whatsapp/reader/status",{headers:{cookie}});
  assert.equal((await health.json()).info,"+12345678");
  // A queued operation must follow its own profile through a scope change.
  const held=api("main/read",token,{chat:"pause"});
  for(let i=0;i<100&&!existsSync(home+"/paused");i++)await Bun.sleep(20);
  assert(existsSync(home+"/paused"));
  const queued=api("other/send",token,{to:"demo",text:"blocked"});
  await Bun.sleep(100);
  run("whatsapp","profile","update","--profile","other","--read-only");
  writeFileSync(home+"/release","go");
  assert.equal((await held).status,200);
  assert.equal((await queued).status,403);
  assert(!existsSync(home+"/sent"));
  run("whatsapp","profile","remove","--profile","wrong");
  run("profile","rename","whatsapp","main","renamed");
  assert.deepEqual(await read("renamed"),main);
  // Pairing hides the selected profile until rollback. Other names must
  // retain the original socket while a provisional worker runs separately.
  assert.equal((await api("reader/pair",token,{})).status,202);
  assert.equal((await (await api("reader",key)).json()).state,"closed");
  assert.deepEqual(await read("renamed"),main);
  const cancel=await fetch(url+"/v1/sessions/whatsapp/reader/pair",{
    method:"DELETE",headers:{authorization:"Bearer "+token}});
  assert.equal(cancel.status,204);
  assert.deepEqual(await read("reader",key),{pid:main.pid,readOnly:true});
  for(const name of ["renamed","other"]){
    run("whatsapp","profile","remove","--profile",name);
    assert.deepEqual(await read("reader",key),{pid:main.pid,readOnly:true});
    assert(existsSync(dir)&&!existsSync(home+"/logout"));
  }
  run("whatsapp","profile","remove","--profile","reader");
  assert.equal(readFileSync(home+"/logout","utf8"),"logout\n");
  assert(!existsSync(dir));
  assert.equal(readFileSync(home+"/starts","utf8"),main.pid+"\n");
  console.log("One WhatsApp worker preserved scoped access, queue restrictions and final logout across shared profiles");
}finally{
  daemon.kill();
  await daemon.exited;
  rmSync(home,{recursive:true,force:true});
}
