import { Database } from "bun:sqlite";
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
assert(existsSync("/.dockerenv"));
const home = mkdtempSync("/tmp/sql-cli-");
const env = { ...process.env, HOME: home, AGENTIO_HOME: home+"/config",
  AGENTIO_PASSPHRASE:"isolated SQL test passphrase", NODE_ENV:"test", AGENTIO_NO_AUTO_UPDATE:"1" };
const binary = "./target/release/agentio";
function run(rust:boolean,args:string[],input="") {
  const cmd = rust?[binary]:["bun","../src/index.ts"];
  const child = Bun.spawnSync([...cmd,...args],{env, stdin: input?Buffer.from(input):"ignore", timeout:10000});
  const out = child.stdout.toString().replaceAll(/untrusted-data-[a-f0-9-]+/g,"untrusted-data-ID");
  const err = child.stderr.toString();
  assert(!err.includes("fixture-password")&&!out.includes("fixture-password"));
  return {status:child.exitCode,out,err};
}
let count = 0, failed = 0;
function check(args:string[],input="") {
  const expected = run(false,["sql",...args],input);
  const actual = run(true,["sql",...args],input);
  try { assert.deepEqual(actual, expected); }
  catch(e) {failed++; console.error(args.join(" "),(e as Error).message.slice(-600));}
  count++;
}
assert.equal(run(true,["vault","init","--no-migrate"]).status,0);
check(["query"]);
check(["query","SELECT 1","--limit","invalid"]);
const path = home+"/sample.db";
const add = run(true,["sql","profile","add","--profile","demo"],"sqlite://"+path+"\n");
assert.equal(add.status,0,add.err);
const query = "SELECT 1 AS id UNION ALL SELECT 2";
for(const limit of ["0","-1","1.9","1row","+1","  1","0002","1e2","no","2","9999999999999999999999"])
  check(["query",query,"--limit",limit]);
for(const input of ["","    ","\ufeff","\ufeff SELECT 4 \ufeff","\u0085","\nSELECT 2\n",query]) check(["query"],input);
const queries = ["\ufeff","\u0085","SELECT 3 AS label, 2 AS '8', 5 AS '2', 4 AS '01'","   ",";","SELECT 1.0 AS n","SELECT 2.5 AS n","SELECT null AS a, true AS b","SELECT 1 AS x, 2 AS x","SELECT x'0041' AS bytes","SELECT 'héllo' AS text","SELECT 12345678901234567 AS n","SELECT 1/0 AS n","SELECT * FROM absent","BAD SQL","SELECT '; commit' AS quoted /* ; */","SELECT 1; SELECT 2"];
queries.push("SELECT 1e-6 AS v, -1.23e-6 AS n, 1e20 AS u, 1e21 AS h, '1e-6' AS literal",
  "SELECT 1 AS x, 2 AS y, 3 AS x");
