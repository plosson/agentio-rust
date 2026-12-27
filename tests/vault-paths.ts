import {strict as assert} from "node:assert";
import {existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync} from "node:fs";
import {resolve} from "node:path";
import {encryptVault,decryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv"));
const phrase="temporary path fixture passphrase";
const encrypted=await encryptVault(JSON.stringify({version:1,config:{profiles:{secrets:[{name:"one"}]}},
  credentials:{secrets:{one:{values:{DEMO:"synthetic"}}}}}),phrase);
const rust=[resolve("./target/release/agentio")],bun=["bun",resolve("../src/index.ts")];
async function exercise(cmd:string[]){
  const home=mkdtempSync("/tmp/vault-paths-"),config=home+"/config";
  mkdirSync(config);
  const env={...process.env,HOME:home,AGENTIO_HOME:config,AGENTIO_PASSPHRASE:phrase,NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
  const results:any[]=[];
  const clean=(s:string)=>s.replaceAll(home,"<home>");
  function run(...args:string[]){
    const child=Bun.spawnSync([...cmd,...args],{env,cwd:home,stdin:"ignore",timeout:10000});
    results.push({command:args.map(clean),status:child.exitCode,out:clean(child.stdout.toString()),err:clean(child.stderr.toString())});
  }
  const pointer=config+"/vault.path",file=home+"/primary.enc";
  const status=()=>run("vault","status","--json");
  try{
    writeFileSync(file,encrypted);
    writeFileSync(pointer,file+"\n");
    for(const dir of ["./missing/../config",home+"/missing/../config/","\uFEFF "+config+" \uFEFF",config+"\u0085"]){
      env.AGENTIO_HOME=dir;
      status();
    }
    env.AGENTIO_HOME=config;
    for(const value of ["\uFEFF  ","\u0085"]){
      writeFileSync(config+"/token",value);
      status();
      rmSync(config+"/token");
      env.AGENTIO_TOKEN=value;
      status();
      delete env.AGENTIO_TOKEN;
    }
    assert(!existsSync(home+"/missing"));
    // Discovery is optional. Only commands that need the current selection
    // should surface a pointer read error, and only after argument parsing.
    for(const mode of ["directory","bytes","stale","empty","corrupt"]){
      rmSync(pointer,{force:true});
      if(mode==="directory")mkdirSync(pointer);
      if(mode==="bytes")writeFileSync(pointer,Buffer.concat([Buffer.from(home+"/bad"),Buffer.from([255,10])]));
      if(mode==="stale")writeFileSync(pointer,home+"/missing\n");
      if(mode==="empty")writeFileSync(pointer,"\ufeff \n");
      if(mode==="corrupt"){
        writeFileSync(home+"/corrupt","invalid");
        writeFileSync(pointer,home+"/corrupt\n");
      }
      for(const args of [
        ["unknown-service"],["unknown-service","--help"],["unknown-service","--bad"],
        ["vault","status"],["vault","status","--json"],["status","--no-test","--json"],
        ["profile","list"],["secrets","list","--json"],["vault","export","--all"],
        ["gmail","profile","update","--profile","demo","--read-only"],
        ["gmail","list","--help"],["gmail","list","--bad"],["gdocs","update","id"],
        ["gdocs","update","id","--content","hi"],["jev","yesno","Q","--state","ok","--json"],
        ["vault","set","absent"],["skill","--list"],["usage","--json"],["doctor"]
      ])run(...args);
      assert.equal(readFileSync(file,"utf8"),encrypted);
      if(mode==="directory"){
        run("vault","set",file,"--passphrase","incorrect fixture passphrase");
        run("vault","set",file);
        rmSync(pointer,{recursive:true});
      }
    }
    for(const path of ["\uFEFF"+file+" \r\n",file+"\u0085","\uFEFF\n"]){
      writeFileSync(pointer,path);
      status();
    }
    writeFileSync(pointer,"\uFEFF "+file+"\n");
    writeFileSync(file,"\uFEFF"+encrypted+"\r\n");
    status();
    run("status","--no-test","--json");
    run("secrets","get","DEMO");
    const key="1a".repeat(32);
    const invalid=Buffer.from([255,254,13,10]);
    writeFileSync(home+"/keep",invalid);
    for(const target of ["config", "keep/", "keep/child", "missing/child", "missing/child/",
        home+"/missing/../keep", home+"/config/../keep/", "missing/../absent/"]){
      run("vault","import",target,"--key",key);
      run("vault","export","--all","--file",target,"--key",key);
      assert.deepEqual(readFileSync(home+"/keep"),invalid);
      assert(!existsSync(home+"/missing")&&!existsSync(home+"/absent"));
      assert(!results.at(-1).out.includes(key));
    }
    run("vault","import","keep","--key",key);
    assert.equal(results.at(-1).status,2);
    assert.equal(readFileSync(file,"utf8"),"\uFEFF"+encrypted+"\r\n");
    for(const path of ["missing/../copy", home+"/config/../copy"]){
      run("vault","export","--all","--file",path,"--key",key);
      assert.equal(results.at(-1).status,0);
      assert.equal(await decryptVault(readFileSync(home+"/copy","utf8"),key),
        await decryptVault(encrypted,phrase));
      assert(!existsSync(home+"/missing"));
    }
    // A selected path is a filename, even if a vault exists inside a
    // directory with that name. Only an explicit set may select the child.
    const archive=home+"/archive",nested=archive+"/agentio.vault";
    mkdirSync(archive);
    writeFileSync(nested,encrypted);
    for(const path of ["",archive,archive+"/",home+"/./primary.enc",file+"/",
        home+"//primary.enc",home+"/missing/","primary.enc"]){
      writeFileSync(pointer,path);
      status();
      run("vault","export","--all","--file","snapshot","--key",key);
      if(path===archive||path===archive+"/"){
        assert.equal(results.at(-1).status,1);
        assert(!existsSync(home+"/snapshot"));
        run("secrets","set","DEMO","changed");
        assert.notEqual(results.at(-1).status,0);
        assert.equal(readFileSync(nested,"utf8"),encrypted);
      }
      rmSync(home+"/snapshot",{force:true});
      run("vault","set",file);
      assert.equal(readFileSync(pointer,"utf8"),file+"\n");
    }
    run("vault","set",archive);
    assert.equal(readFileSync(pointer,"utf8"),nested+"\n");
    status();
    run("vault","set",file);
    run("vault","set",file);
    run("vault","reset","--force");
    results.push({removed:!existsSync(file)});
    run("vault","init","--no-migrate","--path",home+"/missing/../outside/");
    status();
    results.push({pointer:clean(readFileSync(pointer,"utf8")),createdIntermediate:existsSync(home+"/missing")});
    run("vault","reset","--force");
    return results;
  }finally{rmSync(home,{recursive:true,force:true})}
}
const expected=await exercise(bun),actual=await exercise(rust);
assert.equal(expected[0].status,0);
assert.equal(JSON.parse(expected[0].out).profiles,1);
assert(expected.some(r=>r.out.trim()==="synthetic"));
assert.deepEqual(actual,expected);
console.log(expected.length,"vault path, configuration directory and encrypted file comparisons passed");
