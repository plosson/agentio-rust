import {relative} from "node:path";
import assert from "node:assert/strict";
import {existsSync,mkdirSync,mkdtempSync,writeFileSync,rmSync,readFileSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/secrets-exec-"),binary="./target/release/agentio";
const phrase="synthetic test passphrase";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_SAFE_MODE:"1",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const vault=home+"/vault.enc";
function run(reference:boolean,args:string[],extra={}){
  const cmd=reference?[process.execPath,"../src/index.ts"]:[binary];
  const r=Bun.spawnSync([...cmd,...args],{env:{...env,...extra},stdin:"ignore",timeout:7000});
  assert.notEqual(r.exitCode,null);
  const out=r.stdout.toString(),err=r.stderr.toString();
  for(const s of [phrase,"fixture-only-value"])assert(!(out+err).includes(s));
  return {code:r.exitCode,out,err};
}
let count=0;
function compare(args:string[],extra={}){
  const before=readFileSync(vault);
  const expected=run(true,["secrets",...args],extra),actual=run(false,["secrets",...args],extra);
  assert.deepEqual(actual,expected,args.slice(0,3).join(" ")+" "+JSON.stringify({expected,actual}));
  assert(before.equals(readFileSync(vault)));
  count++;
}
try{
  for(const args of [["vault","init","--no-migrate"],["secrets","profile","add"],["secrets","set","DEMO","fixture-only-value"]]){
    assert.equal(run(false,args).code,0);
  }
  for(const extra of [{AGENTIO_PASSPHRASE:"wrong"},{AGENTIO_TOKEN:"bad-token"},{}]){
    for(const args of [["set","bad-key","x"],["exec","--"],["exec"],["get","missing"]])compare(args,extra);
  }
  for(const [name,text,mode] of [["plain","exit 17\n",0o700],["blocked","#!/bin/sh\nexit 18\n",0o600],
    ["missing-interpreter","#!/tmp/nonexistent-fixture\n",0o700],["ok","#!/bin/sh\ntest -n \"$DEMO\"\n",0o700]] as const){
    writeFileSync(home+"/"+name,text,{mode});
  }
  writeFileSync(home+"/location",'#!/bin/sh\nprintf "%s" "$0"\n',{mode:0o700});
  const rel=relative(process.cwd(),home);
  for(const PATH of [rel,"./"+rel,":"+rel,rel+"/",rel+"//","/absent::"+rel]){
    compare(["exec","--","location"],{PATH});
    compare(["exec","--",rel+"/location"],{PATH});
  }
  const exec=(cmd:string)=>compare(["exec","--",cmd],{PATH:home+":/bin:/usr/bin"});
  for(const cmd of ["",home,home+"/blocked/other",home+"/absent","plain","blocked","missing-interpreter","ok",home+"/plain",home+"/blocked",home+"/missing-interpreter",home+"/ok"])exec(cmd);
  // A non-executable file can be skipped. An executable whose interpreter
  // is missing must fail without trying a later program of the same name.
  mkdirSync(home+"/later");
  for(const cmd of ["blocked","missing-interpreter"]){
    writeFileSync(home+"/later/"+cmd,"#!/bin/sh\nexit 23\n",{mode:0o700});
    compare(["exec","--",cmd],{PATH:home+":"+home+"/later"});
  }
  compare(["exec","--","sh","-c","printf %s \"$0\""]);
  for(const path of [home,home+":/bin","",home+"/absent"]){
    assert.equal(run(false,["secrets","set","PATH",path]).code,0);
    for(const cmd of ["ok","true","missing-interpreter","/bin/true"])compare(["exec","--",cmd]);
  }

  console.log(count+" secrets argument, child execution and failure comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
