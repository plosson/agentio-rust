import assert from 'node:assert/strict';
import { rmSync, copyFileSync, readFileSync, existsSync, mkdtempSync, mkdirSync, writeFileSync } from 'node:fs';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { spawn } from 'node:child_process';
assert(existsSync('/.dockerenv'));
const home = mkdtempSync('/tmp/renew-');
Object.assign(process.env, {
  HOME:home, AGENTIO_HOME:home+'/config', AGENTIO_PASSPHRASE:'disposable renewal fixture',
  AGENTIO_NO_AUTO_UPDATE:'1', NODE_ENV:'test',
});
const rust='./target/release/agentio';
function run(args:string[],reference=false,token='') {
  const cmd=reference?['bun','../src/index.ts']:[rust];
  const env=token?{...process.env, AGENTIO_HOME:home+'/client',AGENTIO_TOKEN:token}:process.env;
  const r=Bun.spawnSync([...cmd,...args],{env,stdin:'ignore',timeout:10000});
  return {status:r.exitCode,out:r.stdout.toString(),err:r.stderr.toString()};
}
function ok(...args:string[]) {
  const r=run(args);
  assert.equal(r.status,0,r.err);
  return r.out.trim();
}
ok('vault','init','--no-migrate');
const {updateVault,loadVault,clearVaultCache}=await import('../../src/vault/vault');
// Direct selection preserves the imported identity like bulk renewal.
for(const names of [[42],[false],[undefined],[null],[42,"42"],[null,undefined,"last"]]){
  await updateVault(v=>{v.config.profiles.notes=names.map(name=>({name}))});
  const args=["profile","reauth","notes"];
  assert.deepEqual(run(args),run(args,true));
}
// Bulk renewal runs on the owner machine. A missing credential for a
// service without a renewal hook should give setup instructions and continue.
await updateVault(v=>{v.config.profiles.notes=[{name:'missing'}]});
const bulk=['reauth','--all'];
const reference=run(bulk,true);
assert.match(reference.err,/Skipping notes/);
assert.deepEqual(run(bulk),reference);
// In a pipe Bun uses the checked defaults. A terminal collects the complete
// selection before dispatching any profile's renewal hook.
await updateVault(v=>{v.config.profiles.notes.push({name:'second'})});
assert.deepEqual(run(['reauth']),run(['reauth'],true));
for(const binary of ['bun ../src/index.ts',rust]){
  await updateVault(v=>{v.config.profiles.notes=[{name:'missing'},{name:'second'},{name:'third'}]});
  const term=Bun.spawn(['script','-qec',binary+' reauth','/dev/null'],{
    env:{...process.env,TERM:'xterm'},stdin:'pipe',stdout:'pipe',stderr:'pipe',timeout:12000});
  let transcript='',sent=false;
  try{
    const decoder=new TextDecoder();
    for await(const part of term.stdout){
      transcript+=decoder.decode(part,{stream:true});
      if(!sent && transcript.includes('Select profiles to re-authenticate:')){
        assert(!transcript.includes('Skipping notes'));
        sent=true;
        await Bun.sleep(125);
        term.stdin.write(' ');
        term.stdin.flush();
        // A second writer removes a selected profile before confirmation.
        // Notes has no renewal hook, so both selected rows give setup help.
        await updateVault(v=>{v.config.profiles.notes.splice(1,1)});
        await Bun.sleep(100);
        term.stdin.write('\r');
        term.stdin.flush();
      }
    }
    assert.equal(await term.exited,0,transcript);
    assert(sent);
    assert.match(transcript,/notes \/ missing \(no credentials\)/);
    assert.match(transcript,/Skipping notes \/ second/);
    assert.match(transcript,/Skipping notes \/ third/);
    assert.doesNotMatch(transcript,/Failed to reauth/);
    assert.doesNotMatch(transcript,/Skipping notes \/ missing/);
    clearVaultCache();
    assert.deepEqual((await loadVault()).config.profiles.notes,[{name:'missing'},{name:'third'}]);
  }finally{term.kill()}
}
console.log('Interactive renewal selection and nonterminal defaults matched Bun');
// The status report already selected these names, including legacy empty
// names. Neither a fresh selection nor a default may replace a chosen row.
await updateVault(v=>{v.config.profiles.notes=[{name:''},{name:'named'}]});
const skipped=run(bulk,true);
assert.match(skipped.err,/Skipping notes \/ :/);
assert.match(skipped.err,/Skipping notes \/ named:/);
assert.deepEqual(run(bulk),skipped);
let comparisons=3;
// Malformed names in an imported vault must not abort later renewals.
for(const service of ['notes','falco','revolut']){
  await updateVault(v=>{
    v.config.profiles={[service]:[{}, {name:null}, {name:42}, {name:false}, {name:['a']}, {name:{}}, {name:'last'}]};
  });
  const path=home+'/config/vault.enc',before=readFileSync(path);
  for(const args of [bulk,['reauth']]){
    const expected=run(args,true);
    assert.equal(expected.status,0,expected.err);
    assert(expected.err.includes(service+' / last:'),expected.err);
    assert.deepEqual(run(args),expected);
    assert(readFileSync(path).equals(before));
    comparisons++;
  }
}
const creds={
  claude:{key:{kind:'apiKey'},setup:{kind:'setupToken'}},
  chatgpt:{key:{kind:'apiKey'}}, notes:{demo:{}}, kite:{demo:{}},
  revolut:{demo:{},missing:null}, falco:{missing:null}, spotify:{demo:{}}, dropbox:{demo:{}},
};
await updateVault(v=>{
  for(const [service,profiles] of Object.entries(creds)){
    v.config.profiles[service]=Object.keys(profiles).map(name=>({name}));
    v.credentials[service]=Object.fromEntries(Object.entries(profiles).filter(([,c])=>c!==null));
  }
});

