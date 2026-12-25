import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const root=mkdtempSync("/tmp/sql-setup-");

function environment(cmd:string[]){
  const home=root+(cmd===rust?"/native":"/reference");
  return {...process.env,HOME:home,AGENTIO_HOME:home+"/config",
    AGENTIO_PASSPHRASE:"isolated SQL setup passphrase",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
}
function run(cmd:string[],args:string[],input?:string){
  const env=environment(cmd);
  const result=Bun.spawnSync([...cmd,...args],{env,stdin:input===undefined?"ignore":Buffer.from(input+"\n"),timeout:10000});
  let out=result.stdout.toString(),err=result.stderr.toString();
  for(const secret of ["fake@secret","fake%40secret","postgres://demo","mysql://demo"]){
    assert(!out.includes(secret)&&!err.includes(secret),"diagnostics leaked connection material");
  }
  // Bun's masked password widget redraws on stdout. Rust hides terminal
  // echo and writes its question on stderr. Compare all other output.
  if(input!==undefined){
    out=out.slice(out.lastIndexOf("\x1b[?25h")<0?0:out.lastIndexOf("\x1b[?25h")+6);
    err=err.replace("? Connection URL: ","");
  }
  return {status:result.exitCode,out,err};
}
try{
  for(const cmd of [rust,reference])assert.equal(run(cmd,["vault","init","--no-migrate"]).status,0);
  const cases=["","   ",":memory:","sqlite::memory:","sqlite://:memory:",
    "sqlite://"+root+"/absent/fail.db","not-a-url",
    "postgres://demo:fake%40secret@127.0.0.1:bad/db",
    ...["postgres","postgresql","mysql"].map(s=>s+"://demo:fake%40secret@127.0.0.1:1/db"),
    "sqlite://"+root+"/demo.db","file://"+root+"/demo.db"];
  const file=root+"/demo.db";
  const add=["sql","profile","add","--read-only"];
  // Closing a masked question differs from submitting a blank answer.
  // An incomplete URL must never reach SQLite or replace a stored profile.
  for(const cmd of [reference,rust]){
    const env=environment(cmd);
    const path=env.AGENTIO_HOME+"/vault.enc",before=readFileSync(path);
    for(const input of ["","sqlite://"+file,"\x04","fixture-cancel\x03"]){
      const child=Bun.spawnSync([...cmd,...add],{env,stdin:input?Buffer.from(input):"ignore",timeout:10000});
      const result=child.stdout.toString()+child.stderr.toString();
      assert.equal(child.exitCode,input.endsWith("\x03")?1:0,result);
      assert.doesNotMatch(result,/fixture-cancel|configured!|Connected to:/);
      assert(!existsSync(file));
      assert(before.equals(readFileSync(path)));
    }
  }
  for(const url of cases){
    const expected=run(reference,add,url);
    rmSync(file,{force:true});
    const actual=run(rust,add,url);
    assert.deepEqual(actual,expected);
    if(url.endsWith("/demo.db")){
      assert.equal(actual.status,0);
      assert(existsSync(file));
      const id=actual.out.match(/Profile "(.+)" configured/)![1];
      const query=(sql:string)=>run(rust,["sql","query",sql,"--profile",id]);
      assert.equal(query("SELECT 1").status,0);
      assert.notEqual(query("CREATE TABLE forbidden (x INTEGER)").status,0);
      assert.match(query("SELECT count(*) AS n FROM sqlite_master WHERE name='forbidden'").out,/"n": 0/);
      rmSync(file);
    }
  }
  assert.deepEqual(run(rust,["sql","profile","list"]),run(reference,["sql","profile","list"]));
  console.log("Matched "+cases.length+" SQL setup cases, profile listing and read-only SQLite enforcement");
}finally{rmSync(root,{recursive:true,force:true})}
