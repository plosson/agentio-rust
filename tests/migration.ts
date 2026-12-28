import catalog from "../catalog.json";
import { decryptVault } from "../../src/vault/crypto";
import { strict as assert } from "node:assert";
import { createCipheriv, scryptSync, randomBytes } from "node:crypto";
import { hostname, userInfo } from "node:os";
import { mkdirSync, mkdtempSync, writeFileSync, existsSync, readFileSync } from "node:fs";
if(!await Bun.file('/.dockerenv').exists())throw Error('Docker only');
const home=mkdtempSync('/tmp/legacy-');
const env={...process.env,HOME:home,AGENTIO_HOME:home,NODE_ENV:'test',AGENTIO_NO_AUTO_UPDATE:'1',AGENTIO_PASSPHRASE:'disposable legacy fixture password'};
function run(args:string[],reference=false,status=0){
 const command=reference?['bun','../src/index.ts']:['./target/release/agentio'];
 const child=Bun.spawnSync([...command,...args],{env,stdin:'ignore'});
 const out=child.stdout.toString(),err=child.stderr.toString();
 assert.equal(child.exitCode,status,args.join(' ')+' '+err);
 return {out,err}
}
const config=home+'/config.json',tokens=home+'/tokens.enc';
const profiles=JSON.stringify({profiles:{secrets:[{name:'example'}]}});
const machine=hostname()+'-'+userInfo().username+'-agentio-v1';
const key=scryptSync(machine,'agentio-salt',32);
function seal(depth:number,ivBytes=16){
 return sealData({secrets:{example:{values:{TEST:'migrated'},metadata:nested(depth)}}},ivBytes);
}
function sealData(credentials:object,ivBytes:number){
 const iv=randomBytes(ivBytes),cipher=createCipheriv('aes-256-gcm',key,iv);
 const message=JSON.stringify(credentials);
 const data=Buffer.concat([cipher.update(message),cipher.final()]);
 return JSON.stringify({iv:iv.toString('hex'),tag:cipher.getAuthTag().toString('hex'),data:data.toString('hex')});
}
function nested(depth:number){
 return JSON.parse('['.repeat(depth)+'42'+']'.repeat(depth));
}
const encoded=seal(0);
writeFileSync(tokens,encoded);
const init=['vault','init'];
for(const raw of ['malformed','{"profiles":','{"profiles":{},}']){
 writeFileSync(config,raw);
 assert.deepEqual(run(init,false,3),run(init,true,3));
 assert.equal(readFileSync(config,'utf8'),raw);
}
assert(!existsSync(home+'/vault.path'));
assert.equal(readFileSync(tokens,'utf8'),encoded);
writeFileSync(config,profiles);
run([...init,'--no-migrate']);
assert(existsSync(config)&&existsSync(tokens));
assert.equal(JSON.parse(run(['vault','status','--json']).out).profiles,0);
run(['vault','reset','--force']);
const {err}=run(init);
assert(!err.includes('could not be recovered'),err);
assert(!existsSync(config)&&!existsSync(tokens));
assert.equal(readFileSync(config+'.bak','utf8'),profiles);
assert.equal(readFileSync(tokens+'.bak','utf8'),encoded);
for(const bun of [false,true])assert.equal(run(['secrets','get','TEST'],bun).out.trim(),'migrated');
for(const command of ['setup','config']){
 const args=[command,'obsolete'];
 assert.deepEqual(run(args,false,1),run(args,true,1))
}
run(['vault','reset','--force']);
writeFileSync(config,profiles);
writeFileSync(tokens,'unreadable');
assert(run(init).err.includes('could not be recovered'));
assert.equal(readFileSync(tokens+'.bak','utf8'),'unreadable');
assert.equal(run(['profile','list']).out,run(['profile','list'],true).out);
for(const name of ['config.json','tokens.enc']){
 const dir=mkdtempSync('/tmp/legacy-directory-');
 env.HOME=env.AGENTIO_HOME=dir;
 mkdirSync(dir+'/'+name);
 if(name==='tokens.enc') writeFileSync(dir+'/config.json',profiles);
 const status=name==='config.json'?3:1;
 assert.deepEqual(run(init,false,status),run(init,true,status));
 assert(!existsSync(dir+'/vault.path'));
 assert(!existsSync(dir+'/config.json.bak'));
}
// The encrypted payload and the profile config may independently contain
// provider metadata exceeding serde_json's default depth.
for(const reference of [true,false]){
 // Vault root, credentials, service and profile add four levels.
 const dir=mkdtempSync('/tmp/legacy-deep-');
 env.HOME=env.AGENTIO_HOME=dir;
 const original=JSON.stringify({...JSON.parse(profiles),metadata:nested(508)});
 const sealed=seal(508);
 writeFileSync(dir+'/config.json',original);
 writeFileSync(dir+'/tokens.enc',sealed);
 assert(!run(init,reference).err.includes('could not be recovered'));
 assert.equal(readFileSync(dir+'/config.json.bak','utf8'),original);
 assert.equal(readFileSync(dir+'/tokens.enc.bak','utf8'),sealed);
 for(const bun of [false,true]) assert.equal(run(['secrets','get','TEST'],bun).out.trim(),'migrated');
 const check=Bun.spawnSync(['bun','-e',`import {loadVault} from "../src/vault/vault";
   const v=await loadVault();
   console.log(JSON.stringify([v.config.metadata,v.credentials.secrets.example.metadata]));`],{env});
 assert.equal(check.exitCode,0,check.stderr.toString());
 assert.deepEqual(JSON.parse(check.stdout.toString()),[nested(508),nested(508)]);
}
for(const [configDepth,tokenDepth] of [[0,509],[0,550],[511,0],[550,0]]){
 const dir=mkdtempSync('/tmp/legacy-limit-');
 env.HOME=env.AGENTIO_HOME=dir;
 const sealed=seal(tokenDepth);
 const original=JSON.stringify({...JSON.parse(profiles),metadata:nested(configDepth)});
 writeFileSync(dir+'/config.json',original);
 writeFileSync(dir+'/tokens.enc',sealed);
 assert.match(run(init,false,1).err,/nesting limit/);
 assert.equal(readFileSync(dir+'/tokens.enc','utf8'),sealed);
 assert.equal(readFileSync(dir+'/config.json','utf8'),original);
 for(const file of ['vault.path','vault.enc','config.json.bak','tokens.enc.bak']) assert(!existsSync(dir+'/'+file));
}
// Compare complete first-run output and the decrypted vault, then read
// each migrated profile with both executables in separate processes.
const empty=JSON.stringify({profiles:{},preferences:{theme:"dark"}});
assert.equal(catalog.services.length,33);
const allConfig={profiles:Object.fromEntries(catalog.services.map(service=>
 [service,[{name:"example",readOnly:true,description:"Migrated "+service}]]))};