function compare(s:string,token=''){
  const args=['profile','reauth',...s.split(' '),'--no-browser'];
  const actual=run(args,false,token), expected=run(args,true,token);
  assert.deepEqual(actual,expected,s+' '+JSON.stringify({actual,expected}));
  comparisons++;
}
compare('unknown');
compare('rss');
compare('notes ');
compare('claude ');
compare('gmail ');
for(const [service,profiles] of Object.entries(creds))
  for(const name of Object.keys(profiles))compare(service+' '+name);
const plugins=home+'/plugins';
mkdirSync(plugins);
process.env.AGENTIO_PLUGIN_PATHS=plugins;
writeFileSync(plugins+'/renewable.ts',`
import {existsSync,writeFileSync} from "node:fs";
export default {
  apiVersion:1,id:"renewable",displayName:"Renewable",description:"Renewal fixture",
  profile:{
    async setup(){return {credentials:{},suggestedProfileName:"demo"}},
    async validate(){return {valid:true}},    async reauthenticate(c,p,ctx){
      if(typeof p!=="string")return {};
      if(p==="ask")return {key:await ctx.ask({kind:"secret",label:"Token",default:"unused"})};
      if(p==="switch"){
        writeFileSync(process.env.AGENTIO_HOME+"/vault.path",process.env.HOME+"/other.vault");
      }
      if(p==="next")writeFileSync(process.env.HOME+"/unexpected","1");
      if(p==="race"||p.startsWith("pending-")){
        writeFileSync(process.env.HOME+"/waiting","1");
        while(!existsSync(process.env.HOME+"/resume"))await Bun.sleep(20);
      }
      // Keep the mock secret distinct from words in hub diagnostics.
      return {wasMissing:c===null, old:c?.value, name:p, privateKey:"fixture-replacement-key"};
    },
    refresh:{secretFields:["privateKey"],applies:()=>true,isStale:()=>true,
      async run(){throw Error("Refresh must not run during renewal")}}
  },
  commands:[{path:"show",description:"Show",examples:["agentio renewable show"],async run(){return {}}}]
}`);
const meta={name:'remote',readOnly:true,description:'keep this'};
await updateVault(v=>{
  v.config.profiles.renewable=[meta,{name:'missing'},{name:'race'}];
  v.credentials.renewable={remote:{value:'initial',privateKey:'old'},race:{value:'initial'}};
});
ok('profile','reauth','renewable','missing','--no-browser');
async function snapshot(){
  clearVaultCache();
  return loadVault();
}
assert.deepEqual((await snapshot()).credentials.renewable.missing,{wasMissing:true,name:'missing',privateKey:'fixture-replacement-key'});
// The local token store presents absent grants as null, but empty
// objects and arrays are stored credentials. Compare the saved hook result.
for(const value of [false,0,"",{},[],true,"legacy"]){
  const args=['profile','reauth','renewable','missing','--no-browser'];
  async function renew(reference:boolean){
    await updateVault(v=>{v.credentials.renewable.missing=value});
    const result=run(args,reference);
    assert.equal(result.status,0,result.err);
    return (await snapshot()).credentials.renewable.missing;
  }
  const expected=await renew(true);
  assert.equal(expected.wasMissing,!value);
  assert.deepEqual(await renew(false),expected);
  comparisons++;
}
// A replacement inherits the owner's current permissions, even if a
// legacy entry did not use a boolean. Unrelated metadata stays intact.
for(const readOnly of [1,"false",0,null,false,true]){
  async function replace(reference:boolean){
    await updateVault(v=>{
      const profile=v.config.profiles.renewable.find(p=>p.name==="missing");
      Object.assign(profile,{readOnly,description:"preserved",extra:123});
    });
    const result=run(["profile","reauth","renewable","missing","--no-browser"],reference);
    assert.equal(result.status,0,result.err);
    return (await snapshot()).config.profiles.renewable.find(p=>p.name==="missing");
  }
  const expected=await replace(true);
  assert.deepEqual(await replace(false),expected);
  comparisons++;
}
// Pause inside the hook and let a second writer update the same vault.
async function duringRenewal(edit,expectedError?:RegExp,profile="race",token="",reference=false){
  for(const name of ['waiting','resume'])rmSync(home+'/'+name,{force:true});
  const env=token?{...process.env,AGENTIO_HOME:home+"/client",AGENTIO_TOKEN:token}:process.env;
  const command=reference?["bun","../src/index.ts"]:[rust];
  const race=Bun.spawn([...command,"profile","reauth","renewable",profile,"--no-browser"],{env,stderr:"pipe",timeout:15000});
  try {
    for(let i=0;i<200 && !existsSync(home+'/waiting');i++)await Bun.sleep(25);
    if(!existsSync(home+'/waiting')){race.kill();throw Error(await new Response(race.stderr).text())}
    await updateVault(edit);
  }finally{writeFileSync(home+'/resume','1')}
  const code=await race.exited;
  const message=await new Response(race.stderr).text();
  if(expectedError){
    assert.notEqual(code,0);
    assert.match(message,expectedError);
  }else assert.equal(code,0,message);
  return snapshot();
}
const changed=/Profile changed during sign-in/;
const concurrent=await duringRenewal(v=>{v.credentials.renewable.race={value:'concurrent'}},changed);
assert.deepEqual(concurrent.credentials.renewable.race,{value:'concurrent'});
await updateVault(v=>{v.credentials.renewable.race=false});
const absent=await duringRenewal(v=>{v.credentials.renewable.race=0},changed);
assert.equal(absent.credentials.renewable.race,0);
const edited=await duringRenewal(v=>{
  const profile=v.config.profiles.renewable.find(p=>p.name==='race');
  profile.readOnly=true;
  profile.description='edited during sign-in';
});
assert.deepEqual(edited.config.profiles.renewable.find(p=>p.name==='race'),
  {name:'race',readOnly:true,description:'edited during sign-in'});
