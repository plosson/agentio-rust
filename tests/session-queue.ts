import assert from 'node:assert/strict';

const {AGENTIO_HOME,HOME,WRITER,AGENTIO_PASSPHRASE}=process.env;
const {url,token}=await Bun.file(AGENTIO_HOME+'/daemon.json').json();
function post(path:string,body:object,auth=token){
  return fetch(url+'/v1/sessions/whatsapp/'+path,{
    method:'POST',headers:{authorization:'Bearer '+auth},body:JSON.stringify(body)
  });
}
async function started(id:string){
  while(!await Bun.file('/tmp/'+id).exists())await Bun.sleep(20);
}
assert.equal((await post('demo/media',{id:'bad'})).status,502);
const media=post('demo/media',{id:'hold'},WRITER);
await started('hold');
const send=post('demo/send',{text:'queued'},WRITER);
const read=post('demo/contacts',{});
await Bun.sleep(100);
assert.equal((await fetch(url+'/health')).status,200);
assert.equal((await (await post('second/contacts',{})).json())[0].name,'Demo');
const {kid}=JSON.parse(Buffer.from(WRITER!.split('.')[1],'base64url').toString());
const revoke=Bun.spawnSync([HOME+'/agentio','key','revoke',kid]);
assert.equal(revoke.exitCode,0,revoke.stderr.toString());
await Bun.write('/tmp/hold.release','ok');
assert.equal((await media).status,403);
assert.equal((await send).status,403);
assert.equal((await (await read).json())[0].name,'Demo');
assert(!await Bun.file('/tmp/unauthorized').exists());
const unlock=await fetch(url+'/ui/api/unlock',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({passphrase:AGENTIO_PASSPHRASE})});
assert.equal(unlock.status,200);
const cookie=unlock.headers.get('set-cookie')!.split(';')[0];
const pending=post('demo/media',{id:'lock'});
await started('lock');
const lock=await fetch(url+'/ui/api/lock',{method:'POST',headers:{cookie,'content-type':'application/json'},body:'{}'});
assert.equal(lock.status,204);
assert.equal((await pending).status,403);
assert((await (await fetch(url+'/health')).json()).locked);
console.log('Concurrent sessions, malformed media, in-flight revocation and lock checks passed');
