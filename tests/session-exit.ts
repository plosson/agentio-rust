// A worker can exit after writing its last reply but before the daemon polls.
import assert from "node:assert/strict";
import {copyFileSync,existsSync,mkdirSync,mkdtempSync,readdirSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {holdWriter} from "./hold-writer";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/session-exit-"),cli=home+"/agentio",phrase="temporary exit fixture";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const cases=["ack","error","partial","empty","restricted"];
const profiles=[...cases,"kept"];
const whatsapp=Object.fromEntries(profiles.map((name,i)=>{
  const sessionId=String(i+1).repeat(64);
  const dir=home+"/sessions/whatsapp/"+sessionId;
  mkdirSync(dir,{recursive:true});
  writeFileSync(dir+"/device.db","synthetic");
  return [name,{sessionId,sessionKey:"b".repeat(64)}];
}));
copyFileSync("./target/release/agentio",cli);
writeFileSync(home+"/vault.path",home+"/vault.enc\n");
writeFileSync(home+"/vault.enc",await encryptVault(JSON.stringify({
  version:1,config:{profiles:{whatsapp:profiles}},credentials:{whatsapp}
}),phrase));
writeFileSync(cli+"-session",`#!/usr/local/bin/bun
import {appendFileSync,existsSync,writeSync} from "node:fs";
import {createInterface} from "node:readline";
let pairing=false,lost=false;
for await(const line of createInterface({input:process.stdin})){
  const {op,params,pairing:link}=JSON.parse(line);
  if(!op){pairing=link;continue}
  if(pairing&&op==="status"){
    const file=import.meta.dir+"/pair-"+process.cwd().split("/").pop();
    if(lost){
      console.log(JSON.stringify({result:{state:"needs_pairing",detail:"the phone logged this device out"}}));
      continue;
    }
    writeSync(1,JSON.stringify({result:{state:"connected",account:"+12345678"}})+"\\n");
    appendFileSync(file,process.pid+"\\n");
    while(!existsSync(file+".release"))await Bun.sleep(5);
    if(existsSync(file+".unlink")){
      lost=true;
      appendFileSync(file+".unlinked","ready");
      continue;
    }
    process.exit(1);
  }
  if(lost&&op==="logout"){console.log(JSON.stringify({result:null}));break}
  if(op==="status"){console.log(JSON.stringify({result:{state:"connected"}}));continue}
  if(op!=="send")process.exit(2);
  const name=params.text, file=import.meta.dir+"/"+name;
  appendFileSync(file,process.pid+"\\n");
  while(!existsSync(file+".release"))await Bun.sleep(5);
  const result={id:"sent",to:"demo",timestamp:22};
  const reply=name==="error"?{code:"NOT_FOUND",error:"No matching contact"}:{result};
  if(name!=="empty")writeSync(1,JSON.stringify(reply)+(name==="partial"?"":"\\n"));
  process.exit(1);
}
`,{mode:0o700});
async function until(check:()=>boolean){
  for(let i=0;i<200;i++){if(check())return;await Bun.sleep(10)}
  assert.fail("Timed out waiting for the synthetic worker");
}
const daemon=Bun.spawn([cli,"daemon","start","--json","--host","127.0.0.1","--port","0"],
  {env,stdout:"pipe",stderr:"pipe",timeout:30000});
try{
  const first=await daemon.stdout.getReader().read();
  assert.equal(JSON.parse(new TextDecoder().decode(first.value)).event,"listening");
  const {url,token}=await Bun.file(home+"/daemon.json").json();
  const headers={authorization:"Bearer "+token};
  // The worker can exit or stay alive and lose its link while the writer is busy.
  // Never publish that link or discard the old archive on replacement.
  const root=home+"/sessions/whatsapp";
  const original=readdirSync(root).sort();
  for(const unlink of [false,true])for(const name of ["new","kept"]){
    const urlPair=url+"/v1/sessions/whatsapp/"+name+"/pair";
    const poll=async()=>{
      const response=await fetch(urlPair,{headers,signal:AbortSignal.timeout(1500)});
      assert.equal(response.status,200);
      return response.json();
    };
    const failed={state:"error",message:unlink?"the phone logged this device out":"WhatsApp worker unavailable"};
    await holdWriter(home,async()=>{
      const start=await fetch(urlPair,{method:"POST",headers,body:'{"readOnly":true}'});
      assert.equal(start.status,202);
      const folder=readdirSync(root).find(id=>!original.includes(id));
      assert(folder);
      const file=home+"/pair-"+folder;
      await until(()=>existsSync(file)&&readFileSync(file,"utf8").includes("\n"));
      await Bun.sleep(200);
      assert.deepEqual(await poll(),{state:"waiting"});
      if(unlink)writeFileSync(file+".unlink","yes");
      writeFileSync(file+".release","ok");
      if(unlink){
        await until(()=>existsSync(file+".unlinked"));
        return;
      }
      // Cleanup must finish even while the vault writer remains blocked.
      await until(()=>!existsSync(root+"/"+folder));
      assert.deepEqual(await poll(),failed);
    });
    let result=await poll();
    for(let i=0;i<60&&result.state==="waiting";i++){await Bun.sleep(50);result=await poll()}
    assert.deepEqual(result,failed);
    assert.deepEqual(readdirSync(root).sort(),original);
    const vault=JSON.parse(await decryptVault(readFileSync(home+"/vault.enc","utf8"),phrase));
    assert.deepEqual(vault.credentials.whatsapp,whatsapp);
    assert.deepEqual(vault.config.profiles.whatsapp,profiles);
    assert.equal(readFileSync(root+"/"+whatsapp.kept.sessionId+"/device.db","utf8"),"synthetic");
    const prior=await fetch(url+"/v1/sessions/whatsapp/kept",{headers});
    assert.equal((await prior.json()).state,"open");
  }
  console.log("Worker exit and phone logout during delayed saves preserved the old profile and archive");
  for(const name of cases){
    const file=home+"/"+name,endpoint=url+"/v1/sessions/whatsapp/"+name;
    const send=(text:string)=>fetch(endpoint+"/send",{method:"POST",headers,
      body:JSON.stringify({to:"demo",text}),signal:AbortSignal.timeout(6000)});
    const response=send(name);
    await until(()=>existsSync(file)&&readFileSync(file,"utf8").includes("\n"));
    const pid=Number(readFileSync(file,"utf8"));
    const queued=send("queued");
    await Bun.sleep(100);
    if(name==="restricted"){
      const update=Bun.spawnSync([cli,"whatsapp","profile","update","--profile",name,"--read-only"],
        {env,timeout:4000});
      assert.equal(update.exitCode,0,update.stderr.toString());
    }
    // Pause only our disposable daemon, so the complete reply and child
    // exit are both observable on the very next event loop iteration.
    process.kill(daemon.pid,"SIGSTOP");
    try{
      await until(()=>/^State:\s+T/m.test(readFileSync("/proc/"+daemon.pid+"/status","utf8")));
      writeFileSync(file+".release","ok");
      await until(()=>/^State:\s+Z/m.test(readFileSync("/proc/"+pid+"/status","utf8")));
    }finally{process.kill(daemon.pid,"SIGCONT")}
    const result=await response, body=await result.json();
    const restricted=name==="restricted";
    assert.equal(result.status,restricted?403:name==="ack"?200:name==="error"?404:500,JSON.stringify(body));
    if(name==="ack")assert.deepEqual(body,{id:"sent",to:"demo",timestamp:22});
    else if(restricted)assert.equal(body.code,"PERMISSION_DENIED");
    else assert.equal(body.code,name==="error"?"NOT_FOUND":"API_ERROR");
    assert.equal((await queued).status,restricted?403:500);
    assert.equal((await (await fetch(endpoint,{headers})).json()).state,"closed");
    assert.equal(readFileSync(file,"utf8"),pid+"\n");
    assert(!existsSync(home+"/queued"));
  }
  console.log("WhatsApp worker exit preserved authorized replies and rejected incomplete, restricted and queued sends");
}finally{
  daemon.kill();
  await daemon.exited;
  rmSync(home,{recursive:true,force:true});
}
