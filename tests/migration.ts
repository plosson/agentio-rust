import { strict as assert } from "node:assert";
import { createCipheriv, scryptSync, randomBytes } from "node:crypto";
import { hostname, userInfo } from "node:os";
import { mkdtempSync, writeFileSync, existsSync, readFileSync } from "node:fs";
if(!await Bun.file('/.dockerenv').exists())throw Error('Docker only');
const home=mkdtempSync('/tmp/legacy-');
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:'disposable legacy fixture password'};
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
const iv=randomBytes(16),cipher=createCipheriv('aes-256-gcm',key,iv);
const message=JSON.stringify({secrets:{example:{values:{TEST:'migrated'}}}});
const data=Buffer.concat([cipher.update(message),cipher.final()]);
const encoded=JSON.stringify({iv:iv.toString('hex'),tag:cipher.getAuthTag().toString('hex'),data:data.toString('hex')});
writeFileSync(config,'malformed');
writeFileSync(tokens,encoded);
const init=['vault','init'];
const invalid=Bun.spawnSync(['./target/release/agentio',...init],{env,stdin:'ignore'});
assert.notEqual(invalid.exitCode,0);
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
console.log('Legacy migration, backup safety, opt-out and Bun interoperability checks passed');
