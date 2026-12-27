import {readdirSync,existsSync,unlinkSync} from 'node:fs';
import assert from 'node:assert/strict';

const {AGENTIO_HOME,HOME,WRITER,AGENTIO_PASSPHRASE}=process.env;
const {url,token}=await Bun.file(AGENTIO_HOME+'/daemon.json').json();
function post(path:string,body:object,auth=token){
  return fetch(url+'/v1/sessions/whatsapp/'+path,{
    method:'POST',headers:{authorization:'Bearer '+auth},body:JSON.stringify(body)
  });
}
async function started(id:string){
  while(!await Bun.file(HOME+'/'+id).exists())await Bun.sleep(20);
}
for(const [op,body] of [['send',{to:'demo',text:'😀'.repeat(32769)}],['contacts',{query:''}],['contacts',{query:'\ufeff'}],['send',{to:'demo',text:'\ufeff'}],['read',{chat:'demo',last:-1}],['media',{chat:'demo'}],['conversations',{limit:1.5}]] as const){
  const res=await post('demo/'+op,body);
  assert.equal(res.status,400);
  assert.equal((await res.json()).code,'INVALID_PARAMS');
}
assert.equal((await post('demo/missing',{})).status,404);
assert.equal((await post('demo/fixture%20action%3Dsend',{})).status,404);
assert.equal((await (await post('demo/read',{chat:'demo'})).json()).receiptsSent,1);
assert.equal((await post('demo/media',{chat:'demo',id:'bad'})).status,502);
const media=post('demo/media',{chat:'demo',id:'hold'},WRITER);
await started('hold');
const send=post('demo/send',{to:'demo',text:'queued'},WRITER);
const read=post('demo/contacts',{});
await Bun.sleep(100);
assert.equal((await fetch(url+'/health')).status,200);
assert.equal((await (await post('second/contacts',{})).json())[0].name,'Demo');
const {kid}=JSON.parse(Buffer.from(WRITER!.split('.')[1],'base64url').toString());
const revoke=Bun.spawnSync([HOME+'/agentio','key','revoke',kid]);
assert.equal(revoke.exitCode,0,revoke.stderr.toString());
await Bun.write(HOME+'/hold.release','ok');
assert.equal((await media).status,403);
assert.equal((await send).status,403);
assert.equal((await (await read).json())[0].name,'Demo');
assert(!await Bun.file(HOME+'/unauthorized').exists());
const unlock=await fetch(url+'/ui/api/unlock',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({passphrase:AGENTIO_PASSPHRASE})});
assert.equal(unlock.status,200);
const cookie=unlock.headers.get('set-cookie')!.split(';')[0];
// A queued send must lose access if the owner restricts its profile
// while another operation occupies the same worker.
const setReadOnly=async(readOnly:boolean)=>{
  const response=await fetch(url+'/ui/api/profiles/whatsapp/demo',{
    method:'PATCH',headers:{cookie,'content-type':'application/json'},body:JSON.stringify({readOnly})
  });
  assert.equal(response.status,200);
  assert.equal((await response.json()).readOnly,readOnly);
};
const blocked=post('demo/media',{chat:'demo',id:'restrict'});
await started('restrict');
const queued=post('demo/send',{to:'demo',text:'queued'});
await Bun.sleep(100);
try{
  // Neither health endpoint may wait behind the media request. The
  // worker reports a reconnect while the operation remains in flight.
  const health=async(dashboard:boolean)=>{
    const res=await fetch(url+(dashboard?'/ui/api/profiles/whatsapp/demo/status':'/v1/sessions/whatsapp/demo'),{
      headers:dashboard?{cookie}:{authorization:'Bearer '+token},signal:AbortSignal.timeout(1500)
    });
    assert.equal(res.status,200);
    return res.json();
  };
  assert.deepEqual(await health(false),{state:'connecting',detail:'reconnecting',readOnly:false});
  assert.equal((await health(true)).error,'session connecting: reconnecting');
  await Bun.write(HOME+'/connected','ok');
  await started('resumed');
  await setReadOnly(true);
  assert.deepEqual(await health(false),{state:'open',account:'+12345678',readOnly:true});
  assert.equal((await health(true)).info,'+12345678');
}finally{
  await Bun.write(HOME+'/restrict.release','ok');
}
assert.equal((await blocked).status,403);
assert.equal((await queued).status,403);
assert(!await Bun.file(HOME+'/unauthorized').exists());
assert.equal((await (await post('demo/read',{chat:'demo'})).json()).receiptsSent,0);
await setReadOnly(false);
assert.equal((await (await post('demo/read',{chat:'demo'})).json()).receiptsSent,1);
// A delayed probe shares the device channel with ordinary commands, but
// it must neither stall the hub nor consume the next command's response.
await Bun.write(HOME+'/pause-probe','pause');
const probe=fetch(url+'/ui/api/profiles/whatsapp/demo/status',{headers:{cookie}});
await started('probe');
const contacts=post('demo/contacts',{});
try{
  assert.equal((await fetch(url+'/health',{signal:AbortSignal.timeout(1000)})).status,200);
}finally{
  await Bun.write(HOME+'/probe.release','ok');
}
const status=await (await probe).json();
assert.equal(status.status,'ok');
assert.equal(status.info,'+12345678');
assert.equal((await (await contacts).json())[0].name,'Demo');
console.log('Nonblocking WhatsApp dashboard probe and command ordering passed');
const root=AGENTIO_HOME+'/sessions/whatsapp';
const markers=readdirSync(root).map(id=>root+'/'+id+'/flushed');
for(const file of markers)if(existsSync(file))unlinkSync(file);
const pending=post('demo/media',{chat:'demo',id:'lock'});
await started('lock');
const lock=await fetch(url+'/ui/api/lock',{method:'POST',headers:{cookie,'content-type':'application/json'},body:'{}'});
assert.equal(lock.status,204);
assert(markers.length>1);
assert.equal(markers.filter(existsSync).length,markers.length-1,'idle workers must flush before lock returns');
assert.equal((await pending).status,403);
assert((await (await fetch(url+'/health')).json()).locked);
console.log('Concurrent sessions, malformed media, in-flight revocation and lock checks passed');
