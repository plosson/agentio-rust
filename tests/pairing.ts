import {holdWriter} from "./hold-writer";
import {decryptVault} from "../../src/vault/crypto";
import assert from 'node:assert/strict';
import {readdirSync,renameSync,unlinkSync,existsSync} from 'node:fs';

const {AGENTIO_HOME,HOME,MANAGER}=process.env;
const {url,token}=await Bun.file(AGENTIO_HOME+'/daemon.json').json();
const stores=()=>readdirSync(AGENTIO_HOME+'/sessions/whatsapp').sort();
const initial=stores();
assert.equal(initial.length,2);
async function request(path:string,auth:string,method='GET',expected=200){
  const res=await fetch(url+'/v1/'+path,{method,headers:{authorization:'Bearer '+auth},body:method==='POST'?JSON.stringify({readOnly:true}):undefined});
  assert.equal(res.status,expected,method+' '+path);
  return expected===204?null:await res.json();
}
const pair=(id:string,...args:[string,string?,number?])=>request('sessions/whatsapp/'+id+'/pair',...args);
const profile=async(id:string,auth=token)=>(await request('profiles',auth)).profiles.find((p:any)=>p.name===id);

// Management permits pairing, while read-only still prevents message sends.
assert.deepEqual(await request("sessions/whatsapp/demo/send",MANAGER!,"POST",403),{
  code:"PERMISSION_DENIED",error:'Cannot send: profile "demo" is read-only'
});
// The initiator never polls. A linked device must still be committed and
// the limited managing key must gain access to the profile it just created.
await holdWriter(AGENTIO_HOME!,async()=>{
  await pair('background',MANAGER!,'POST',202);
  await pair('background',token,'GET',404);
  // The fake worker connects on its second status probe (1250 ms).
  await Bun.sleep(2000);
  assert.equal((await fetch(url+'/health',{signal:AbortSignal.timeout(1500)})).status,200);
  assert.equal(await profile('background'),undefined);
});
for(let attempt=0;attempt<80&&!await profile('background');attempt++)await Bun.sleep(125);
assert.equal((await profile('background',MANAGER)).readOnly,true);
for(let i=0;i<2;i++){
  const result=await pair('background',MANAGER!);
  assert.deepEqual(result,{state:'paired',account:'+12345678'});
}
const committed=stores();
assert.equal(committed.length,initial.length+1);

// A failed launch must leave the existing worker and store untouched.
const binary=HOME+'/agentio-session';
renameSync(binary,binary+'.disabled');
try {
  assert.equal((await pair('demo',token,'POST',500)).code,'API_ERROR');
  assert.deepEqual(stores(),committed);
  assert.equal((await request('sessions/whatsapp/demo',token)).state,'open');
} finally { renameSync(binary+'.disabled',binary); }

