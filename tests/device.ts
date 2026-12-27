import {hostname} from "node:os";
import {checkPublicHub} from "./public-hub";
import { strict as assert } from "node:assert";
import { mkdtempSync, statSync } from "node:fs";
import { once } from "node:events";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
if (!await Bun.file('/.dockerenv').exists()) throw Error('Run only in Docker');
const dir=mkdtempSync('/tmp/device-'), cli='./target/release/agentio';
const env={...process.env,HOSTNAME:"ignored-override",HOME:dir,AGENTIO_HOME:dir+'/owner',AGENTIO_PASSPHRASE:'docker fixture password'};
const client={...env,AGENTIO_HOME:dir+'/client'};
function run(...args:string[]){
 const r=Bun.spawnSync([cli,...args],{env});
 assert.equal(r.exitCode,0,r.stderr.toString());
 return r.stdout.toString();
}
run('vault','init','--no-migrate');
run('secrets','profile','add','--profile','private-fixture-profile');
const daemon=spawn(cli,['daemon','start','--host','127.0.0.1','--port','0','--json'],{env:{...env,AGENTIO_PASSPHRASE:''}});
const lines=createInterface({input:daemon.stdout});
const timeout=setTimeout(()=>{daemon.kill();process.exit(1)},90000);
try{
 const {url,locked}=JSON.parse((await once(lines,'line'))[0]);
 assert(locked);
 const metadata=await checkPublicHub(url);
 let cookie='';
 async function call(path:string,body?:object,status=200,headers:Record<string,string>={},method=body?'POST':'GET'){
   const r=await fetch(url+path,{method,body:body?JSON.stringify(body):undefined,headers:{cookie,'content-type':'application/json',...headers}});
   assert.equal(r.status,status,path);
   if(r.headers.has('set-cookie'))cookie=r.headers.get('set-cookie')!.split(';')[0];
   return status===204?null:await r.json()
 }
 for(const endpoint of ['keys','profiles','services','status','usage'])await call('/ui/api/'+endpoint,undefined,401);
 await call('/ui/api/unlock',{passphrase:'wrong'},401);
 await call('/ui/api/unlock',{passphrase:env.AGENTIO_PASSPHRASE});
 assert(cookie);
 assert(!(await call('/health')).locked);
 const services=(await call('/ui/api/services')).services;
 assert.deepEqual(services,metadata);
 assert.equal(services.secrets.addable,true);
 assert.equal(services.whatsapp.session,true);
 const report=await call('/ui/api/status?test=false');
 assert.equal(report.services.secrets[0].status,'skipped');
 assert.equal(report.services.secrets[0].account,'0 secrets');
 const profile='/ui/api/profiles/secrets/private-fixture-profile';
 assert.equal((await call(profile+'/status')).info,'0 secrets');
 await call(profile,{name:'temp'},403,{'sec-fetch-site':'cross-site'},'PATCH');
 await call(profile,{description:' Test ',readOnly:true},200,{},'PATCH');
 for(const description of ["bad\nline","two\tcolumns","😀".repeat(151)]) {
   const rejected=await call(profile,{description,readOnly:false},400,{},'PATCH');
   assert.equal(rejected.code,"INVALID_PARAMS");
 }
 const saved=(await call('/ui/api/profiles')).profiles[0];
 assert.equal(saved.description,'Test');
 assert(saved.readOnly);
 await call(profile,{name:'another'},200,{},'PATCH');
 await call(profile+'/status',undefined,404);
 await call('/ui/api/profiles/secrets/another',{name:'private-fixture-profile'},200,{},'PATCH');
 const testKey=await call('/ui/api/keys',{url,name:'temp',allowedProfiles:['secrets/private-fixture-profile'],readOnly:true},201);
 const keyPath='/ui/api/keys/'+testKey.key.id;
 assert(!testKey.key.secretHash);
 const next=await call(keyPath+'/rotate',{url});
 assert.notEqual(testKey.token,next.token);
 await call(keyPath,undefined,204,{},'DELETE');
 const stored=()=>Bun.file(client.AGENTIO_HOME+'/token').text();
 async function login(approve:boolean,replace:boolean){
   const p=spawn(cli,['login',url,'--json','--scope','profiles:read','--scope','profiles:read'],{env:client});
   const lines=createInterface({input:p.stdout})[Symbol.asyncIterator]();
   const done=once(p,'exit');
   const start=JSON.parse((await lines.next()).value);
   assert.equal(start.event,'code');
   const path='/ui/api/authorize/'+start.userCode;
   const pending=await call(path);
   if(!replace)assert.equal(pending.name,hostname());
   assert.deepEqual(pending.scopes,['profiles:read']);
   assert.equal(!!pending.replaces,replace);
   await call(path,{approve:true,url},403,{'sec-fetch-site':'same-site'});
   const decision=await call(path,{approve,url,readOnly:false,canManageProfiles:true},approve?201:204);
   if(approve){assert(decision.key.readOnly);assert(!decision.key.canManageProfiles);assert(!decision.token);assert(!decision.key.secretHash)}
   const event=JSON.parse((await lines.next()).value);
   assert.equal(event.event,approve?'approved':'denied');
   assert.equal((await done)[0],approve?0:2);
   assert(!JSON.stringify(event).includes('agio1.'));
   await call(path,undefined,404);
 }
 await login(true,false);
 assert.equal(statSync(client.AGENTIO_HOME+'/token').mode&0o777,0o600);
 const old=await stored();
 const headers={authorization:'Bearer '+old.trim()};
 await call('/v1/profiles',undefined,200,headers);
 await login(false,true);
 assert.equal(await stored(),old);
 await login(true,true);
 assert.notEqual(await stored(),old);
 await call('/v1/profiles',undefined,401,headers);
 assert.equal((await call('/ui/api/keys')).keys.length,1);
 const d=await call('/v1/device',{name:'one shot'},201);
 await call('/ui/api/authorize/'+d.userCode,{approve:false},204);
 await call('/v1/device/token',{deviceCode:d.deviceCode});
 await call('/v1/device/token',{deviceCode:d.deviceCode},404);
 const key=(await stored()).trim();
 await call('/v1/profiles/secrets/private-fixture-profile/credentials',{},200,{authorization:'Bearer '+key,'X-Agentio-Command':'secrets list'});
 const firstUse=(await call('/ui/api/keys')).keys[0].lastUsedAt;
 assert(Number.isFinite(Date.parse(firstUse)));
 await call('/v1/profiles',undefined,200,{authorization:'Bearer '+key});
 assert.equal((await call('/ui/api/keys')).keys[0].lastUsedAt,firstUse);
 assert(run('key','list').includes('last used '+firstUse));
 const usage=await call('/ui/api/usage');
 assert.equal(usage.daily[0].service,'secrets');
 assert.equal(usage.profiles[0].group,'secrets/private-fixture-profile');
 assert.equal(usage.commands[0].group,'secrets list');
 assert(usage.machines[0].keyId);
 await call(profile,undefined,204,{},'DELETE');
 assert.equal((await call('/ui/api/profiles')).profiles.length,0);
 await call('/ui/api/lock',{},204);
 assert((await call('/health')).locked);
 for(const endpoint of ['keys','profiles','services','status','usage'])await call('/ui/api/'+endpoint,undefined,401);
 console.log('Device approval, denial, replacement, replay and lock checks passed');
}finally{clearTimeout(timeout);daemon.kill()}
