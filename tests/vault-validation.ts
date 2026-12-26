import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/vault-validation-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",NODE_ENV:"test",
  AGENTIO_SAFE_MODE:"1",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_PASSPHRASE:"fixture key vault"};
function run(reference:boolean,args:string[]){
  const command=reference?["bun","../src/index.ts"]:["./target/release/agentio"];
  const child=Bun.spawnSync([...command,...args],{env,stdin:"ignore",timeout:10000});
  return {status:child.exitCode,out:child.stdout.toString(),err:child.stderr.toString()};
}
const url=["--url","https://hub.example.test"];
const create=["create","fixture",...url];
const keys=[
  create,[...create,"--all","--profiles","secrets/a"],[...create,"--profiles"," , "],
  [...create,"--requests-per-minute","bad"],[...create,"--all","--requests-per-minute","100001"],
  ["create"," ",...url,"--all"],["create","😀".repeat(33),...url,"--all"],
  ["create","fixture","--url","invalid","--all"],["create","fixture","--url","ftp://example.test","--all"],
  ["rotate","absent","--url","invalid"],["update","absent"],["update","absent","--profiles","a","--all"],
  ["update","absent","--requests-per-minute","1.5"],["update","absent","--requests-per-minute","100001"],
  ["update","absent","--name"," "],["update","absent","--profiles"," , "],
  [...create,"--profiles","secrets/a,secrets/a"],["rotate","absent",...url],["revoke","absent"],
];
const update=["secrets","profile","update","--profile","missing"];
const bad=["--description","two\nlines"];
const cases=[
  ...keys.map(args=>["key",...args]),
  update,[...update,...bad],[...update,"--read-only","--description","😀".repeat(151)],
  [...update,"--no-read-only"],[...update,"--description",""],
  ["gmail","profile","update","--profile","work",...bad],
  ["secrets","profile","rename","--profile","missing","--to","bad/name"],
  ["profile","rename","secrets","missing","constructor"],
  ["profile","add","whatsapp"],["profile","add","whatsapp",...bad],
  ["profile","add","secrets",...bad],["secrets","profile","add",...bad],
  ["profile","add","unknown"],["profile","add","unknown",...bad],
  ["profile","rename","unknown","old","new"],["profile","reauth","unknown","missing"],
  ["profile","remove","unknown","missing"],["profile","list","unknown"],
  ["profile","reauth","secrets","missing"],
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
      const expected=run(true,args),actual=run(false,args);
      assert(expected.status>0);
      assert.deepEqual(actual,expected,state+" "+args.join(" ")+" "+JSON.stringify({actual,expected}));
      assert.deepEqual(readFileSync(path),original);
      count++;
    }
    // With discovery enabled, an unreadable vault still leaves the static
    // service registry available. List and remove must read stored profiles.
    delete env.AGENTIO_SAFE_MODE;
    for(const args of cases.filter(args=>args[0]==="profile" && args[2]==="unknown")){
      const expected=run(true,args);
      assert(expected.status>0);
      assert.deepEqual(run(false,args),expected,state+" "+args.join(" "));
      assert.deepEqual(readFileSync(path),original);
      count++;
    }
    env.AGENTIO_SAFE_MODE="1";
  }
  console.log(count+" locked and unlocked key and profile CLI comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