assert.equal(edited.credentials.renewable.race.wasMissing,true);
const deleted=await duringRenewal(v=>{
  v.config.profiles.renewable=v.config.profiles.renewable.filter(p=>p.name!=='race');
  delete v.credentials.renewable.race;
},/Profile "race" no longer exists/);
assert(!deleted.config.profiles.renewable.some(p=>p.name==='race'));
assert(!('race' in deleted.credentials.renewable));
await updateVault(v=>{
  for(const name of ["pending-bun","pending-rust"]){
    v.config.profiles.renewable.push({name});
    v.credentials.renewable[name]={value:"before"};
  }
});
const hub=spawn(rust,['daemon','start','--host','127.0.0.1','--port','0','--json'],{
  env:{...process.env,AGENTIO_KEEPALIVE_HOURS:'0'}
});
const lines=createInterface({input:hub.stdout});
const timer=setTimeout(()=>hub.kill(),60000);
try{
  const {url}=JSON.parse((await once(lines,'line'))[0]);
  const reader=ok('key','create','reader','--profiles','notes/demo','--url',url);
  compare('notes demo',reader);
  const manager=ok('key','create','manager','--profiles','renewable/remote,renewable/pending-rust,renewable/pending-bun,notes/demo','--url',url,'--can-manage-profiles');
  compare('notes demo',manager);
  for(const args of [['reauth','--all'],['key','list'],['usage'],['vault','init']]){
    const expected=run(args,true,manager);
    assert.match(expected.err,/not available in remote mode/);
    assert.deepEqual(run(args,false,manager),expected);
    comparisons++;
  }
  const result=run(['profile','reauth','renewable','remote','--no-browser'],false,manager);
  assert.equal(result.status,0,result.err);
  assert.equal(result.err.trim(),'Stored on the vault hub at '+url);
  const v=await snapshot();
  assert.deepEqual(v.config.profiles.renewable[0],meta);
  assert.deepEqual(v.credentials.renewable.remote,{wasMissing:false,old:'initial',name:'remote',privateKey:'fixture-replacement-key'});
  // Run both clients against the actual hub, changing the owner metadata
  // after the credential read but before the replacement PUT.
  for(const reference of [true,false]){
    const name=reference?"pending-bun":"pending-rust";
    const saved=await duringRenewal(v=>{
      const entry=v.config.profiles.renewable.find(p=>p.name===name);
      Object.assign(entry,{description:"owner edit",readOnly:1,extra:"keep"});
    },undefined,name,manager,reference);
    assert.deepEqual(saved.config.profiles.renewable.find(p=>p.name===name),
      {name,description:"owner edit",readOnly:true,extra:"keep"});
    assert.equal(saved.credentials.renewable[name].old,"before");
    const gone=await duringRenewal(v=>{
      v.config.profiles.renewable=v.config.profiles.renewable.filter(p=>p.name!==name);
      delete v.credentials.renewable[name];
    },/no longer exists for renewable/,name,manager,reference);
    assert(!gone.config.profiles.renewable.some(p=>p.name===name));
    assert(!Object.hasOwn(gone.credentials.renewable,name));
  }
  comparisons+=2;
}finally{
  clearTimeout(timer);
  hub.kill();
}
// A legacy entry can have a name that the profile store no longer accepts.
await updateVault(v=>{
  v.config.profiles.renewable=[{name:'bad/name'}];
  v.credentials.renewable={'bad/name':{value:'unchanged'}};
});
compare('renewable bad/name');
assert.deepEqual((await snapshot()).credentials.renewable['bad/name'],{value:'unchanged'});

