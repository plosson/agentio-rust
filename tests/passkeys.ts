import { strict as assert } from "node:assert";
import { mkdtempSync, statSync } from "node:fs";
import { createHash, randomBytes } from "node:crypto";
import { once } from "node:events";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { SoftAuthenticator } from "../../tests/helpers/authenticator";
import { unwrapPassphrase } from "../../src/vault/passkey-store";
if (!await Bun.file('/.dockerenv').exists()) throw Error('Run only in Docker');
const dir=mkdtempSync('/tmp/passkeys-'), cli='./target/release/agentio';
const passphrase='docker passkey fixture password';
const env={...process.env,HOME:dir,AGENTIO_HOME:dir+'/owner',AGENTIO_PASSPHRASE:passphrase};
const init=Bun.spawnSync([cli,'vault','init','--no-migrate'],{env});
assert.equal(init.exitCode,0,init.stderr.toString());
const software=new SoftAuthenticator(), synced=new SoftAuthenticator({prfAtCreate:true,zeroCounter:true});
async function daemonTest(test){
 const proc=spawn(cli,['daemon','start','--host','127.0.0.1','--port','0','--json'],{env:{...env,AGENTIO_PASSPHRASE:''}});
 const lines=createInterface({input:proc.stdout});
 const timer=setTimeout(()=>proc.kill(),45000);
 try{
  const {url}=JSON.parse((await once(lines,'line'))[0]);
  const origin=url.replace('127.0.0.1','localhost');
  let cookie='';
  async function api(path,body?,expected=200,method=body?'POST':'GET'){
   const r=await fetch(url+'/ui/api/'+path,{method,headers:{cookie,host:new URL(origin).host,'content-type':'application/json'},body:body?JSON.stringify(body):undefined});
   const out=r.status===204?null:await r.json();
   assert.equal(r.status,expected,path+' '+JSON.stringify(out));
   if(r.headers.has('set-cookie'))cookie=r.headers.get('set-cookie')!.split(';')[0];
   return out;
  }
  await test(api,origin)
 }finally{clearTimeout(timer);proc.kill();lines.close()}
}
await daemonTest(async(api,origin)=>{
 await api('passkeys',undefined,401);
 await api('unlock',{passphrase});
 for(const [name,auth] of [['one',software],['two',synced]] as const){
  const options=await api('passkeys/register/options',{name,passphrase});
  const response=await auth.create(options,origin);
  let result=await api('passkeys/register/verify',{response});
  if(auth===software){
   assert(result.options);
   result=await api('passkeys/register/finish',{response:await auth.get(result.options,origin)});
  }
  assert.equal(result.passkey.id,auth.id);
  assert(!result.passkey.wrapped)
 }
 const file=env.AGENTIO_HOME+'/passkeys.json';
 assert.equal(statSync(file).mode&0o777,0o600);
 const db=await Bun.file(file).json();
 const publicData=await api('passkeys');
 assert.equal(publicData.passkeys.length,2);
 for(const [i,auth] of [software,synced].entries()){
  const entry=db.passkeys[i],salt=Buffer.from(entry.prfSalt,'base64url');
  assert.equal(unwrapPassphrase(entry.wrapped,auth.prfOutput(salt),salt),passphrase);
  assert(!publicData.passkeys[i].prfSalt);
 }
 await api('lock',{},204);
 assert((await api('session')).passkeys)
});
await daemonTest(async(api,origin)=>{
 const options=()=>api('passkeys/unlock/options',{});
 const wrong=await software.get(await options(),origin,{origin:'https://other.invalid'});
 await api('passkeys/unlock',{response:wrong},401);
 const noUV=await software.get(await options(),origin,{uv:false});
 await api('passkeys/unlock',{response:noUV},401);
 assert(!(await api('session')).authenticated);
 const response=await software.get(await options(),origin);
 await api('passkeys/unlock',{response});
 assert((await api('session')).authenticated);
 await api('passkeys/unlock',{response},401);
 await api('passkeys/'+software.id,undefined,204,'DELETE');
 assert.equal((await api('passkeys')).passkeys.length,1);
});
await daemonTest(async(api,origin)=>{
 const response=await synced.get(await api('passkeys/unlock/options',{}),origin);
 const verifier=randomBytes(32).toString('base64url');
 const challenge=createHash('sha256').update(verifier).digest('base64url');
 const {code}=await api('passkeys/unlock',{response,handoff:{challenge}});
 assert(!(await api('session')).authenticated);
 await api('passkeys/handoff',{code,verifier});
 assert((await api('session')).authenticated);
 await api('passkeys/handoff',{code,verifier},401);
});
console.log('Passkey enrollment, Bun vault compatibility, verification, restart, replay and handoff checks passed');
