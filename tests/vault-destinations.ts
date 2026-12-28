import { strict as assert } from "node:assert";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { encryptVault, decryptVault } from "../../src/vault/crypto";

assert(existsSync("/.dockerenv"));
const phrase = "disposable destination fixture", key = "bc".repeat(32);
const payload = JSON.stringify({version:1,config:{profiles:{secrets:["demo"]}},credentials:{secrets:{demo:{values:{}}}}});
const encrypted = await encryptVault(payload,phrase);
const rust = resolve("target/release/agentio");
const failures:string[] = [];
let checks = 0;
function fixture(test:(home:string,run:(...args:string[])=>ReturnType<typeof Bun.spawnSync>)=>void) {
  const root = mkdtempSync("/tmp/vault-dest-"), home = root+"/config";
  mkdirSync(home);
  symlinkSync(home,root+"/alias");
  const env = {...process.env,HOME:root,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_KEY:key,
    AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  try {
    test(home,(...args)=>Bun.spawnSync([rust,"vault",...args],{env,cwd:root,stdin:"ignore",timeout:12000}));
  } finally { rmSync(root,{recursive:true,force:true}); }
}
function rejected(child:ReturnType<typeof Bun.spawnSync>,label:string) {
  checks++;
  if (child.exitCode!==1 || !child.stderr.toString().includes("INVALID_PARAMS") || child.stdout.toString().includes("AGENTIO_KEY=")) {
    failures.push(label);
    return false;
  }
  return true;
}
for (const name of ["vault.path","vault.passphrase","passkeys.json","usage.db","usage.db-wal","usage.db-shm","usage.db-journal",
                    "tokens.enc","daemon.json","update-check.json","update.lock","notes.enc ","notes.enc\uFEFF"]) {
  fixture((home,run)=>{
    const legacy = '{"profiles":{}}';
    writeFileSync(home+"/config.json",legacy);
    const child = run("init","--path",home+"/../alias/"+name);
    if (!rejected(child,"init "+name)) return;
    assert.equal(readFileSync(home+"/config.json","utf8"),legacy);
    for(const file of ["vault.path","vault.passphrase","vault.enc","config.json.bak",name]) assert(!existsSync(home+"/"+file));
  });
}
for (const name of ["vault.passphrase","passkeys.json","usage.db","notes.enc "]) {
  fixture((home,run)=>{
    writeFileSync(home+"/"+name,encrypted);
    if (!rejected(run("set","alias/"+name),"set "+name)) return;
    assert(!existsSync(home+"/vault.path"));
    assert.equal(readFileSync(home+"/"+name,"utf8"),encrypted);
  });
}
for (const name of ["active.enc","vault.path","vault.passphrase","passkeys.json","usage.db","rust.lock"]) {
  fixture((home,run)=>{
    writeFileSync(home+"/vault.path",home+"/active.enc\n");
    writeFileSync(home+"/active.enc",encrypted);
    if (!rejected(run("export","--all","--key",key,"--file","alias/"+name),"export "+name)) return;
    assert.equal(readFileSync(home+"/active.enc","utf8"),encrypted);
    assert.equal(readFileSync(home+"/vault.path","utf8"),home+"/active.enc\n");
    assert.equal(run("status","--json").exitCode,0);
  });
}
fixture((home,run)=>{
  writeFileSync(home+"/active.enc",encrypted);
  symlinkSync(home+"/active.enc",home+"/selected.enc");
  writeFileSync(home+"/vault.path",home+"/selected.enc\n");
  if (!rejected(run("export","--all","--key",key,"--file","alias/active.enc"),"export selected link target")) return;
  assert.equal(readFileSync(home+"/active.enc","utf8"),encrypted);
});
assert.deepEqual(failures,[]);
let copy = "";
fixture((home,run)=>{
  // These names are ordinary files outside the configuration directory.
  writeFileSync(home+"/../vault.path",encrypted);
  assert.equal(run("set","vault.path").exitCode,0);
  assert.equal(run("export","--all","--key",key,"--file","vault.passphrase").exitCode,0);
  copy = readFileSync(home+"/../vault.passphrase","utf8");
  assert.equal(run("status","--json").exitCode,0);
});
assert.deepEqual(JSON.parse(await decryptVault(copy,key)),JSON.parse(payload));
console.log(checks,"vault destination conflicts rejected and separate files verified");
