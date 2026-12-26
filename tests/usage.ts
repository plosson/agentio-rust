import assert from "node:assert/strict";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {Database} from "bun:sqlite";
import {existsSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, statSync, writeFileSync, unlinkSync} from "node:fs";

if (!existsSync("/.dockerenv")) throw Error("Docker only");
const home = mkdtempSync("/tmp/usage-");
const env = {...process.env, HOME:home, AGENTIO_HOME:home, AGENTIO_PASSPHRASE:"docker usage fixture phrase"};
const file = home + "/usage.db";
function run(args:string[], reference=false, overrides={}) {
  const cmd = reference ? ["bun","../src/index.ts"] : ["./target/release/agentio"];
  const child = Bun.spawnSync([...cmd,...args],{env:{...env,...overrides},stdin:"ignore"});
  return {code:child.exitCode, out:child.stdout.toString(), err:child.stderr.toString()};
}
function compare(args:string[], overrides={}) {
  assert.deepEqual(run(args,false,overrides),run(args,true,overrides),args.join(" "));
}
function ok(...args:string[]) {
  const r=run(args);
  assert.equal(r.code,0,r.err);
  return r;
}
compare(["usage","--json"]);
ok("vault","init","--no-migrate");
const locked = {AGENTIO_PASSPHRASE:"wrong passphrase"};
compare(["usage","--json"],locked);
for (const opts of [["--by","bogus","--since","99d"],["--since","0d"],["--since","91d","--json"]]) {
  compare(["usage",...opts],locked);
}
assert(!existsSync(file));
ok("secrets","profile","add","--profile","one");
const bytes = "corrupt sqlite fixture";
writeFileSync(file,bytes);
// A no-op rename must leave usage history untouched, even when unreadable.
compare(["profile","rename","secrets","one","one"]);
assert.equal(readFileSync(file,"utf8"),bytes);
const path=readFileSync(home+"/vault.path","utf8").trim();
const data=JSON.parse(await decryptVault(readFileSync(path,"utf8"),env.AGENTIO_PASSPHRASE));
assert.equal(data.config.apiKeys,undefined);
ok("secrets","set","PRIVATE","sensitive-value");
const backups = readdirSync(home).filter(name=>name.startsWith("usage.db.corrupt-"));
assert.equal(backups.length,1);
assert.equal(readFileSync(home+"/"+backups[0],"utf8"),bytes);
assert.equal(statSync(file).mode & 0o777,0o600);
const db=new Database(file);
assert.deepEqual(db.query("SELECT command,outcome FROM events").all(),[{command:"secrets set",outcome:"ok"}]);
compare(["profile","rename","secrets","one","one"]);
ok("profile","rename","secrets","one","moved");
assert.deepEqual(db.query("SELECT DISTINCT profile FROM events").all(),[{profile:"moved"}]);
ok("profile","rename","secrets","moved","one");
// A scope update that cannot finish must leave the profile, grants and
// history together. Seed a valid key before the broken entry to catch partial writes.
const originalVault=readFileSync(path,"utf8");
const profileData=JSON.parse(await decryptVault(originalVault,env.AGENTIO_PASSPHRASE));
const key={id:"managed",allowedProfiles:["secrets/one","secrets/one"]};
const brokenKeys=[null,{}, {allowedProfiles:null},{allowedProfiles:"secrets/one"},{allowedProfiles:{}}];
for(const apiKeys of [...brokenKeys.map(broken=>[key,broken]),{},42,false]){
  const corrupt=structuredClone(profileData);
  corrupt.config.apiKeys=apiKeys;
  const seed=await encryptVault(JSON.stringify(corrupt),env.AGENTIO_PASSPHRASE);
  for(const args of [["profile","rename","secrets","one","moved"],["profile","remove","secrets","one"]]){
    writeFileSync(path,seed);
    const expected=run(args,true);
    assert.notEqual(expected.code,0);
    assert.equal(readFileSync(path,"utf8")===seed,true);
    assert.deepEqual(run(args),expected);
    assert.equal(readFileSync(path,"utf8")===seed,true);
    assert.deepEqual(db.query("SELECT DISTINCT profile FROM events").all(),[{profile:"one"}]);
  }
}
writeFileSync(path,originalVault);
const last=()=>db.query("SELECT value FROM meta WHERE name='pruned'").get().value;
const start=last();
const now=Date.now();
const day=86400000;
const add=db.prepare("INSERT INTO events VALUES(?, 'notes','fixture','notes list','workstation',?,?,?,NULL,'1.2.3')");
add.run(now-91*day,"old","old","ok");
for (let i=0;i<250;i++) add.run(now-day-i,"a","original",i===1?"error":"ok");
add.run(now-1,"a","renamed","ok");
add.run(now-8*day,"b","renamed","ok");
ok("secrets","get","PRIVATE");
assert.equal(last(),start);
const stale=()=>db.query("SELECT count(*) AS n FROM events WHERE key_id='old'").get().n;
assert.equal(stale(),1);
db.exec("UPDATE meta SET value=0");
ok("secrets","get","PRIVATE");
assert(last()>start);
assert.equal(stale(),0);
for (const by of ["machine","key","service","profile","command","day"]) {
  compare(["usage","--by",by,"--since","90d"],locked);
  compare(["usage","--by",by,"--since","07d","--json"],locked);
}
// A pre-upgrade store has only a key_id index. Capture the reference
// order before Rust adds its lookup index, including a tie at the newest
// timestamp, a stale label on another host, and another key of the same name.
db.exec("DROP INDEX IF EXISTS events_key_latest");
const shared=db.prepare("INSERT INTO events VALUES(?, 'notes','fixture','notes list',?,'shared',?,'ok',NULL,'1.2.3')");
for(let i=0;i<40;i++)shared.run(now-i-1,"desk-"+i,"previous");
shared.run(now,"desk-1","renamed");
shared.run(now,"desk-2","same-time");
shared.finalize();
const groups=["machine","key"].map(by=>["usage","--by",by,"--json"]);
const before=groups.map(args=>run(args,true,locked));
for(const [i,args] of groups.entries()){
  assert.equal(before[i].code,0);
  assert.deepEqual(run(args,false,locked),before[i]);
}
const hosts=JSON.parse(before[0].out).rows.filter((r:any)=>r.group.startsWith("desk-"));
assert.equal(hosts.length,40);
assert(hosts.every((r:any)=>r.group.endsWith(" · renamed")));
assert.match(ok("usage").out,/<1%/);
db.exec("BEGIN IMMEDIATE");
try {
  const result=run(["secrets","get","PRIVATE"],false,{AGENTIO_DEBUG:"1"});
  assert.equal(result.code,0,result.err);
  assert.match(result.out,/sensitive-value/);
  assert.match(result.err,/usage not recorded/);
  assert.doesNotMatch(result.err,/sensitive-value/);
  assert.equal(readdirSync(home).filter(name=>name.startsWith("usage.db.corrupt-")).length,1);
} finally {
  db.exec("ROLLBACK");
  add.finalize();db.close();
}
console.log("Usage reports, validation, recovery, pruning and busy writes passed");

