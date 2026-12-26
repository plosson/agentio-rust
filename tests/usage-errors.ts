import assert from "node:assert/strict";
import {Database} from "bun:sqlite";
import {existsSync,mkdtempSync,mkdirSync,rmSync,readdirSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/usage-errors-"),file=home+"/usage.db";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_SAFE_MODE:"1",AGENTIO_NO_AUTO_UPDATE:"1",
  AGENTIO_PASSPHRASE:"synthetic usage fixture",NODE_ENV:"test",AGENTIO_DEBUG:"1"};
function run(reference:boolean,args:string[]){
  const command=reference?["bun","../src/index.ts"]:["./target/release/agentio"];
  const child=Bun.spawnSync([...command,...args],{env,stdin:"ignore",timeout:10000});
  assert.notEqual(child.exitCode,null);
  return {code:child.exitCode,out:child.stdout.toString(),err:child.stderr.toString()};
}
let count=0;
function compare(label:string,args:string[]){
  const expected=run(true,args),actual=run(false,args);
  assert.deepEqual(actual,expected,label+" "+args.join(" ")+" "+JSON.stringify({expected,actual}));
  count++;
}
function reports(label:string,group="command"){
  for(const flags of [[],["--json"]])compare(label,["usage","--by",group,...flags]);
}
try{
  for(const args of [["vault","init","--no-migrate"],["secrets","profile","add"]]){
    assert.equal(run(false,args).code,0);
  }
  mkdirSync(file);
  reports("directory");
  compare("directory",["secrets","list"]);
  rmSync(file,{recursive:true});
  for(const columns of ["x","ts,service,profile,key_id"]){
    const db=new Database(file);
    db.exec("CREATE TABLE events ("+columns+")");
    db.close();
    reports(columns);
    compare(columns,["secrets","list"]);
    rmSync(file);
  }
  assert.equal(run(false,["secrets","list"]).code,0);
  const db=new Database(file);
  try{
    db.exec("BEGIN IMMEDIATE");
    try{compare("locked",["secrets","list"])}finally{db.exec("ROLLBACK")}
    const insert=db.prepare("INSERT INTO events VALUES(?, 'notes','fixture','notes list','workstation','key','fixture','ok',NULL,'1.2.3')");
    for(const ts of [Date.now()+0.75,253402300800000,8640000000000000,8640000000000001,"2027-01-03T02:10:29+02:00","January 3, 2027 02:10:29 GMT","invalid"]){
      db.exec("DELETE FROM events");
      insert.run(Date.now()-1000);
      insert.run(ts);
      reports(String(ts));
      reports(String(ts),"day");
    }
    // Fail on the second group after formatting a valid first row.
    db.exec("DELETE FROM events");
    insert.run(Date.now());
    insert.run(Date.now());
    db.exec("INSERT INTO events VALUES('invalid','secrets','one','secrets list','workstation','key','fixture','error',NULL,'1.2.3')");
    reports("bad final group");
    insert.finalize();
  }finally{db.close()}
  assert(!readdirSync(home).some(n=>n.startsWith("usage.db.corrupt-")));
  console.log(count+" usage database error and timestamp comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
