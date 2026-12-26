import {holdWriter} from "./hold-writer";
import { strict as assert } from "node:assert";
import { mkdtempSync, statSync } from "node:fs";
import { createHash, randomBytes } from "node:crypto";
import { once } from "node:events";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { cbor, type Cbor, SoftAuthenticator } from "../../tests/helpers/authenticator";
import { unwrapPassphrase } from "../../src/vault/passkey-store";
if (!await Bun.file('/.dockerenv').exists()) throw Error('Run only in Docker');
const bun=['bun','../src/index.ts'], rust=['./target/release/agentio'];
for(const cmd of [bun,rust]){
const dir=mkdtempSync('/tmp/passkeys-'), cli='./target/release/agentio';
const passphrase='docker passkey fixture password';
const env={...process.env,AGENTIO_NO_AUTO_UPDATE:'1',NODE_ENV:'test',HOME:dir,AGENTIO_HOME:dir+'/owner',AGENTIO_PASSPHRASE:passphrase};
const init=Bun.spawnSync([cli,'vault','init','--no-migrate'],{env});
assert.equal(init.exitCode,0,init.stderr.toString());
const software=new SoftAuthenticator(), synced=new SoftAuthenticator({prfAtCreate:true,zeroCounter:true});
async function daemonTest(test,server=cmd,proxyPort=0){
 const proc=spawn(server[0],[...server.slice(1),'daemon','start','--host','127.0.0.1','--port','0','--json'],{env:{...env,AGENTIO_PASSPHRASE:''}});
 const lines=createInterface({input:proc.stdout});
 const timer=setTimeout(()=>proc.kill(),45000);
 try{
  const {url}=JSON.parse((await once(lines,'line'))[0]);
  const origin=proxyPort?new URL("https://vault.example.test:"+proxyPort).origin:url.replace('127.0.0.1','localhost');
  let cookie='';
  async function api(path,body?,expected=200,method=body?'POST':'GET'){
   const r=await fetch(url+'/ui/api/'+path,{method,headers:{cookie,host:proxyPort?"Vault.Example.TEST:"+proxyPort:new URL(origin).host,...(proxyPort?{"x-forwarded-proto":"https"}:{}),'content-type':'application/json'},body:body?JSON.stringify(body):undefined});
   const out=r.status===204?null:await r.json();
   assert.equal(r.status,expected,path+' '+JSON.stringify(out));
   if(r.headers.has('set-cookie'))cookie=r.headers.get('set-cookie')!.split(';')[0];
   return out;
  }
  await test(api,origin,url)
 }finally{clearTimeout(timer);proc.kill();lines.close()}
}
if(cmd===rust){
 const device=new SoftAuthenticator({prfAtCreate:true});
 const busy=(f:()=>Promise<void>)=>holdWriter(env.AGENTIO_HOME,f);
 async function responsive(url:string){
  await Bun.sleep(125);
  assert.equal((await fetch(url+"/health",{signal:AbortSignal.timeout(1500)})).status,200);
 }
 let pending:Promise<any>,second:Promise<any>;
 const assertion=async(api,origin)=>({response:await device.get(await api("passkeys/unlock/options",{}),origin)});
 await daemonTest(async(api,origin,url)=>{
  await api("unlock",{passphrase});
  const options=await api("passkeys/register/options",{name:"queued",passphrase});
  const registration={response:await device.create(options,origin)};
  await busy(async()=>{
   pending=api("passkeys/register/verify",registration);
   await responsive(url);
   await api("passkeys/register/verify",registration,401);
   assert.deepEqual((await api("passkeys")).passkeys,[]);
  });
  assert.equal((await pending!).passkey.id,device.id);
  await api("lock",{},204);
  const signed=await assertion(api,origin);
  await busy(async()=>{
   pending=api("passkeys/unlock",signed);
   await responsive(url);
   await api("passkeys/unlock",signed,401);
   assert(!(await api("session")).authenticated);
  });
  await pending!;
  assert((await api("session")).authenticated);
  await busy(async()=>{
   pending=api("passkeys/"+device.id,undefined,401,"DELETE");
   second=api("passkeys/notify",{profile:null},401,"PUT");
   await responsive(url);
   await api("logout",{},204);
   await Promise.all([pending,second]);
  });
 });
 await daemonTest(async(api,origin,url)=>{
  // Two independent challenges can both pass verification before the
  // writer runs. Only the assertion with the advancing counter may commit.
  const older=await assertion(api,origin),newer=await assertion(api,origin);
  await busy(async()=>{
   pending=api("passkeys/unlock",newer);
   await responsive(url);
   second=api("passkeys/unlock",older,401);
   await responsive(url);
  });
  await pending!;
  assert.equal((await second!).error,"Passkey sign-in could not be verified");
  const cancelled=await assertion(api,origin);
  await busy(async()=>{
   pending=api("passkeys/unlock",cancelled,401);
   await responsive(url);
   await api("lock",{},204);
   await pending;
  });
  assert((await api("session")).locked);
  await api("unlock",{passphrase});
  const last=await assertion(api,origin);
  await busy(async()=>{
   pending=api("passkeys/"+device.id,undefined,204,"DELETE");
   await responsive(url);
   second=api("passkeys/unlock",last,401);
   await responsive(url);
   assert.equal((await api("passkeys")).passkeys.length,1);
  });
  await pending!;
  assert.equal((await second!).error,"Passkey is not registered");
  assert.deepEqual((await api("passkeys")).passkeys,[]);
  console.log("Passkey writes stayed responsive and rechecked sessions and deletion");
 });
}
// The TLS proxy preserves Host casing. A browser signs the canonical origin.
// Check Rust also keeps explicit non-default HTTPS ports and drops :443.
for(const port of cmd===rust?[8443,443,80]:[8443])
await daemonTest(async(api,origin)=>{
 const device=new SoftAuthenticator({prfAtCreate:true});
 await api('unlock',{passphrase});
 const options=await api('passkeys/register/options',{name:"proxy",passphrase});
 assert.equal(options.rp.id,"vault.example.test");
 await api('passkeys/register/verify',{response:await device.create(options,origin)});
 await api('lock',{},204);
 const assertion=await api('passkeys/unlock/options',{});
 assert.equal(assertion.rpId,options.rp.id);
 await api('passkeys/unlock',{response:await device.get(assertion,origin)});
 assert((await api('session')).authenticated);
 await api('passkeys/'+device.id,undefined,204,'DELETE');
},cmd,port);
await daemonTest(async(api,origin)=>{
 await api('passkeys',undefined,401);
 await api('unlock',{passphrase});
 for(const [name,auth] of [['one',software],['two',synced]] as const){
  const options=await api('passkeys/register/options',{name:'\uFEFF '+name+' \uFEFF',passphrase});
  assert.equal(options.timeout,60000);
  assert.equal(options.extensions.credProps,true);
  assert.deepEqual(options.hints,[]);
  assert.equal(options.authenticatorSelection.userVerification,"required");
  assert.equal(options.authenticatorSelection.residentKey,"required");
  assert.deepEqual(options.excludeCredentials,auth===software?[]:[{type:"public-key",id:software.id,transports:["internal"]}]);
  const response=await auth.create(options,origin);
  if(auth===synced)response.response.transports=["hybrid","internal"];
  let result=await api('passkeys/register/verify',{response});
  if(auth===software){
   assert(result.options);
   // Opening another create prompt does not invalidate the pending PRF step.
   await api('passkeys/register/options',{name:"second tab",passphrase});
   assert.equal(result.options.timeout,60000);
   assert.deepEqual(result.options.allowCredentials,[{type:"public-key",id:software.id,transports:["internal"]}]);
   result=await api('passkeys/register/finish',{response:await auth.get(result.options,origin)});
  }
  assert.equal(result.passkey.id,auth.id);
  assert.equal(result.passkey.name,name);
  assert(!result.passkey.wrapped)
 }
 const extra=new SoftAuthenticator();
 const setup=await api('passkeys/register/options',{name:'unsupported',passphrase});
 const unsupported=await extra.create(setup,origin);
 unsupported.clientExtensionResults={prf:{enabled:false}};
 const noPrf=await api('passkeys/register/verify',{response:unsupported},400);
 assert.match(noPrf.error,/does not support the PRF extension/);
 const expired=await api('passkeys/register/verify',{response:unsupported},401);
 assert.equal(expired.error,'Passkey registration expired or unknown');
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
 const rejected=async(response,error)=>{
  const reply=await api('passkeys/unlock',{response},401);
  assert.equal(reply.code,'AUTH_FAILED');
  assert.equal(reply.error,error);
 };
 const options=()=>api('passkeys/unlock/options',{});
 await rejected({},'Passkey response is malformed');
 const challenge=await options();
 await rejected(await software.get(challenge,origin,{origin:'https://other.invalid'}),'Passkey sign-in could not be verified');
 await rejected(await software.get(challenge,origin),'Passkey challenge expired or unknown');
 const unknown=new SoftAuthenticator();
 await rejected(await unknown.get(await options(),origin),'Passkey is not registered');
 assert(!(await api('session')).authenticated);
});
await daemonTest(async(api,origin)=>{
 await api('unlock',{passphrase});
 const options=await api('passkeys/register/options',{name:'unused',passphrase});
 const candidate=new SoftAuthenticator();
 const response=await candidate.create(options,origin,{uv:false});
 const failed=await api('passkeys/register/verify',{response},401);
 assert.equal(failed.error,'Passkey registration could not be verified');
 const retry=await api('passkeys/register/verify',{response},401);
 assert.equal(retry.error,'Passkey registration expired or unknown');
 const next=await api('passkeys/register/options',{name:'unused',passphrase});
 const pending=await api('passkeys/register/verify',{response:await candidate.create(next,origin)});
 const finish=await api('passkeys/register/finish',{response:await candidate.get(pending.options,origin,{uv:false})},401);
 assert.equal(finish.error,'Passkey registration could not be verified');
 assert.equal((await api('passkeys')).passkeys.length,2);
});
// A counter outside WebAuthn's range stays visible for removal but cannot
// wrap to zero. A valid key in the same store can still unlock the vault.
await daemonTest(async(api,origin)=>{
 const file=env.AGENTIO_HOME+'/passkeys.json';
 const saved=await Bun.file(file).text();
 try {
  const db=JSON.parse(saved);
  db.passkeys[0].counter=2**32;
  await Bun.write(file,JSON.stringify(db).replace('"counter":0','"counter":0.0'));
  const opts=await api('passkeys/unlock/options',{});
  assert.deepEqual(opts.allowCredentials.map(k=>k.id),[synced.id]);
  await api('passkeys/unlock',{response:await synced.get(opts,origin)});
  assert.equal((await api('passkeys')).passkeys.length,2);
  assert.equal((await Bun.file(file).json()).passkeys[0].counter,2**32);
 }finally{await Bun.write(file,saved)}
},rust);
// A vault can move between implementations. Exercise both directions with
// a counting credential and a zero-counter one, then resume on the creator.
await daemonTest(async(api,origin)=>{
 for(const auth of [software,synced]){
  const opts=await api('passkeys/unlock/options',{});
  await api('passkeys/unlock',{response:await auth.get(opts,origin)});
  assert((await api('session')).authenticated);
  await api('lock',{},204);
 }
},cmd===bun?rust:bun);
await daemonTest(async(api,origin)=>{
 const options=async()=>{
  const opts=await api('passkeys/unlock/options',{});
  assert.equal(opts.timeout,60000);
  assert.equal(opts.userVerification,"required");
  assert.deepEqual(opts.allowCredentials,[
   {id:software.id,type:"public-key",transports:["internal"]},
   {id:synced.id,type:"public-key",transports:["hybrid","internal"]}
  ]);
  return opts;
 };
 const wrong=await software.get(await options(),origin,{origin:'https://other.invalid'});
 await api('passkeys/unlock',{response:wrong},401);
 const noUV=await software.get(await options(),origin,{uv:false});
 assert.equal((await api('passkeys/unlock',{response:noUV},401)).error,'Passkey sign-in could not be verified');
 assert(!(await api('session')).authenticated);
 const response=await software.get(await options(),origin);
 await api('passkeys/unlock',{response});
 assert((await api('session')).authenticated);
 await api('passkeys/unlock',{response},401);
 const encoded='%'+software.id.charCodeAt(0).toString(16)+software.id.slice(1);
 await api('passkeys/'+encoded,undefined,204,'DELETE');
 assert.equal((await api('passkeys')).passkeys.length,1);
});
await daemonTest(async(api,origin)=>{
 const response=await synced.get(await api('passkeys/unlock/options',{}),origin);
 const verifier=randomBytes(32).toString('base64url');
 const challenge=createHash('sha256').update(verifier).digest('base64url');
 const malformed=await api('passkeys/unlock',{response,handoff:{challenge:'short'}},400);
 assert.equal(malformed.error,'handoff.challenge must be 43 characters of base64url');
 const {code}=await api('passkeys/unlock',{response,handoff:{challenge}});
 assert(!(await api('session')).authenticated);
 await api('passkeys/handoff',{code,verifier});
 assert((await api('session')).authenticated);
 await api('passkeys/handoff',{code,verifier},401);
});
await daemonTest(async(api,origin)=>{
 const verifier=randomBytes(32).toString('base64url');
 const challenge=createHash('sha256').update(verifier).digest('base64url');
 const response=await synced.get(await api('passkeys/unlock/options',{}),origin);
 const {code}=await api('passkeys/unlock',{response,handoff:{challenge}});
 const missing=await api('passkeys/handoff',{code},400);
 assert.equal(missing.error,'code and verifier are required');
 const spent=await api('passkeys/handoff',{code,verifier},401);
 assert.equal(spent.error,'This sign-in code is not valid');
 assert(!(await api('session')).authenticated);
});
const next='new synthetic passphrase for rotation';
const change=Bun.spawnSync([cli,'vault','passphrase','--passphrase',next],{env});
assert.equal(change.exitCode,0,change.stderr.toString());
await daemonTest(async(api,origin)=>{
 const sign=async(status=200)=>api('passkeys/unlock',{response:await synced.get(await api('passkeys/unlock/options',{}),origin)},status);
 const stale=await sign(401);
 assert.equal(stale.error,'This passkey was set up before the passphrase changed.');
 assert.match(stale.suggestion,/Unlock with the passphrase once/);
 assert((await api('session')).locked);
 await api('unlock',{passphrase:next});
 await api('logout',{},204);
 await sign();
 const [item]=(await Bun.file(env.AGENTIO_HOME+'/passkeys.json').json()).passkeys;
 const salt=Buffer.from(item.prfSalt,'base64url');
 assert.equal(unwrapPassphrase(item.wrapped,synced.prfOutput(salt),salt),next);
 await api('lock',{},204);
});
await daemonTest(async(api,origin)=>{
 const response=await synced.get(await api('passkeys/unlock/options',{}),origin);
 await api('passkeys/unlock',{response});
 assert((await api('session')).authenticated);
});
let previous=synced.id;
for(const algorithm of ["Ed25519","ML-DSA-44","RSASSA-PKCS1-v1_5"]){
 // Exercise the extra PRF prompt on Rust and single-step enrollment on Bun.
 const auth=new SoftAuthenticator({prfAtCreate:cmd===bun});
 const params=algorithm==="RSASSA-PKCS1-v1_5"
  ? {name:algorithm,modulusLength:2048,publicExponent:new Uint8Array([1,0,1]),hash:"SHA-256"}
  : algorithm;
 const pair=await crypto.subtle.generateKey(params,true,["sign","verify"]);
 async function assertion(opts,origin,breaks={}){
  const response=await auth.get(opts,origin,breaks);
  const signed=Buffer.concat([
   Buffer.from(response.response.authenticatorData,"base64url"),
   createHash("sha256").update(Buffer.from(response.response.clientDataJSON,"base64url")).digest()
  ]);
  response.response.signature=Buffer.from(await crypto.subtle.sign(algorithm,pair.privateKey,signed)).toString("base64url");
  return response;
 }
 await daemonTest(async(api,origin)=>{
  await api('unlock',{passphrase:next});
  const options=await api('passkeys/register/options',{name:algorithm,passphrase:next});
  assert.deepEqual(options.pubKeyCredParams,[-48,-8,-7,-257].map(alg=>({alg,type:"public-key"})));
  const response=await auth.create(options,origin);
  const jwk=await crypto.subtle.exportKey("jwk",pair.publicKey) as JsonWebKey & {pub?:string};
  const key=cbor(new Map<Cbor,Cbor>(algorithm==="Ed25519"
   ? [[1,1],[3,-8],[-1,6],[-2,Buffer.from(jwk.x!,"base64url")]]
   : algorithm==="ML-DSA-44"
   ? [[1,7],[3,-48],[-1,Buffer.from(jwk.pub!,"base64url")]]
   : [[1,3],[3,-257],[-1,Buffer.from(jwk.n!,"base64url")],[-2,Buffer.from(jwk.e!,"base64url")]]));
  const id=Buffer.from(auth.id,'base64url');
  const data=Buffer.concat([
   createHash("sha256").update(options.rp.id).digest(),Buffer.from([0x45,0,0,0,1]),
   Buffer.alloc(16),Buffer.from([0,id.length]),id,key
  ]);
  response.response.attestationObject=cbor(new Map<Cbor,Cbor>([
   ["fmt","none"],["attStmt",new Map()],["authData",data]
  ])).toString('base64url');
  let registered=await api('passkeys/register/verify',{response});
  if(cmd===rust){
   assert.deepEqual(registered.options.allowCredentials.map(k=>k.id),[auth.id]);
   registered=await api('passkeys/register/finish',{response:await assertion(registered.options,origin)});
  }
  assert.equal(registered.passkey.id,auth.id);
 });
 // Exercise the new key on the other runtime with both algorithms present.
 await daemonTest(async(api,origin)=>{
  const options=()=>api('passkeys/unlock/options',{});
  const opts=await options();
  assert.deepEqual(opts.allowCredentials.map(k=>k.id),[previous,auth.id]);
  assert.deepEqual(Object.keys(opts.extensions.prf.evalByCredential),[previous,auth.id]);
  const invalid=await assertion(opts,origin);
  const signature=Buffer.from(invalid.response.signature,"base64url");
  signature[0]^=1;
  invalid.response.signature=signature.toString("base64url");
  await api('passkeys/unlock',{response:invalid},401);
  await api('passkeys/unlock',{response:await assertion(opts,origin)},401);
  await api('passkeys/unlock',{response:await assertion(await options(),origin,{uv:false})},401);
  assert(!(await api('session')).authenticated);
  await api('passkeys/unlock',{response:await assertion(await options(),origin)});
  assert.equal((await api('passkeys')).passkeys.length,2);
  await api('passkeys/'+previous,undefined,204,'DELETE');
  await api('lock',{},204);
  const only=await options();
  assert.deepEqual(only.allowCredentials.map(k=>k.id),[auth.id]);
  await api('passkeys/unlock',{response:await assertion(only,origin)});
 },cmd===bun?rust:bun);
 // Restart on the original daemon and check that the updated counter survives.
 await daemonTest(async(api,origin)=>{
  const options=()=>api('passkeys/unlock/options',{});
  await api('passkeys/unlock',{response:await assertion(await options(),origin,{counter:auth.counter})},401);
  await api('passkeys/unlock',{response:await assertion(await options(),origin)});
  assert((await api('session')).authenticated);
 });
 previous=auth.id;
}
console.log(cmd[0],'passkey enrollment, verification, cross-runtime restart, replay, handoff and passphrase recovery passed');
}
