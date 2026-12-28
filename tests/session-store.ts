// Exercise the daemon and actual SQLCipher worker without connecting a phone.
import {strict as assert} from "node:assert";
import {copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/device-store-");
const cli=home+"/agentio", worker=process.cwd()+"/target/release/agentio-session";
const phrase="temporary store passphrase",sessionId="a".repeat(64),correct="1".repeat(64),wrong="2".repeat(64);
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_NO_AUTO_UPDATE:"1"};
copyFileSync("./target/release/agentio",cli);
assert.equal(Bun.spawnSync([cli,"vault","init","--no-migrate"],{env}).exitCode,0);
const vault=readFileSync(home+"/vault.path","utf8").trim();
const dir=home+"/sessions/whatsapp/"+sessionId;
mkdirSync(dir,{recursive:true});
const init=Bun.spawnSync([worker],{cwd:dir,stdin:Buffer.from(JSON.stringify({key:correct,offline:true})+"\n"),timeout:5000});
assert.equal(init.exitCode,0,init.stderr.toString());
// Keep the production protocol, changing only the offline flag on the first frame.
writeFileSync(cli+"-session",`#!/usr/local/bin/bun
import {appendFileSync} from "node:fs";
import {createInterface} from "node:readline";
appendFileSync("starts","start\\n");
const child=Bun.spawn(["${worker}"],{stdin:"pipe",stdout:"inherit",stderr:"inherit"});
child.exited.then(code=>{
  appendFileSync("exits",code+"\\n");
  process.exit(code);
});
let first=true;
for await(const line of createInterface({input:process.stdin})){
  if(!first){
    const {op,readOnly,params}=JSON.parse(line);
    if(op==="send"||op==="read")appendFileSync("operations",JSON.stringify({op,readOnly,receipts:params.receipts})+"\\n");
  }
  child.stdin.write((first?JSON.stringify({...JSON.parse(line),offline:true}):line)+"\\n");
  first=false;
  child.stdin.flush();
}
child.stdin.end();
await child.exited;
`,{mode:0o700});
async function save(sessionKey:string,profiles:(string|{name:string,readOnly:boolean})[]=["test"],storage=sessionId){
  const payload={version:1,config:{profiles:{whatsapp:profiles}},credentials:{whatsapp:{test:{sessionId:storage,sessionKey}}}};
  writeFileSync(vault+".new",await encryptVault(JSON.stringify(payload),phrase));
  renameSync(vault+".new",vault);
}
await save(wrong);
const child=Bun.spawn([cli,"daemon","start","--json","--host","127.0.0.1","--port","0"],{env,stdout:"pipe",stderr:"pipe",timeout:30000});
const trace=(name:string)=>readFileSync(dir+"/"+name,"utf8").trim().split("\n");
try {
  const first=await child.stdout.getReader().read();
  assert.equal(JSON.parse(new TextDecoder().decode(first.value)).event,"listening");
  const {url,token}=await Bun.file(home+"/daemon.json").json();
  const api=(suffix="",method="GET",params={})=>fetch(url+"/v1/sessions/whatsapp/test"+suffix,{
    method,headers:{authorization:"Bearer "+token},body:method==="POST"?JSON.stringify(params):undefined,signal:AbortSignal.timeout(3000)});
  async function mismatch(){

    const status=await (await api()).json();
    assert.deepEqual(status,{state:"needs_pairing",detail:"the store does not match its key",readOnly:false});
    assert.equal((await (await api("/contacts","POST")).json()).code,"AUTH_EXPIRED");
  }
  await mismatch();
  await Bun.sleep(550);
  await mismatch();
  assert.equal(trace("starts").length,1);
  // Repairing the key in another client invalidates a concurrent replacement
  // even when the profile and device directory names stay the same.
  assert.equal((await api("/pair","POST")).status,202);
  assert.equal(readdirSync(home+"/sessions/whatsapp").length,2);
  await save(correct);
  let outcome;
  for(let i=0;i<50;i++){
    outcome=await (await api("/pair")).json();
    if(outcome.state!=="waiting")break;
    await Bun.sleep(100);
  }
  assert.equal(outcome.state,"error");
  assert.deepEqual(readdirSync(home+"/sessions/whatsapp"),[sessionId]);
  assert.deepEqual(await (await api("/contacts","POST")).json(),[]);
  await save(wrong);
  await mismatch();
  assert.deepEqual(trace("exits"),["78","0","78"]);
  await save(correct);
  assert.deepEqual(await (await api()).json(),{state:"needs_pairing",detail:"no linked account in the store",readOnly:false});
  const send=await api("/send","POST",{to:"unlisted",text:"hello"});
  assert.equal(send.status,409);
  assert.deepEqual(await send.json(),{code:"AUTH_EXPIRED",error:"This WhatsApp profile needs pairing: no linked account in the store",suggestion:"Run: agentio whatsapp profile add --profile <name>"});
  // A stale credentials entry alone must never keep a deleted profile running.
  await save(correct,[]);
  assert.equal((await api()).status,404);
  assert.deepEqual(trace("exits"),["78","0","78","0"]);
  // The missing store must not be recreated by SQLCipher. Restoring it
  // should let the daemon retry without an unlock or a new vault write.
  renameSync(dir+"/device.db",dir+"/device.saved");
  const original=readFileSync(dir+"/messages.db");
  await save(correct);
  for(let i=0;i<3;i++){
    assert.deepEqual(await (await api()).json(),{state:"needs_pairing",detail:"the store is missing",readOnly:false});
    assert(!existsSync(dir+"/device.db"));
  }
  assert(original.equals(readFileSync(dir+"/messages.db")));
  assert.deepEqual(trace("exits"),["78","0","78","0","79"]);
  // A package replacement may temporarily leave the supervisor without
  // its worker. No new phone pairing is required to recover.
  const binary=cli+"-session";
  renameSync(binary,binary+".old");
  renameSync(dir+"/device.saved",dir+"/device.db");
  const closed={state:"closed",detail:"WhatsApp worker unavailable",readOnly:false};
  assert.deepEqual(await (await api()).json(),closed);
  const contacts=await api("/contacts","POST");
  assert.equal(contacts.status,500);
  assert.deepEqual(await contacts.json(),{code:"API_ERROR",
    error:'No whatsapp session is running for "test": WhatsApp worker unavailable',
    suggestion:"Check the daemon log"});
  assert.equal(trace("starts").length,5);
  renameSync(binary+".old",binary);
  let status;
  for(let i=0;i<50;i++){
    status=await (await api()).json();
    if(status.state!=="closed")break;
    await Bun.sleep(100);
  }
  assert.deepEqual(status,{state:"needs_pairing",detail:"no linked account in the store",readOnly:false});
  assert.deepEqual(await (await api("/contacts","POST")).json(),[]);
  // The encrypted reset marker is the only evidence that a missing
  // device can be safely replaced. An incorrect key must not consume it.
  const recovery="c".repeat(64),folder=home+"/sessions/whatsapp/"+recovery;
  mkdirSync(folder);
  copyFileSync("/tmp/pending.db",folder+"/messages.db");
  await save(wrong,["test"],recovery);
  await mismatch();
  assert(!existsSync(folder+"/device.db"));
  assert(readFileSync("/tmp/pending.db").equals(readFileSync(folder+"/messages.db")));
  await save(correct,["test"],recovery);
  assert.deepEqual(await (await api()).json(),status);
  assert(existsSync(folder+"/device.db"));
  const read=await (await api("/read","POST",{chat:"33611111111@s.whatsapp.net"})).json();
  assert.equal(read.messages[0].id,"saved");
  assert.equal(read.chat.unread,1);
  assert.equal(read.receiptsSent,0);
  assert.equal((await api("/send","POST",{to:"unlisted",text:"offline"})).status,409);
  // The same live worker must honor a changed profile policy. A denied
  // send never reaches stdin, and a requested receipt is suppressed.
  const operations=()=>readFileSync(folder+"/operations","utf8").trim().split("\n").map(row=>JSON.parse(row));
  assert.deepEqual(operations().map(row=>row.op),["read","send"]);
  await save(correct,[{name:"test",readOnly:true}],recovery);
  const denied=await api("/send","POST",{to:"33611111111@s.whatsapp.net",text:"blocked"});
  assert.equal(denied.status,403);
  assert.equal((await denied.json()).code,"PERMISSION_DENIED");
  const cached=await (await api("/read","POST",{chat:"33611111111@s.whatsapp.net",receipts:true})).json();
  assert.deepEqual(cached,read);
  assert.deepEqual(operations().slice(2),[{op:"read",readOnly:true,receipts:false}]);
  assert.equal(readFileSync(folder+"/starts","utf8").trim().split("\n").length,2);
} finally {
  child.kill("SIGTERM");
  await child.exited;
}
assert.equal(child.exitCode,0);
const logs=await new Response(child.stderr).text();
assert.equal(logs.match(/outcome=needs_pairing reason=missing/g)?.length,1);
assert.match(logs,/ session service=whatsapp profile=test outcome=failed reason=WhatsApp worker unavailable/);
assert.equal(logs.match(/outcome=needs_pairing reason=key_mismatch/g)?.length,3);
assert.equal(logs.match(/profile=test outcome=started/g)?.length,4);
assert(!logs.includes(correct)&&!logs.includes(wrong)&&!logs.includes(sessionId));
assert.deepEqual(trace("exits"),["78","0","78","0","79","0"]);
console.log("Encrypted worker restart suppression, key replacement, interrupted logout recovery, removal and shutdown passed");