// Compare the authenticated report on the same event log, including a key
// that changed names and two different keys with the same current name.
Object.assign(process.env,env);
const {queryDailyByService,queryMachines,queryUsage,closeUsageStore}=await import("../../src/usage/store");
const hub=Bun.spawn(["./target/release/agentio","daemon","start","--host","127.0.0.1","--port","0","--json"],{
  env:{...env,AGENTIO_KEEPALIVE_HOURS:"0"},stdout:"pipe",stderr:"inherit"
});
try {
  const {url}=JSON.parse(new TextDecoder().decode((await hub.stdout.getReader().read()).value));
  const unlock=await fetch(url+"/ui/api/unlock",{method:"POST",headers:{"Content-Type":"application/json"},
    body:JSON.stringify({passphrase:env.AGENTIO_PASSPHRASE})});
  assert.equal(unlock.status,200);
  const cookie=unlock.headers.get("set-cookie")!.split(";")[0];
  const report=async()=>{
    const res=await fetch(url+"/ui/api/usage",{headers:{cookie},signal:AbortSignal.timeout(5000)});
    assert.equal(res.status,200);
    return res.json();
  };
  const writer=new Database(file);
  const insert=writer.prepare("INSERT INTO events VALUES(?, 'notes','fixture','notes list','workstation','c','third','ok',NULL,'1.2.3')");
  insert.run(now-31*day);
  const compareReport=async()=>{
    const range={since:30*day,now:Date.now()};
    const expected={
      daily:await queryDailyByService(range),
      machines:await queryMachines(range),
      profiles:await queryUsage({...range,by:"profile"}),
      commands:await queryUsage({...range,by:"command"})
    };
    assert.deepEqual(await report(),expected);
  };
  await compareReport();
  // A fractional timestamp keeps its precision and a date outside
  // SQLite's calendar produces a null day in the chart.
  insert.run(now+0.75);
  insert.run(253402300800000);
  await compareReport();
  writer.run("DELETE FROM events WHERE key_id='c' AND ts > ?",[now]);
  let writes=0;
  const timer=setInterval(()=>{insert.run(Date.now());writes++},1);
  try {
    for(let i=0;i<20;i++){
      const rows=await report();
      const total=(key:string)=>rows[key].reduce((sum:number,row:any)=>sum+row.count,0);
      for(const key of ["profiles","commands","machines"])assert.equal(total(key),total("daily"),key);
    }
    assert(writes>0);
  } finally {clearInterval(timer);insert.finalize();writer.close()}
  await compareReport();
  closeUsageStore();
  // Pin SQLite behind an exclusive lock. While the report is waiting, the
  // same browser must still be able to sign out and cancel delivery.
  const second=await fetch(url+"/ui/api/unlock",{method:"POST",headers:{"Content-Type":"application/json"},
    body:JSON.stringify({passphrase:env.AGENTIO_PASSPHRASE})});
  assert.equal(second.status,200);
  const other=second.headers.get("set-cookie")!.split(";")[0];
  const usage=(session:string)=>fetch(url+"/ui/api/usage",{headers:{cookie:session},signal:AbortSignal.timeout(5000)});
  const blocker=new Database(file);
  const allowed:Promise<Response>[]=[];
  try {
    blocker.exec("PRAGMA busy_timeout=1000; PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE");
    const pending=usage(cookie);
    // Observe the daemon's own SQLite handle before signing out so this
    // cannot pass simply because logout reached the server first.
    const handles="/proc/"+hub.pid+"/fd";
    const opened=()=>readdirSync(handles).some(fd=>{
      try{return readlinkSync(handles+"/"+fd)===file}catch{return false}
    });
    for(let i=0;i<500&&!opened();i++)await Bun.sleep(2);
    assert(opened(),"report never opened usage.db");
    const queued=usage(cookie);
    for(let i=0;i<4;i++)allowed.push(usage(other));
    const logout=await fetch(url+"/ui/api/logout",{method:"POST",headers:{cookie,"Content-Type":"application/json"},body:"{}",signal:AbortSignal.timeout(2000)});
    assert.equal(logout.status,204);
    for(const denied of await Promise.all([pending,queued])){
      assert.equal(denied.status,401);
      assert.deepEqual(await denied.json(),{code:"AUTH_FAILED",error:"Unauthorized"});
    }
    blocker.exec("COMMIT");
  } finally {blocker.close()}
  const current=await usage(other);
  assert.equal(current.status,200);
  const expected=await current.json();
  assert(expected.daily.length>0);
  for(const response of await Promise.all(allowed)){
    assert.equal(response.status,200);
    assert.deepEqual(await response.json(),expected);
  }
  // Usage is best effort. A busy writer must neither break the credential
  // request nor leave subsequent requests writing to an obsolete database.
  const token=ok("key","create","writer","--profiles","secrets/one","--url",url).out.trim();
  const read=async()=>{
    const r=await fetch(url+"/v1/profiles/secrets/one/credentials",{
      method:"POST",headers:{authorization:"Bearer "+token},signal:AbortSignal.timeout(5000)});
    assert.equal(r.status,200);
    assert.equal((await r.json()).credentials.values.PRIVATE,"sensitive-value");
  };
  const writesByKey=(db:Database)=>db.query("SELECT COUNT(*) AS n FROM events WHERE key_name='writer'").get().n;
  await read();
  const busy=new Database(file);
  try{
    assert.equal(writesByKey(busy),1);
    busy.exec("BEGIN IMMEDIATE");
    await read();
    busy.exec("ROLLBACK");
    await read();
    assert.equal(writesByKey(busy),2);
  }finally{busy.close()}
  // Simulate clearing the history beside a still-selected test vault.
  for(const name of [file,file+"-wal",file+"-shm"])if(existsSync(name))unlinkSync(name);
  await read();
  const replacement=new Database(file,{readonly:true});
  try{assert.equal(writesByKey(replacement),1)}finally{replacement.close()}
  console.log("Hub usage recovered after contention and database replacement");
  const lock=await fetch(url+"/ui/api/lock",{method:"POST",headers:{cookie:other,"Content-Type":"application/json"},body:"{}"});
  assert.equal(lock.status,204);
  assert.equal((await usage(other)).status,401);
  console.log("Signing out while SQLite was busy cancelled the pending dashboard report");
  console.log("Dashboard usage matched Bun and all four views stayed consistent during concurrent writes");
} finally {hub.kill();await hub.exited}
