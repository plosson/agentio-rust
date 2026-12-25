// Run only inside tests/servers.sh with the two throwaway database servers.
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/server-sql-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_TOKEN:"",
  AGENTIO_PASSPHRASE:"disposable database test passphrase",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
function run(native:boolean,args:string[],input=""){
  const cmd=native?["./target/release/agentio"]:["bun","../src/index.ts"];
  const child=Bun.spawnSync([...cmd,...args],{env,stdin:input?Buffer.from(input):"ignore",timeout:12000});
  const err=child.stderr.toString();
  assert.equal(child.exitCode,0,args.join(" ")+" "+err);
  return {out:child.stdout.toString().replaceAll(/untrusted-data-[a-f0-9-]+/g,"untrusted-data-ID"),err};
}
const pg=[
  "SELECT 0.000::numeric AS zero, 1.200000::numeric AS price, ARRAY['NaN'::numeric,'Infinity'::numeric,'-Infinity'::numeric] AS special",
  "SELECT 485::bigint AS n, 9007199254740993::bigint AS big, 12.3400::numeric AS dec, 1.234::real AS f, 1.0::float AS x",
  "SELECT '2026-02-01'::date AS d, '2026-02-01 11:15:17.88888'::timestamp AS dt, '2026-02-01 11:15:17+07'::timestamptz AS tz, '11:15:17.120'::time AS t",
  "SELECT decode('0041ff','hex') AS bytes, ARRAY[1,NULL,3] AS ns, ARRAY[true,false] as flags, ARRAY['hello','x'] AS words, ARRAY[1.23,2.1] AS prices",
  "SELECT ARRAY[1::bigint,2] AS n, ARRAY[1.20::numeric, null, 2.00] as d,ARRAY['2021-12-01'::date] AS dd, ARRAY['2020-01-01 10:11:12'::timestamp] as ts,ARRAY[decode('0061','hex')] as b",
  "SELECT 1::oid AS id, 'Infinity'::float AS x, NULL::jsonb AS maybe, 'de03987a-b6ac-4bd9-beca-d97882e68fca'::uuid AS u",
  "SELECT '{\"a\":true}'::jsonb AS obj, ARRAY['{}'::jsonb,NULL,'[1,2]'::jsonb] AS data, 'hello'::varchar AS label",
];
const my=[
  "SELECT 485 AS n, 9007199254740993 AS big, 12.3400 AS d, TRUE AS flag",
  "SELECT CAST('2026-02-01' AS DATE) AS dat, CAST('2026-02-01 11:15:17.88888' AS DATETIME(5)) AS dt, CAST('01:15:17' AS TIME) AS t",
  "SELECT UNHEX('0041ff') AS bytes, JSON_OBJECT('a',1) AS obj, b'101' as bits",
  "SELECT * FROM typed_rows ORDER BY i",
];
let count=0;
try{
  run(true,["vault","init","--no-migrate"]);
  for(const [name,url,queries] of [
    ["postgres","postgres://postgres:fixture@pg:5432/test",pg],
    ["mysql","mysql://demo:fixture@my:3306/test",my]
  ] as const){
    run(true,["sql","profile","add","--profile",name],url+"\n");
    if(name==="mysql"){
      for(const sql of [
        "CREATE TABLE typed_rows (i BIGINT, u BIGINT UNSIGNED, f FLOAT, b BINARY(3), t TIMESTAMP(6), j JSON)",
        "INSERT INTO typed_rows VALUES (2147483648,4294967295,1.34,x'0001ff','2022-01-01 10:20:30.123999','[1,2]'),(-2147483648,4294967296,NULL,NULL,NULL,NULL)"
      ])run(true,["sql","query",sql,"--profile",name]);
    }
    for(const readOnly of [false,true]){
      if(readOnly)run(true,["sql","profile","update","--profile",name,"--read-only"]);
      for(const sql of queries){
        const args=["sql","query",sql,"--profile",name];
        const expected=run(false,args);
        assert.deepEqual(run(true,args),expected);
        count++;
      }
    }
  }
  console.log("Matched",count,"PostgreSQL and MySQL result sets with Bun, including read-only transactions");
}finally{rmSync(home,{recursive:true,force:true})}
