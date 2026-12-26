import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, mkdirSync, rmSync, statSync, writeFileSync, readFileSync } from "node:fs";
import { encryptVault, decryptVault } from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home = mkdtempSync("/tmp/vault-cli-");
const roots = [home+"/bun", home+"/rust"];
const password = "synthetic vault passphrase";
const changed = "replacement fixture password";
const key = "aB01".repeat(16);
const binary = "./target/release/agentio";
const text = (path:string) => existsSync(path) ? readFileSync(path,"utf8") : null;
const file = (root:string,name:string) => root+"/config/"+name;
const pointer = (root:string) => text(file(root,"vault.path"))?.trim();
for (const root of roots) mkdirSync(root+"/config",{recursive:true});
type Options = { input?:string|Buffer, pw?:string, env?:Record<string,string>, stable?:boolean };
let count=0, failures=0;
function run(index:number,args:string[],options:Options={}) {
  const root=roots[index];
  const env = {...process.env,HOME:root,AGENTIO_HOME:root+"/config",NODE_ENV:"test",
    AGENTIO_PASSPHRASE:options.pw??password,AGENTIO_NO_AUTO_UPDATE:"1",...options.env};
  const command = index ? [binary] : ["bun","../src/index.ts"];
  const before=pointer(root);
  const bytes=before && text(before);
  const child=Bun.spawnSync([...command,...args.map(a=>a.replaceAll("@root",root))],
    {env,stdin:options.input?Buffer.from(options.input):"ignore",timeout:15000});
  const norm=(value:string)=>value.replaceAll(root,"@root");
  const out=norm(child.stdout.toString()),err=norm(child.stderr.toString());
  assert(child.exitCode!==null && ![password,changed].some(p=>out.includes(p)||err.includes(p)));
  const after=pointer(root);
  if(options.stable||child.exitCode!==0){
    assert.equal(before,after);
    if(before)assert.ok(bytes===text(before),"vault unexpectedly rewritten");
  }
  for(const path of [after,file(root,"vault.path"),file(root,"vault.passphrase")]){
    if(path&&existsSync(path))assert.equal(statSync(path).mode & 0o777,0o600);
  }
  return {status:child.exitCode,out,err,path:norm(after??""),saved:text(file(root,"vault.passphrase"))};
}
function check(args:string[],options:Options={}){
  const bun=run(0,["vault",...args],options),rust=run(1,["vault",...args],options);
  count++;
  try {assert.deepEqual(rust,bun)} catch(e){
    failures++;
    console.error(count,args[0],(e as Error).message.replaceAll(password,"[hidden]").replaceAll(changed,"[hidden]").slice(0,650));
  }
  return rust;
}
for(const args of [["status"],["status","--json"],["passphrase"],["export","--all"],["export","--key","bad"],["clear"],["clear","--force"],["reset"],["set","./missing"],["init","--path","relative"],["init","--passphrase","weak"],["init","--passphrase-stdin"],["init","--passphrase-stdin","--passphrase","ignored"]])check(args);
check(["init"],{pw:""});
for(const root of roots)writeFileSync(file(root,"passkeys.json"),"old");
check(["init","--path","@root/custom/","--passphrase-stdin"],{input:" "+password+"\r\n"});
for(const root of roots)assert(!existsSync(file(root,"passkeys.json")));
check(["init"]);
check(["status","--json"],{pw:""});
check(["status"],{pw:"incorrect"});
check(["status","--json"],{pw:"incorrect"});
check(["passphrase"],{pw:"incorrect"});
check(["set","@root/custom","--passphrase","incorrect"]);
check(["set","@root/custom/../custom"]);
check(["set","@root/custom/agentio.vault"],{pw:""});
check(["passphrase","--passphrase","short"]);
check(["passphrase","--passphrase-stdin"],{input:changed+"\n"});
check(["status","--json"],{pw:""});
check(["status","--json"]);
for(const root of roots){
  const path=pointer(root)!;
  const data=JSON.parse(await decryptVault(text(path)!,changed));
  assert.equal(data.version,1);
  writeFileSync(root+"/other",await encryptVault(JSON.stringify({
    version:1,config:{profiles:{secrets:["alpha",{name:"beta",readOnly:true}]},extra:"preserved"},
    credentials:{secrets:{alpha:{values:{A:"sample"}},beta:{values:{}}}}
  }),password),{mode:0o600});
}
// Selecting a vault proves the passphrase. Commands opening the selected
// file must still enforce the version and leave unsupported data intact.
for(const version of [2,"1",undefined]){
  const encoded=await encryptVault(JSON.stringify({version,config:{profiles:{secrets:["demo"]}},credentials:{}}),password);
  for(const root of roots)writeFileSync(root+"/future",encoded,{mode:0o600});
  check(["set","@root/future","--passphrase","incorrect"]);
  check(["set","@root/future"]);
  check(["status","--json"],{pw:""});
  check(["passphrase","--passphrase",changed]);
  check(["export","--all","--key",key]);
  for(const root of roots)assert.equal(text(root+"/future"),encoded);
  check(["set","@root/custom","--passphrase",changed]);
}
const nullExport=await encryptVault("null",key);
check(["import","--key",key],{env:{AGENTIO_CONFIG:nullExport},stable:true});
for(const root of roots){
  const nested=root+"/nested/agentio.vault";
  mkdirSync(nested,{recursive:true});
}
check(["set","@root/nested"]);
check(["set","@root/other"]);
check(["set","@root/custom","--passphrase-stdin"],{input:"wrong\n"});
check(["status","--json"]);
check(["export","--file","@root/export","--all","--key",key]);
for(const root of roots){
  assert.equal(statSync(root+"/export").mode&0o777,0o600);
  const {config}=JSON.parse(await decryptVault(text(root+"/export")!,key));
  assert.deepEqual(Object.keys(config),["profiles"]);
  assert.equal(config.profiles.secrets.length,2);
}
check(["import","@root/export","--key",key,"--merge"],{stable:true});
check(["import","@root/export","--key",key],{stable:true});
check(["import","@root/export","--key","1".repeat(64)]);
const additional = {version:1,config:{profiles:{secrets:[{name:"beta"},"gamma"]}},
  credentials:{secrets:{beta:{values:{A:"new"}},gamma:{values:{C:"third"}}}}};
