import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/key-cli-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",NODE_ENV:"test",
  AGENTIO_SAFE_MODE:"1",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_PASSPHRASE:"fixture key vault"};
function run(reference:boolean,args:string[]){
  const command=reference?["bun","../src/index.ts"]:["./target/release/agentio"];
  const child=Bun.spawnSync([...command,...args],{env,stdin:"ignore",timeout:10000});
  return {status:child.exitCode,out:child.stdout.toString(),err:child.stderr.toString()};
}
const url=["--url","https://hub.example.test"];
const create=["create","fixture",...url];
const cases=[
  create,[...create,"--all","--profiles","secrets/a"],[...create,"--profiles"," , "],
  [...create,"--requests-per-minute","bad"],[...create,"--all","--requests-per-minute","100001"],
  ["create"," ",...url,"--all"],["create","😀".repeat(33),...url,"--all"],
  ["create","fixture","--url","invalid","--all"],["create","fixture","--url","ftp://example.test","--all"],
  ["rotate","absent","--url","invalid"],["update","absent"],["update","absent","--profiles","a","--all"],
  ["update","absent","--requests-per-minute","1.5"],["update","absent","--requests-per-minute","100001"],
  ["update","absent","--name"," "],["update","absent","--profiles"," , "],
  [...create,"--profiles","secrets/a,secrets/a"],["rotate","absent",...url],["revoke","absent"],
];
let count=0;
try{
  const init=run(false,["vault","init","--no-migrate"]);
  assert.equal(init.status,0,init.err);
  const path=readFileSync(env.AGENTIO_HOME+"/vault.path","utf8").trim();
  const original=readFileSync(path);
  rmSync(env.AGENTIO_HOME+"/vault.passphrase",{force:true});
  for(const [state,password] of [["missing",""],["wrong","different passphrase"],["valid","fixture key vault"]]){
    if(password)env.AGENTIO_PASSPHRASE=password;
    else delete env.AGENTIO_PASSPHRASE;
    const probe=run(true,["key","list"]);
    if(state==="valid")assert.equal(probe.status,0);
    else assert(probe.err.includes(state==="missing"?"VAULT_LOCKED":"AUTH_FAILED"),probe.err);
    assert.deepEqual(run(false,["key","list"]),probe);
    count++;
    for(const args of cases){
      const expected=run(true,["key",...args]),actual=run(false,["key",...args]);
      assert(expected.status>0);
      assert.deepEqual(actual,expected,state+" "+args.join(" ")+" "+JSON.stringify({actual,expected}));
      assert.deepEqual(readFileSync(path),original);
      count++;
    }
  }
  console.log(count+" locked and unlocked key CLI comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