// The phone links after a waiting response but before the next status probe.
// Keep the added cleanup traffic on its own managing key so it does not
// exhaust the local owner's per-minute budget before the shutdown checks.
const issued=Bun.spawnSync([HOME+"/agentio","key","create","cleanup","--url",url,"--all","--can-manage-profiles"]);
assert.equal(issued.exitCode,0,issued.stderr.toString());
const cleanupKey=issued.stdout.toString().trim();
const flush=HOME+"/flush";
await Bun.write(HOME+"/pause-flush","pause");
try {
  const started=await fetch(url+'/v1/sessions/whatsapp/demo/pair',{
    method:'POST',headers:{authorization:'Bearer '+cleanupKey},body:JSON.stringify({phone:'+12345672'}),
    signal:AbortSignal.timeout(1500)
  });
  assert.equal(started.status,202);
  for(let i=0;i<100&&!existsSync(flush+".started");i++)await Bun.sleep(20);
  assert(existsSync(flush+".started"));
  assert.equal((await fetch(url+'/health',{signal:AbortSignal.timeout(1000)})).status,200);
  assert.deepEqual(await pair('demo',cleanupKey),{state:'waiting'});
  assert.equal((await request("sessions/whatsapp/second",cleanupKey)).state,"open");
}finally{
  unlinkSync(HOME+"/pause-flush");
  await Bun.write(flush+".release","ok");
}
for(let i=0;i<100&&!(await pair('demo',cleanupKey)).code;i++)await Bun.sleep(30);
assert.equal((await pair("demo",cleanupKey)).code,"ABCD1234");
unlinkSync(flush+".started");
unlinkSync(flush+".release");
const linked=Bun.file(HOME+'/provisional-linked');
for(let i=0;i<100&&!await linked.exists();i++)await Bun.sleep(50);
const provisional=stores().find(id=>!committed.includes(id));
assert.equal(await linked.text(),AGENTIO_HOME+'/sessions/whatsapp/'+provisional);
// A provisional phone may take time to acknowledge logout. Keep the
// result private, retire the pairing code and serve unrelated requests.
async function duringRollback(id:string,expired=false){
  const marker=HOME+"/rollback";
  await Bun.write(HOME+"/pause-rollback","pause");
  let done=false;
  if(expired){
    const res=await fetch(url+"/v1/sessions/whatsapp/"+id+"/pair",{
      method:"POST",headers:{authorization:"Bearer "+cleanupKey},body:JSON.stringify({phone:"+12345670"})
    });
    assert.equal(res.status,202);
  }
  const pending=expired?Promise.resolve():pair(id,cleanupKey,"DELETE",204).finally(()=>{done=true});
  const repeats:Promise<unknown>[]=[];
  try{
    for(let i=0;i<150&&!existsSync(marker+".started");i++)await Bun.sleep(20);
    assert(existsSync(marker+".started"));
    const health=await fetch(url+"/health",{signal:AbortSignal.timeout(1000)});
    assert.equal(health.status,200);
    assert.equal((await request("sessions/whatsapp/second",cleanupKey)).state,"open");
    assert.deepEqual(await pair(id,cleanupKey),{state:"waiting"});
    await pair(id,MANAGER!,"GET",404);
    await pair(id,cleanupKey,"POST",400);
    repeats.push(pair(id,cleanupKey,"DELETE",204));
    assert(!done,"cancel returned before cleanup");
  }finally{
    unlinkSync(HOME+"/pause-rollback");
    await Bun.write(marker+".release","ok");
    await Promise.all([pending,...repeats]);
    unlinkSync(marker+".release");
    unlinkSync(marker+".started");
  }
  assert.deepEqual(stores(),committed);
}
await duringRollback('demo');
assert.equal(await Bun.file(HOME+'/provisional-logout').text(),await linked.text());
assert.deepEqual(stores(),committed);
await duringRollback("timed-out",true);
assert.deepEqual(await pair("timed-out",cleanupKey),{state:"expired"});
// Even a worker that never acknowledges logout must release all callers.
await pair("stuck",cleanupKey,"POST",202);
await Bun.write(HOME+"/pause-rollback","pause");
try {
  const startedAt=Date.now();
  const cancel=pair("stuck",cleanupKey,"DELETE",204);
  for(let i=0;i<100&&!existsSync(HOME+"/rollback.started");i++)await Bun.sleep(20);
  assert(existsSync(HOME+"/rollback.started"));
  const duplicate=pair("stuck",cleanupKey,"DELETE",204);
  assert.equal((await fetch(url+"/health",{signal:AbortSignal.timeout(1000)})).status,200);
  await Promise.all([cancel,duplicate]);
  assert(Date.now()-startedAt>=4900);
  assert.equal((await pair("stuck",cleanupKey)).message,"pairing was cancelled");
  assert.deepEqual(stores(),committed);
}finally{
  unlinkSync(HOME+"/pause-rollback");
  unlinkSync(HOME+"/rollback.started");
}
console.log('Worker launch failure, nonblocking replacement, cancellation, stuck worker and expiry cleanup checks passed');

// Cancelling replacement keeps the old device and clears the provisional store.
await pair('demo',token,'POST',202);
assert.equal(stores().length,committed.length+1);
assert.deepEqual(await request("sessions/whatsapp/demo",token),
  {state:"closed",detail:"no session for this profile",readOnly:false});
assert.deepEqual(await pair("demo",token,"POST",400),{
  code:"INVALID_PARAMS",error:"A pairing is already in progress for whatsapp/demo",
  suggestion:"Finish it, or wait for it to expire"
});
await pair('demo',MANAGER!,'DELETE',404);
await pair('demo',token,'DELETE',204);
assert.deepEqual(await pair('demo',token),{state:'error',message:'pairing was cancelled'});
assert.deepEqual(stores(),committed);
assert.equal((await profile('demo')).readOnly,false);