const allCredentials=Object.fromEntries(catalog.services.map(service=>
 [service,{example:{service,values:{TEST:"migrated"},metadata:{nested:[true,null,42]}}}]));
const damaged = JSON.parse(seal(0,12));
damaged.tag = (damaged.tag.startsWith("0") ? "1" : "0") + damaged.tag.slice(1);
const samples=[
 {name:"iv-16-all",config:JSON.stringify(allConfig),tokens:sealData(allCredentials,16)},
 {name:"empty",config:empty,tokens:null},
 {name:"no-tokens",config:profiles,tokens:null},
 {name:"unreadable",config:profiles,tokens:"invalid"},
 {name:"damaged",config:profiles,tokens:JSON.stringify(damaged)},
 ...[16,12].map(length=>({name:"iv-"+length,config:profiles,tokens:seal(0,length)})),
];
for(const sample of samples){
 const results=[];
 for(const reference of [true,false]){
  const dir=mkdtempSync('/tmp/legacy-first-');
  env.HOME=env.AGENTIO_HOME=dir;
  writeFileSync(dir+'/config.json',sample.config);
  if(sample.tokens!==null)writeFileSync(dir+'/tokens.enc',sample.tokens);
  const {out,err}=run([...init,'--path',dir+'/storage/'],reference);
  const path=readFileSync(dir+'/vault.path','utf8').trim();
  assert.equal(path,dir+'/storage/agentio.vault');
  const data=JSON.parse(await decryptVault(readFileSync(path,'utf8'),env.AGENTIO_PASSPHRASE));
  assert.deepEqual(data.config,JSON.parse(sample.config));
  assert.equal(readFileSync(dir+'/config.json.bak','utf8'),sample.config);
  if(sample.tokens===null)assert(!existsSync(dir+'/tokens.enc.bak'));
  else assert.equal(readFileSync(dir+'/tokens.enc.bak','utf8'),sample.tokens);
  assert(!existsSync(dir+'/config.json')&&!existsSync(dir+'/tokens.enc'));
  if(sample.name==="iv-16-all")assert.deepEqual(data.credentials,allCredentials);
  const listed=run(['profile','list'],true);
  assert.deepEqual(run(['profile','list']),listed);
  results.push({out:out.replaceAll(dir,'HOME'),err:err.replaceAll(dir,'HOME'),data,listed});
  if(data.credentials.secrets){
   for(const bun of [false,true])assert.equal(run(['secrets','get','TEST'],bun).out.trim(),'migrated');
  }
 }
 assert.deepEqual(results[1],results[0],sample.name);
 const recovered=sample.name.startsWith("iv-");
 assert.equal(results[0].err.includes("could not be recovered"),!recovered);
 assert.equal(!!results[0].data.credentials.secrets,recovered);
}
console.log(samples.length,"first-run migration comparisons and cross-client reads passed");
console.log('Legacy migration, backup safety, opt-out and Bun interoperability checks passed');
