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
    for(const ts of [Date.now()+0.75,253402300800000,8640000000000000,8640000000000001,
      Infinity,new Uint8Array([1,2,3]),new Uint8Array([0,0,0,0]),
      "2026,03,04","2026/03","1/2","Thu, 4 Sept 2025 12:34:56 +0100",
      "2027-01-03T02:10:29+02:00","January 3, 2027 02:10:29 GMT","invalid"]){
      db.exec("DELETE FROM events");
      insert.run(Date.now()-1000);
      insert.run(ts);
      reports(String(ts));
      reports(String(ts),"day");
    }
    // A nonnumeric marker must not silently disable the retention window.
    // Seed each implementation separately because cleanup changes the store.
    const now=Date.now(),day=86400000;
    const setStamp=db.prepare("UPDATE meta SET value=? WHERE name='pruned'");
    for(const [stamp,due] of [
      ["bad timestamp",true],["",true],[new Uint8Array([0,2]),true],
      // Only JavaScript's exact Infinity spelling suppresses a cleanup.
      ["inf",true],["+INF",true],["infinity",true],["Infinity",false],["+Infinity",false],
      [Infinity,false],[-Infinity,true],
      ["0x"+now.toString(16),false],["0x1",true],[now-2*day,true],[now,false],
    ] as const){
      for(const reference of [true,false]){
        db.exec("DELETE FROM events");
        insert.run(now-91*day);
        insert.run(now-89*day);
        setStamp.run(stamp);
        const result=run(reference,["secrets","list"]);
        assert.equal(result.code,0,result.err);
        assert(!result.err.includes("usage not recorded"));
        const rows=db.query("SELECT ts FROM events WHERE service='notes' ORDER BY ts").all();
        assert.deepEqual(rows,due?[{ts:now-89*day}]:[{ts:now-91*day},{ts:now-89*day}],
          (reference?"Bun":"Rust")+" marker "+String(stamp));
        const saved=db.query("SELECT value FROM meta WHERE name='pruned'").get().value;
        if(due)assert(typeof saved==="number"&&saved>=now);
        else assert.equal(saved,stamp);
      }
      count++;
    }
    // Maintenance errors leave the event committed and the marker due.
    // Once SQLite permits deletion again the next read retries cleanup.
    for(const reference of [true,false]){
      db.exec("DELETE FROM events");
      insert.run(now-91*day);
      setStamp.run(0);
      db.exec("CREATE TRIGGER keep_history BEFORE DELETE ON events BEGIN SELECT RAISE(ABORT,'history busy'); END");
      try{
        const result=run(reference,["secrets","list"]);
        assert.equal(result.code,0,result.err);
        assert.match(result.err,/usage not recorded: history busy/);
        assert.equal(db.query("SELECT value FROM meta WHERE name='pruned'").get().value,0);
        assert.equal(db.query("SELECT COUNT(*) AS n FROM events").get().n,2);
      }finally{db.exec("DROP TRIGGER keep_history")}
      assert.equal(run(reference,["secrets","list"]).code,0);
      assert.deepEqual(db.query("SELECT service FROM events").all(),[{service:"secrets"},{service:"secrets"}]);
      assert(db.query("SELECT value FROM meta WHERE name='pruned'").get().value>=now);
    }
    count++;
    // Several processes can see an overdue marker. Every read should
    // survive, and only the first cleanup should advance the marker.
    db.exec("DELETE FROM events");
    insert.run(now-91*day);
    insert.run(now-89*day);
    setStamp.run(0);
    db.exec(`CREATE TABLE cleanups (stamp INTEGER);
      CREATE TRIGGER count_prunes AFTER UPDATE OF value ON meta WHEN new.name='pruned'
      BEGIN INSERT INTO cleanups VALUES(new.value); END`);
    try{
      const writers=Array.from({length:4},()=>Bun.spawn(["./target/release/agentio","secrets","list"],
        {env,stdin:"ignore",stdout:"ignore",stderr:"pipe",timeout:10000}));
      for(const child of writers){
        const err=await new Response(child.stderr).text();
        assert.equal(await child.exited,0,err);
        assert(!err.includes("usage not recorded"),err);
      }
      assert.equal(db.query("SELECT COUNT(*) AS n FROM cleanups").get().n,1);
      assert.equal(db.query("SELECT COUNT(*) AS n FROM events WHERE service='secrets'").get().n,writers.length);
      assert.deepEqual(db.query("SELECT ts FROM events WHERE service='notes'").all(),[{ts:now-89*day}]);
      console.log("Concurrent CLI reads recorded all four events and ran one cleanup");
    }finally{db.exec("DROP TRIGGER count_prunes; DROP TABLE cleanups")}
    setStamp.finalize();
    // JSON keeps SQLite's binary value. A table cannot format it as a label.
    for(const [column,by] of [["command","command"],["key_name","key"],["service","service"]]){
      db.exec("DELETE FROM events");
      insert.run(now);
      db.exec("UPDATE events SET "+column+"=x'4142'");
      reports("binary "+column,by);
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