const incoming = {AGENTIO_KEY:key,AGENTIO_CONFIG:await encryptVault(JSON.stringify(additional),key)};
for(const root of roots){
  const current=JSON.parse(await decryptVault(text(root+"/other")!,password));
  current.config.apiKeys=[{allowedProfiles:["secrets/alpha","secrets/beta"]},{allowedProfiles:"*"}];
  writeFileSync(root+"/other",await encryptVault(JSON.stringify(current),password));
}
check(["import","--merge"],{env:incoming});
for(const root of roots){
  const current=JSON.parse(await decryptVault(text(root+"/other")!,password));
  assert.equal(current.config.profiles.secrets.length,3);
  assert.equal(current.config.profiles.secrets[1].readOnly,true);
  assert.deepEqual(current.credentials.secrets.beta.values,{});
  assert.equal(current.credentials.secrets.gamma.values.C,"third");
}
check(["import"],{env:incoming});
for(const root of roots){
  const current=JSON.parse(await decryptVault(text(root+"/other")!,password));
  assert.deepEqual(current.config.profiles,additional.config.profiles);
  assert.equal(current.config.extra,"preserved");
  assert.deepEqual(current.config.apiKeys,[{allowedProfiles:["secrets/beta"]},{allowedProfiles:"*"}]);
  assert.deepEqual(current.credentials,additional.credentials);
}
check(["clear"],{input:"no\n",stable:true});
check(["clear"],{input:"yes\n"});
check(["clear","--force"],{stable:true});
check(["status","--json"]);
for(const root of roots){
  writeFileSync(file(root,"vault.passphrase"),"obsolete",{mode:0o600});
}
check(["status","--json"],{pw:""});
check(["passphrase"],{pw:""});
for(const root of roots){
  writeFileSync(root+"/other","invalid");
}
check(["status","--json"]);
check(["set","@root/other"]);
check(["passphrase"]);
for(const contents of ["not-json",JSON.stringify({version:55})]){
  const payload=await encryptVault(contents,password);
  for(const root of roots)writeFileSync(root+"/other",payload);
  check(["status","--json"]);
  check(["passphrase"]);
}
for(const root of roots)rmSync(root+"/other");
check(["status","--json"]);
check(["passphrase"]);
const env={AGENTIO_KEY:key,AGENTIO_CONFIG:text(roots[0]+"/export")!};
check(["import"],{env});
check(["status","--json"]);
for(const root of roots) {
  for(const name of ["config.json.bak","tokens.enc.bak","passkeys.json","usage.db","usage.db-wal","usage.db-shm","keep"])writeFileSync(file(root,name),"fixture");
}
check(["reset"],{input:"y\n",stable:true});
check(["reset","--force"]);
for(const root of roots){
  assert(existsSync(root+"/custom/agentio.vault"));
  assert(existsSync(file(root,"keep")));
  for(const name of ["vault.enc","vault.path","vault.passphrase","config.json.bak","tokens.enc.bak","passkeys.json","usage.db","usage.db-wal","usage.db-shm"])assert(!existsSync(file(root,name)),name);
}
check(["reset","--force"]);
check(["status","--json"]);
// JavaScript treats a BOM as outer whitespace and U+0085 as part of the
// passphrase. Check the stored value and re-open each vault using Bun.
for(const [input,expected] of [
  ["\uFEFF  "+password+" \uFEFF\n",password],
  ["\u0085"+password+"\u0085","\u0085"+password+"\u0085"],
  [Buffer.concat([Buffer.from(password),Buffer.from([0xff])]),password+"\uFFFD"],
  ["\uFEFF\n",null],
  ["\uFEFF123456789012345",null],
  ["\u0085123456789012345","\u0085123456789012345"],
] as const){
  const result=check(["init","--no-migrate","--passphrase-stdin"],{input});
  assert.equal(result.status===0,expected!==null);
  if(expected!==null){
    for(const root of roots){
      const vault=JSON.parse(await decryptVault(text(pointer(root)!)!,expected));
      assert.equal(vault.version,1);
    }
  }
  check(["reset","--force"]);
}
for(const value of ["\uFEFF123456789012345","\u0085123456789012345","\uFEFF"+password+"\uFEFF"]){
  const result=check(["init","--no-migrate","--passphrase",value]);
  if(result.status===0)assert.equal(result.saved,value);
  check(["reset","--force"]);
}
rmSync(home,{force:true,recursive:true});
assert.equal(failures,0);
console.log("Matched "+count+" vault CLI and persistence cases against Bun");