// Invalid imported names must reach the exact hook, fail the save, and
// leave subsequent selections and the owner's permissions intact.
for(const flags of [bulk,['reauth']]){
  async function mixed(reference:boolean){
    await updateVault(v=>{
      v.config.profiles={renewable:[{name:''},{name:'ok',readOnly:true,description:'keep'},{name:'bad/name'}]};
      v.credentials={};
    });
    const output=run(flags,reference);
    const {config,credentials}=await snapshot();
    return {output,profiles:config.profiles.renewable,grants:credentials.renewable};
  }
  const expected=await mixed(true);
  assert.match(expected.output.err,/Invalid profile name ""/);
  assert.match(expected.output.err,/Invalid profile name "bad\/name"/);
  assert.deepEqual(expected.grants,{ok:{wasMissing:true,name:'ok',privateKey:'fixture-replacement-key'}});
  assert.deepEqual(await mixed(false),expected);
  comparisons++;
}

// A numeric name and its text share a credential key. Only the string
// profile may publish a renewal, and it should still see a missing grant.
async function aliases(reference:boolean){
  await updateVault(v=>{
    v.config.profiles={renewable:[{name:42},{name:'42'},{},{name:null},{name:false},{name:[]},{name:{}}]};
    v.credentials={};
  });
  const output=run(bulk,reference);
  const {config,credentials}=await snapshot();
  return {output,profiles:config.profiles.renewable,grants:credentials.renewable};
}
const aliasResult=await aliases(true);
assert.match(aliasResult.output.err,/Failed to reauth renewable \/ 42: profileName.trim/);
assert.deepEqual(aliasResult.grants,{'42':{wasMissing:true,name:'42',privateKey:'fixture-replacement-key'}});
assert.deepEqual(await aliases(false),aliasResult);
comparisons++;

// EOF during bulk renewal must stop before the next hook can run.
await updateVault(v=>{
  v.config.profiles={renewable:[{name:'ask'},{name:'next'}]};
  v.credentials={};
});
for(const reference of [true,false]){
  const path=home+'/config/vault.enc',before=readFileSync(path);
  const closed=run(bulk,reference);
  assert.equal(closed.status,0,closed.err);
  assert.match(closed.err+closed.out,/Token/);
  assert.doesNotMatch(closed.err+closed.out,/Failed to reauth|Done\./);
  assert(!existsSync(home+'/unexpected'));
  assert(readFileSync(path).equals(before));
}
comparisons++;

// Both vaults contain the same missing profiles. A switch in the first
// hook must also prevent the second hook from starting against the copy.
await updateVault(v=>{
  v.config.profiles={renewable:[{name:'switch'},{name:'next'}]};
  v.credentials={};
});
const original=readFileSync(home+'/config/vault.path','utf8').trim();
const other=home+'/other.vault';
copyFileSync(original,other);
const before=readFileSync(original);
const switched=run(bulk);
assert.equal(switched.status,0,switched.err);
assert.match(switched.err,/Failed to reauth renewable \/ switch: Profile changed during sign-in/);
assert.match(switched.err,/Failed to reauth renewable \/ next: Vault changed during profile check/);
assert(!existsSync(home+'/unexpected'));
for(const path of [original,other])assert(readFileSync(path).equals(before));
console.log(comparisons+' Bun renewal comparisons, credential replacement, metadata and concurrent update checks passed');
