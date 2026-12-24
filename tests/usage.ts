import assert from "node:assert/strict";
import {Database} from "bun:sqlite";
import {existsSync, mkdtempSync, readFileSync, readdirSync, statSync, writeFileSync} from "node:fs";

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
ok("secrets","set","PRIVATE","sensitive-value");
const backups = readdirSync(home).filter(name=>name.startsWith("usage.db.corrupt-"));
assert.equal(backups.length,1);
assert.equal(readFileSync(home+"/"+backups[0],"utf8"),bytes);
assert.equal(statSync(file).mode & 0o777,0o600);
const db=new Database(file);
assert.deepEqual(db.query("SELECT command,outcome FROM events").all(),[{command:"secrets set",outcome:"ok"}]);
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
  db.close();
}
console.log("Usage reports, validation, recovery, pruning and busy writes passed");