// Revocation before the worker reports success prevents a late commit.
await pair('orphan',MANAGER!,'POST',202);
const {kid}=JSON.parse(Buffer.from(MANAGER!.split('.')[1],'base64url').toString());
const revoke=Bun.spawnSync([HOME+'/agentio','key','revoke',kid]);
assert.equal(revoke.exitCode,0,revoke.stderr.toString());
await Bun.sleep(2200);
assert(!await profile('orphan'));
assert.deepEqual(stores(),committed);
console.log('Background pairing, retained results, scoped access, cancellation and revocation checks passed');

const cli=(profile:string,phone:string)=>[HOME+'/agentio','whatsapp','profile','add','--json','--profile',profile,'--phone',phone];
const expired=Bun.spawnSync(cli('expired','+12345670'));
assert.equal(expired.exitCode,2);
assert.deepEqual(JSON.parse(expired.stdout.toString()),{v:1,event:'expired',message:'The pairing expired before the phone linked',suggestion:'Run the command again, and scan or type the code within two minutes'});
assert.deepEqual(stores(),committed);
const interrupted=Bun.spawn(cli('interrupted','+12345671'),{stdout:'pipe'});
const first=await interrupted.stdout.getReader().read();
assert.deepEqual(JSON.parse(new TextDecoder().decode(first.value)),{v:1,event:'code',code:'ABCD-1234'});
interrupted.kill('SIGINT');
assert.equal(await interrupted.exited,130);
assert.equal((await pair('interrupted',token)).message,'pairing was cancelled');
assert.deepEqual(stores(),committed);
console.log('Pairing expiry event, Ctrl+C and provisional store cleanup checks passed');

// The phone links on the second probe. Retire both types of pairing
// material immediately, even when the vault cannot yet publish the result.
for(const phone of [undefined,'+12345673']){
  await holdWriter(AGENTIO_HOME!,async()=>{
    const res=await fetch(url+'/v1/sessions/whatsapp/second/pair',{
      method:'POST',headers:{authorization:'Bearer '+token},body:JSON.stringify({phone,readOnly:true})
    });
    assert.equal(res.status,202);
    await res.json();
    let progress;
    for(let i=0;i<30;i++){
      progress=await pair('second',token);
      if(progress.code||progress.qr)break;
      await Bun.sleep(100);
    }
    assert.deepEqual(progress,{state:'waiting',...phone?{code:'ABCD1234'}:{qr:'test-qr'}});
    await Bun.sleep(2000);
    assert.deepEqual(await pair('second',token),{state:'waiting'});
    assert.equal((await profile('second')).readOnly,false);
    if(!phone){
      await pair('second',token,'DELETE',204);
      assert.deepEqual(stores(),committed);
    }
  });
}
let state;
for(let i=0;i<80;i++){
  state=await pair('second',token);
  if(state.state!=='waiting')break;
  await Bun.sleep(125);
}
assert.deepEqual(state,{state:'paired'});
assert.equal((await profile('second')).readOnly,true);
assert.equal(stores().length,committed.length);
assert.equal(stores().filter(name=>committed.includes(name)).length,committed.length-1);
console.log('Successful replacement and obsolete store cleanup checks passed');

// An implicit name collision must never replace a linked account.
for(const [flag,profile] of [[false,'+12345678'],[true,'+12345678-readonly'],[false,'+12345678-2']] as const){
  const created=Bun.spawnSync([HOME+'/agentio','whatsapp','profile','add','--json','--phone','+12345678',...(flag?['--read-only']:[])]);
  assert.equal(created.exitCode,0,created.stderr.toString());
  const events=created.stdout.toString().trim().split('\n').map(s=>JSON.parse(s));
  assert.deepEqual(events.at(-1),{v:1,event:'paired',profile,number:'+12345678'});
}
assert.equal(stores().length,committed.length+3);
const path=(await Bun.file(AGENTIO_HOME+'/vault.path').text()).trim();
const saved=JSON.parse(await decryptVault(await Bun.file(path).text(),process.env.AGENTIO_PASSPHRASE!));
const entries=saved.config.profiles.whatsapp;
assert.deepEqual(entries.find(p=>p.name==='+12345678'),{name:'+12345678'});
assert.deepEqual(entries.find(p=>p.name==='+12345678-readonly'),{name:'+12345678-readonly',readOnly:true});
console.log('Implicit WhatsApp profile collision and read-only naming checks passed');
