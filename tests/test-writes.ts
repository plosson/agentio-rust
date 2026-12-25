import {strict as assert} from "node:assert";
import {existsSync, mkdtempSync, mkdirSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const phrase="temporary storage fixture passphrase";
const encrypted=await encryptVault(JSON.stringify({version:1,config:{profiles:{secrets:["demo"]}},
  credentials:{secrets:{demo:{values:{TEST:"value"}}}}}),phrase);
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
function exercise(cmd:string[]){
  const root=mkdtempSync("/tmp/storage-"),allowed=root+"/allowed",outside=root+"/allowed-other";
  const results:any[]=[];
  try{
    for(const dir of [allowed,outside])mkdirSync(dir);
    const overrides:Record<string,string>={};
    function run(home:string,...args:string[]){
      const env={...process.env,HOME:root,TMPDIR:allowed,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
        AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_DEBUG:"1",...overrides};
      const child=Bun.spawnSync([...cmd,...args],{env,stdin:"ignore",timeout:10000});
      const clean=(s:string)=>s.replaceAll(root,"<root>");
      results.push({command:args.map(clean),status:child.exitCode,out:clean(child.stdout.toString()),err:clean(child.stderr.toString())});
    }
    const target=outside+"/private.enc";
    run(outside,"vault","init","--no-migrate");
    run(allowed,"vault","init","--no-migrate","--path",target);
    writeFileSync(target,encrypted);
    run(outside,"vault","set",target);
    writeFileSync(allowed+"/vault.path",target+"\n");
    run(allowed,"vault","status","--json");
    run(allowed,"secrets","get","TEST");
    run(allowed,"secrets","set","TEST","replacement");
    run(allowed,"usage","--json");
    run(allowed,"vault","passphrase","--passphrase","replacement test phrase");
    run(allowed,"vault","reset","--force");
    assert.equal(readFileSync(allowed+"/vault.path","utf8"),target+"\n");
    writeFileSync(outside+"/usage.db","placeholder");
    run(allowed,"vault","reset","--force");
    writeFileSync(outside+"/config.json.bak","legacy");
    run(outside,"vault","reset","--force");
    writeFileSync(outside+"/token","fixture");
    run(outside,"logout");
    if(cmd===rust){
      // A symlink under TMPDIR must not redirect a write to an unrelated directory.
      symlinkSync(outside,allowed+"/redirect");
      run(allowed+"/safe","vault","init","--no-migrate","--path",allowed+"/redirect/new.enc");
      const refused=results.pop();
      assert.equal(refused.status,1);
      assert.match(refused.err,/Refusing to write a vault/);
      assert(!existsSync(allowed+"/safe/vault.path"));
      // A refused passphrase deletion must leave the entire reset untouched.
      const local=allowed+"/local.enc";
      writeFileSync(local,encrypted);
      writeFileSync(allowed+"/vault.path",local+"\n");
      writeFileSync(allowed+"/config.json.bak","backup");
      overrides.AGENTIO_PASSPHRASE_STORE="memory:"+outside+"/store.json";
      run(allowed,"vault","reset","--force");
      const reset=results.pop();
      assert.equal(reset.status,1);
      assert.match(reset.err,/Refusing to write a passphrase file/);
      assert.equal(readFileSync(local,"utf8"),encrypted);
      assert.equal(readFileSync(allowed+"/vault.path","utf8"),local+"\n");
      assert.equal(readFileSync(allowed+"/config.json.bak","utf8"),"backup");
    }
    assert.equal(readFileSync(outside+"/usage.db","utf8"),"placeholder");
    results.push({files:readdirSync(outside).sort(),unchanged:existsSync(target)&&readFileSync(target,"utf8")===encrypted});
    return results;
  }finally{rmSync(root,{recursive:true,force:true})}
}
const expected=exercise(reference),actual=exercise(rust);
assert.deepEqual(actual,expected);
assert.deepEqual(actual.at(-1),{files:["config.json.bak","private.enc","token","usage.db"],unchanged:true});
console.log(actual.length,"test-mode storage comparisons passed");