queries.push(
  "SELECT :name AS a, $test AS b, @var AS c, :name AS again",
  "SELECT ? AS a, ?1 AS b, ?3 AS c", "SELECT ?0", "SELECT ?40000 AS unset",
  "SELECT CAST(x'61ff62' AS TEXT) AS invalid, CAST(x'e282' AS TEXT) AS trailing",
  "SELECT char(0)||'end' AS nul, 'a'||char(0)||'b' AS mid, x'' AS bytes",
  "SELECT '000' AS v UNION ALL SELECT 1 UNION ALL SELECT x'0001' UNION ALL SELECT 2.5 UNION ALL SELECT NULL",
  "SELECT missing_password", "SELECT 1e999 AS positive, -1e999 AS negative, -0.0 AS zero",
  "SELECT sqrt(4) AS root, pow(2,3) AS power, log2(16) AS bits, ceil(1.4) AS c",
  "SELECT sqlite_version() AS version, unistr('\\0041\\+01F33F') AS decoded, unistr_quote(char(10)) AS quoted",
  "SELECT if(1,'ok','bad') AS cond, iif(0,1,0,2,3) AS multi, json_array_insert('[1,3]','$[1]',2) AS arr",
  "SELECT json(jsonb_array_insert('[1,3]','$[1]',2)) AS items",
  "WITH samples(x) AS (VALUES(3),(2),(NULL),(1),(6)) SELECT median(x) AS med, percentile(x,50) AS p, percentile_cont(x,0.5) AS cont, percentile_disc(x,0.5) AS disc FROM samples",
  "WITH samples(x) AS (VALUES(1),(4),(7)) SELECT x, median(x) OVER (ORDER BY x ROWS 1 PRECEDING) AS rolling FROM samples",
  "SELECT percentile(1,101)", "SELECT median('bad')",
  "SELECT sqlite_compileoption_used('ENABLE_STAT4') AS stat4, sqlite_compileoption_used('ENABLE_PREUPDATE_HOOK') AS preupdate, sqlite_compileoption_used('ENABLE_SESSION') AS session, sqlite_compileoption_used('ENABLE_RBU') AS rbu",
  "SELECT soundex('Agentio') AS code",
  "SELECT group_concat(name ORDER BY name) AS functions FROM (SELECT DISTINCT name FROM pragma_function_list)",
  "SELECT name FROM pragma_module_list ORDER BY name",
  "SELECT geopoly_area('[[0,0],[4,0],[4,3],[0,0]]') AS area",
);
// SQLite can change storage class on every row. Duplicate names keep
// their first position but take the value of the last matching column.
queries.push(
  "SELECT x'0022ff' AS '2', zeroblob(4) AS b, x'' AS empty, x'0a' AS 'a\"b'",
  "SELECT 42 AS a, x'ff' AS b UNION ALL SELECT x'0f', 123 UNION ALL SELECT NULL, x''",
  "SELECT x'01' AS a, 2 AS b, 'last' AS a, x'03' AS '1', x'04' AS b",
  "SELECT 1 AS '__proto__', 2 AS 'constructor', 3 AS 'toString', 4 AS '', 5 AS 'a.b'",
  "SELECT 9223372036854775807 AS max, -9223372036854775808 AS min, 9007199254740993 AS large",
);
check(["query","SELECT zeroblob(16384) AS data UNION ALL SELECT x'ff'","--limit","1"]);
check(["query","SELECT zeroblob(1024) AS data UNION ALL SELECT abs(-9223372036854775808)","--limit","1"]);
for(const sql of queries) check(["query",sql]);
for(const sql of [
  "WITH RECURSIVE seq(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM seq WHERE x<10000) SELECT x FROM seq",
  "SELECT 1 AS n UNION ALL SELECT abs(-9223372036854775808)"
])check(["query",sql,"--limit","1"]);
// Both inserts must fire the trigger, including both statements in its body.
function execute(sql:string) {
  const result = run(true, ["sql","query",sql]);
  assert.equal(result.status, 0, result.err);
  return result.out;
}
execute("CREATE TABLE bulk (x INTEGER)");
const returning=run(true,["sql","query","INSERT INTO bulk VALUES (1),(2),(3) RETURNING x","--limit","1"]);
assert.equal(returning.status,0,returning.err);
assert.match(returning.out,/showing first 1 of 3 rows/);
assert.match(execute("SELECT sum(x) AS total FROM bulk"), /"total": 6/);
execute("CREATE TABLE t (x INTEGER)");
execute("CREATE TABLE audit (x INTEGER)");
execute("CREATE TRIGGER log AFTER INSERT ON t BEGIN INSERT INTO audit VALUES (1); INSERT INTO audit VALUES (2); END;");
execute("INSERT INTO t VALUES (1); INSERT INTO t VALUES (2)");
assert.match(execute("SELECT count(*) AS total FROM audit"), /"total": 4/);
assert.match(execute("SELECT 'a;b' AS text; DELETE FROM audit"), /"text": "a;b"/);
assert.match(execute("SELECT count(*) AS total FROM audit"), /"total": 0/);
assert.match(execute("SELECT count(*) AS total FROM t"), /"total": 2/);
assert.equal(run(true,["sql","profile","update","--profile","demo","--read-only"]).status,0);
for(const sql of [...queries,"BEGIN","PRAGMA query_only","CREATE TABLE foo (x integer)","-- comment","SELECT 1; -- ending","SELECT 1; /* x */ SELECT 2"]) check(["query",sql]);
check(["profile","add","--interactive"],"sqlite\n");
// Setup prompts draw differently. Compare the validation result, the file
// actually opened and the queries run through the persisted profile.
function setup(url:string,success=true){
  const args=["sql","profile","add","--profile","connection"];
  function result(native:boolean){
    const r=run(native,args,url+"\n");
    return {status:r.status,validation:r.err.split("Validating connection...").at(-1)};
  }
  const reference=result(false);
  assert.equal(reference.status,success?0:2,url+" "+reference.validation);
  assert.deepEqual(result(true),reference,url);
  count++;
}
const connected=(sql:string)=>check(["query",sql,"--profile","connection"]);
for(const mode of ["ro","rw","ro&mode=rwc","rwc&mode=rw","%72o","unknown","",
  "ro%00","bad%27%22%5C","%08%09%0A%0B%0C%0D%1B%7F%C2%80"]){
  const missing=home+"/missing.db";
  setup("sqlite://"+missing+"?mode="+mode,false);
  assert(!existsSync(missing));
}
// URLSearchParams strips just one leading question mark from the query.
for(const scheme of ["file","sqlite"]){
  const missing=home+"/missing.db";
  for(const mode of ["ro","rw","%72o#fragment","invalid"]){
    setup(scheme+"://"+missing+"??mode="+mode,false);
    assert(!existsSync(missing));
  }
  setup(scheme+"://"+path+"??mode=ro");
  connected("SELECT count(*) AS total FROM t");
  connected("UPDATE t SET x=x");
  setup(scheme+"://"+path+"???mode=invalid");
}
for(const url of ["sqlite://:memory:?mode=ro","sqlite://"+home+"/absent/db"])setup(url,false);
for(const url of [":memory:","sqlite::memory:","file://:memory:","sqlite://:memory:?cache=shared","sqlite://"]){
  setup(url);
  connected("PRAGMA database_list");
  connected("SELECT 1");
}
for(const suffix of ["a%20b","a b","a%2Fb","a#b",":memory:extra","foo?cache=unknown","named?mode=memory"]){
  const url="SQLITE://"+home+"/"+suffix;
  setup(url);
  connected("PRAGMA database_list");
}
assert(!existsSync(home+"/a/b"));
for(const mode of ["ro","rw","rwc","ro&mode=rw","rw&mode=ro","%72o","ro#fragment"]){
  setup("file://"+path+"?mode="+mode);
  connected("SELECT count(*) AS total FROM t");
  connected("UPDATE t SET x=x");
}
setup("sqlite://"+path);
connected("PRAGMA busy_timeout");
connected("PRAGMA foreign_keys");
assert.equal(run(true,["sql","profile","update","--profile","connection","--read-only"]).status,0);
connected("UPDATE t SET x=x");
connected("SELECT 1 AS start");
// Independent files let both CLIs run the same writes. Check persisted rows
// and trigger effects as well as output, especially with a smaller CLI limit.
const files = [home+"/reference.db",home+"/native.db"];
for(const [i,file] of files.entries()){
  const created=run(true,["sql","profile","add","--profile","jobs"+i],"sqlite://"+file+"\n");
  assert.equal(created.status,0,created.err);
}
function jobs(sql:string, ok=true, limit="100"){
  const results=files.map((_,i)=>run(i===1,["sql","query",sql,"--profile","jobs"+i,"--limit",limit]));
  assert.equal(results[0].status===0,ok,sql+" "+results[0].err);
  assert.deepEqual(results[1],results[0],sql);
  count++;
  return results[1].out;
}
function snapshot(file:string){
  const db=new Database(file,{readonly:true});
  try {
    return [db.query("SELECT id, state FROM jobs ORDER BY id").values(),
      db.query("SELECT id FROM audit ORDER BY id").values()];
  } finally {db.close()}
}
jobs("CREATE TABLE jobs(id INTEGER PRIMARY KEY, priority INTEGER, state TEXT)");
jobs("CREATE TABLE audit(id INTEGER)");
jobs("CREATE INDEX jobs_priority ON jobs(priority)");
jobs("CREATE TRIGGER removed AFTER DELETE ON jobs BEGIN INSERT INTO audit VALUES(old.id); END");
jobs("INSERT INTO jobs VALUES(1,8,'new'),(2,7,'new'),(3,9,'new'),(4,7,'new'),(5,1,'new')");
// STAT4 builds create a second statistics table and collect index samples.
jobs("ANALYZE jobs");
jobs("SELECT name FROM sqlite_schema WHERE name LIKE 'sqlite_stat%' ORDER BY name");
jobs("SELECT * FROM sqlite_stat1 ORDER BY tbl,idx");
jobs("EXPLAIN QUERY PLAN SELECT priority FROM jobs WHERE priority=7");
const changed=jobs("UPDATE jobs SET state='running' WHERE state='new' RETURNING id ORDER BY priority DESC, id LIMIT 2 OFFSET 1",true,"1");
assert.match(changed,/showing first 1 of 2 rows/);
jobs("DELETE FROM jobs WHERE state='new' RETURNING id ORDER BY id DESC LIMIT 1");
jobs("DELETE FROM jobs LIMIT 0");
jobs("UPDATE jobs SET state='invalid' ORDER BY id",false);
jobs("DELETE FROM jobs ORDER BY id",false);
jobs("WITH candidates AS (SELECT id FROM jobs WHERE state='new') UPDATE jobs SET state='retry' WHERE id IN candidates ORDER BY id LIMIT 1,1");
jobs("DELETE FROM jobs WHERE state='new' LIMIT 1");
const expected=[[[1,"running"],[2,"running"],[4,"retry"]],[[3],[5]]];
for(const file of files)assert.deepEqual(snapshot(file),expected);
jobs("BEGIN; UPDATE jobs SET state='temporary'; DELETE FROM jobs; ROLLBACK");
jobs("SELECT id FROM jobs ORDER BY id; UPDATE jobs SET state='next' WHERE id=4; SELECT 99 AS extra",true,"2");
for(const file of files)assert.deepEqual(snapshot(file),[[[1,"running"],[2,"running"],[4,"next"]],[[3],[5]]]);
jobs("UPDATE jobs SET state='retry' WHERE id=4; SELECT * FROM absent",false);
jobs("BEGIN; DELETE FROM jobs; BAD SQL; COMMIT",false);
jobs("UPDATE jobs SET state='running' WHERE id=1; SELECT 42 AS hidden");
jobs("SELECT id FROM jobs WHERE 0; SELECT 42 AS hidden");
jobs("SELECT 1; SELECT abs(-9223372036854775808)",false);
for(const [i,file] of files.entries()){
  assert.deepEqual(snapshot(file),expected);
  assert.equal(run(true,["sql","profile","update","--profile","jobs"+i,"--read-only"]).status,0);
}
jobs("UPDATE jobs SET state='bad' ORDER BY id LIMIT 1",false);
jobs("DELETE FROM jobs ORDER BY id DESC LIMIT 1",false);
jobs("SELECT 1; DELETE FROM jobs LIMIT 1",false);
for(const file of files)assert.deepEqual(snapshot(file),expected);
rmSync(home,{force:true,recursive:true});
assert.equal(failed,0);
console.log("Matched "+count+" SQL CLI cases against Bun");
