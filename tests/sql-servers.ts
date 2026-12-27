// Run only inside tests/servers.sh with the two throwaway database servers.
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/server-sql-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_TOKEN:"",
  AGENTIO_PASSPHRASE:"disposable database test passphrase",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
function run(native:boolean,args:string[],input="",status=0){
  const cmd=native?["./target/release/agentio"]:["bun","../src/index.ts"];
  const child=Bun.spawnSync([...cmd,...args],{env,stdin:input?Buffer.from(input):"ignore",timeout:12000});
  const err=child.stderr.toString();
  assert.equal(child.exitCode,status,args.join(" ")+" "+err);
  return {out:child.stdout.toString().replaceAll(/untrusted-data-[a-f0-9-]+/g,"untrusted-data-ID"),err};
}
const pg=[
  String.raw`SELECT '{"s":"\ud800","low":"\uDFFF","face":"\ud83d\ude00"}'::json AS val`,
  String.raw`SELECT '{"\udfff":"\u0000d800","foo":"\ud800","str":"\\ud800","2":1e400,"1":1.00}'::json AS val, '"\u0000d800"'::json AS literal`,
  String.raw`SELECT ARRAY[['"\ud800"'::json,NULL],['[{"name":"\udfff"}]'::json,'true'::json]] AS items, decode('00ff','hex') AS data`,
  String.raw`SELECT '{"dup":"old","dup":"\ud800","\udff0":"\ud800","\u0000dff0":"ok"}'::json AS obj`,
  String.raw`SELECT (repeat('{"next":',140)||'"\udfff"'||repeat('}',140))::json AS nested`,
  "SELECT decode(repeat('00ff',8192),'hex') AS data, ''::bytea AS empty",
  "SELECT ARRAY[[decode('0022ff','hex'),NULL],[''::bytea,'abc'::bytea]] AS data",
  "SELECT 'abc'::bytea AS x, 1 AS y, decode('ff','hex') AS x, '123'::bytea AS \"1\"",
  "SELECT ARRAY['1'::xid8,'9223372036854775808'::xid8] AS ids, '42'::xid8 AS x",
  "SELECT ARRAY['1:2:'::pg_snapshot] AS snap, ARRAY['$.a'::jsonpath,NULL] AS paths",
  "SELECT ARRAY['aa:bb:cc:dd:ee:ff:00:11'::macaddr8] AS macs, ARRAY['(1,2)'::point] AS pts, ARRAY['{1,2,3}'::line] AS lines",
  "SELECT ARRAY['hi'::char(5),'a'::char(5)] AS padded, ARRAY['a'::\"char\"] AS chars, 'a'::\"char\" AS ch",
  "SELECT ARRAY[ROW(1,2),ROW(3,4)] AS rows, ROW(1,2) AS rec",
  "SELECT ARRAY[1.23::float4,-0.0::float4, 1.0e-38::float4] AS floats, ARRAY[0.000000000000123::float8] AS doubles",
  "SELECT ARRAY['null'::json,'true'::json,'123'::json,'{\"name\":\"a,b\"}'::json] AS data",
  "SELECT ARRAY['2001-02-04'::date,'infinity'::date,'-infinity'::date] AS d",
  "SELECT E'it\\'s; still a string' AS text",
  "SELECT current_setting('extra_float_digits') AS precision, current_setting('DateStyle') AS style, current_setting('client_min_messages') AS messages",
  "SELECT ARRAY[NULL::xid8] AS empty, ARRAY[NULL::pg_snapshot] AS snap",
  `SELECT '{"over":1e400,"under":1e-500,"literal":"1e400"}'::json AS nested, '[-1e400]'::jsonb AS numbers`,
  `SELECT ARRAY['[1e400]'::json, NULL, '{"n":5}'::json] AS items, ARRAY['[1e400]'::jsonb] AS big`,
  `SELECT ('{"data":'||repeat('[',130)||'{"n":1e400}'||repeat(']',130)||'}')::json AS nested`,
  `SELECT (repeat('{"next":',140)||'true'||repeat('}',140))::jsonb AS obj`,
  "SELECT '0001-01-01'::date AS early, '0099-11-02'::date as late, '0001-01-01 BC'::date AS bc",
  "SELECT '10000-01-02'::date AS d, '250000-01-01'::timestamp AS future, '300000-01-01'::date AS outside",
  "SELECT '2020-03-29'::date AS d, '2020-03-29 03:00:00'::timestamp AS dt,'2020-03-29 03:00:00+02'::timestamptz AS at",
  "SELECT '1969-12-31 23:59:59.999999'::timestamp AS epoch, '2000-01-01 00:00:00.123999'::timestamp AS after",
  "SELECT ARRAY[1::money,2::money] as fees, ARRAY['a'::name,'test'] as names, ARRAY['now'::regproc] as procs,ARRAY['x'::xml] AS docs",
  "SELECT '1 2 3'::int2vector AS vec,'1 2'::oidvector AS ids, ARRAY[1::smallint,2] AS vals",
  "SELECT ARRAY['de03987a-b6ac-4bd9-beca-d97882e68fca'::uuid] as uuids, ARRAY['127.0.0.1'::inet] AS ips, ARRAY['(1,8]'::int4range] AS ranges",
  "SELECT 1e-6::float AS v, 1e-7::real AS n, 1e20::float AS u, 1e21::float AS h",
  "SELECT 1 AS x, 2 AS x, 3 AS y, 4 AS x",
  "SELECT '0002-01-01 BC'::date AS bc, '10000-03-01 01:02:03.456789+04'::timestamptz as future, '275760-09-13 00:00:00'::timestamp as max, '275760-09-13 00:00:00.001'::timestamp as over",
  "SELECT ARRAY['(1,2)'::tid] as t,ARRAY['1'::xid] as x,ARRAY['42'::cid] as c,ARRAY['1 2'::int2vector] as v, ARRAY['1 2'::oidvector] as o",
  "SELECT ARRAY['pg_type'::regclass] as a, ARRAY['int4'::regtype] as b,ARRAY['public'::regnamespace] as c, ARRAY['abc'::refcursor] as d,ARRAY['abc'::tsvector] as e,ARRAY['foo'::tsquery] as f, ARRAY['postgres'::regrole] as g",
  "SELECT '{[1,3),[6,9)}'::int4multirange AS ranges, ARRAY['{}'::int8multirange, NULL] AS sets",
  "SELECT ARRAY['{[1,2)}'::int4multirange] as m,ARRAY['0/01234567'::pg_lsn] as l, ARRAY['1:2:'::txid_snapshot] AS snap",
  "SELECT '2001-02-03 04:05:06.789 BC'::timestamp as a, '0044-01-10 23:59:59+00 BC'::timestamptz as b",
  "SELECT '4294967295'::xid AS x, '4294967295'::cid AS c, ARRAY['4294967295'::xid] AS ids",
  "SELECT '[0.000001,1e20,-1e-6,1e-7,1e21,{\"x\":0.000001}]'::json AS nested",
  "SELECT '{\"a\":[1.00,-0.0,9007199254740993],\"z\":1.0,\"1\":1}'::json AS obj, 1 AS \"9\", 2 AS \"3\"",

  "SELECT ARRAY[[1,2],[3,4]] AS matrix, ARRAY[ARRAY['foo','hello,there'],ARRAY[NULL,'NULL']] AS names",
  "SELECT ARRAY['','{braces}', 'a\"b', 'back\\slash', 'NULL', NULL, '東京'] AS phrases, ARRAY[]::int[] AS empty",
  "SELECT '2 years 1 day 3 hours'::interval AS i, point(2,3) AS p, '(1,8]'::int4range AS r,'(2,5),(3,9)'::box AS b, '127.0.0.1'::inet AS ip, '10.0.0.0/8'::cidr AS subnet",
  "SELECT '11:20:30.120+04'::timetz AS tz, '110'::bit(3) AS b, ARRAY['00:00:00+02'::timetz,NULL] AS times, ARRAY['1 hour'::interval,'1 day'::interval] AS delays",
  "SELECT 'infinity'::timestamp AS high, '-infinity'::date AS low, 'hello'::char(7) AS label, ARRAY[1::oid,2::oid] AS ids",
  "SELECT ARRAY[1::real, 'NaN'::real] AS f, '[2:3]={5,6}'::int[] AS custom",
  "SELECT ARRAY['(2,1),(3,4)'::box,'(1,1),(2,2)'::box] AS boxes",
  "SELECT '2026-03-01 11:15:17.999999-02'::timestamptz as t, '{{1,2},{3,NULL}}'::bigint[] AS n",
  "SELECT 0.000::numeric AS zero, 1.200000::numeric AS price, ARRAY['NaN'::numeric,'Infinity'::numeric,'-Infinity'::numeric] AS special",
  "SELECT 485::bigint AS n, 9007199254740993::bigint AS big, 12.3400::numeric AS dec, 1.234::real AS f, 1.0::float AS x",
  "SELECT '2026-02-01'::date AS d, '2026-02-01 11:15:17.88888'::timestamp AS dt, '2026-02-01 11:15:17+07'::timestamptz AS tz, '11:15:17.120'::time AS t",
  "SELECT decode('0041ff','hex') AS bytes, ARRAY[1,NULL,3] AS ns, ARRAY[true,false] as flags, ARRAY['hello','x'] AS words, ARRAY[1.23,2.1] AS prices",
  "SELECT ARRAY[1::bigint,2] AS n, ARRAY[1.20::numeric, null, 2.00] as d,ARRAY['2021-12-01'::date] AS dd, ARRAY['2020-01-01 10:11:12'::timestamp] as ts,ARRAY[decode('0061','hex')] as b",
  "SELECT 1::oid AS id, 'Infinity'::float AS x, NULL::jsonb AS maybe, 'de03987a-b6ac-4bd9-beca-d97882e68fca'::uuid AS u",
  "SELECT '{\"a\":true}'::jsonb AS obj, ARRAY['{}'::jsonb,NULL,'[1,2]'::jsonb] AS data, 'hello'::varchar AS label",
];
const my=[
  "SELECT REPEAT(x'00ff',8192) AS data, UNHEX('') AS empty_bytes",
  "SELECT x'01' AS x, 1 AS y, x'ff' AS x, x'0002' AS \"1\"",
  "SELECT 2147483647 AS i, 2147483648 AS j, -2147483649 AS k, 4294967296 AS n,18446744073709551615 AS u",
  "SELECT CAST(2147483648 AS SIGNED) AS s, CAST(2147483648 AS UNSIGNED) AS u, CAST(-1 AS UNSIGNED) AS big",
  "SELECT 1e-40 AS tiny, CAST(1.234567890123 AS FLOAT) AS f, CAST(1.234567890123 AS DOUBLE) AS d",
  "SELECT CAST(1 AS JSON) AS n, CAST('null' AS JSON) AS nul, JSON_ARRAY(true, false, 5.2) AS vals",
  "SELECT b'0' AS z, b'1' AS a, b'111111111' AS b, _binary'hello' AS raw",
  "SELECT 1/0 AS divzero, CAST('bad' AS DATE) AS dat",
  "SELECT 'it\\'s; still a string' AS phrase",
  "SELECT @@session.time_zone as zone, @@session.character_set_connection AS encoding, @@session.collation_connection AS coll",
  "SELECT CAST('hi' AS CHAR CHARACTER SET binary) AS data, CAST('hi' AS CHAR) AS words",
  "SELECT ST_AsBinary(ST_GeomFromText('POINT(0 1)')) AS wkb",
  "SELECT * FROM extra_types",
  "SELECT 1 AS \"__proto__\", 2 AS \"constructor\", 3 AS \"abc.def\"",
  "SELECT 'A' = 'A ' AS same, 'ß' = 's' AS equiv, 'Æ'='AE' AS ligature",
  "SELECT @@sql_mode AS mode, @@session.transaction_isolation AS isolation, @@session.autocommit AS ac",
  "SELECT 0 || 1 AS bool_or, 0 || 0 AS both_false",
  "SELECT id, d, dt, ts FROM legacy_dates ORDER BY id",
  "SELECT CAST('2020-03-29' AS DATE) AS d, CAST('2020-03-29 03:00:00' AS DATETIME) AS dt",
  "SELECT CAST('0000-00-00' AS DATE) AS d, CAST('0000-00-00 00:00:00' AS DATETIME) AS dt",
  "SELECT CAST('0001-02-03' AS DATE) AS d, CAST('0100-01-01' AS DATE) AS d2",
  "SELECT 1e-6 AS v, 1e-7 AS n, 1e20 AS u, 1e21 AS h",
  "SELECT 1 AS x, 2 AS x, 3 AS y, 4 AS x",
  "SELECT ST_GeomFromText('POINT(1 1)') AS shape",
  "SELECT CAST('hello' AS BINARY(8)) AS raw, x'ff00' AS val, CAST(18446744073709551615 AS UNSIGNED) AS u",
  "SELECT CAST('11:15:17.120' AS TIME(3)) AS t, CAST('-04:11:12.000' AS TIME(3)) AS negative, CAST('00:00:00' AS TIME(6)) AS t0",
  "SELECT CAST('838:59:59' AS TIME) AS maximum, CAST('-131:43:02.201000' AS TIME(6)) AS negative, 0.0000 AS zero",
  "SELECT CAST('{\"a\":[1.00,-0.0,9007199254740993],\"z\":1.0,\"1\":1}' AS JSON) AS obj",

  "SELECT 485 AS n, 9007199254740993 AS big, 12.3400 AS d, TRUE AS flag",
  "SELECT CAST('2026-02-01' AS DATE) AS dat, CAST('2026-02-01 11:15:17.88888' AS DATETIME(5)) AS dt, CAST('01:15:17' AS TIME) AS t",
  "SELECT UNHEX('0041ff') AS bytes, JSON_OBJECT('a',1) AS obj, b'101' as bits",
  "SELECT * FROM typed_rows ORDER BY i",
];
let count=0;
try{
  run(true,["vault","init","--no-migrate"]);
  // The PostgreSQL fixture has no server certificate. A required mode
  // must fail during setup, before a usable profile can be written.
  for(const mode of ["ssl=true","tls=1","SSL_MODE=required","ssl-mode=VERIFY_IDENTITY",
      "sslmode=verify_ca","ssl=true&sslmode=disable"]){
    const args=["sql","profile","add","--profile","no-tls"];
    const input="postgres://postgres:fixture@pg:5432/test?"+mode+"\n";
    const expected=run(false,args,input,2);
    assert.match(expected.err,/Server does not support SSL/);
    assert.deepEqual(run(true,args,input,2),expected,mode);
    count++;
  }
  // MySQL supplies a self-signed chain. Verification must reject it.
  for(const mode of ["ssl_mode=verify_ca","ssl=verify-full","sslmode=verify-identity&tls=true"]){
    const args=["sql","profile","add","--profile","untrusted"];
    const input="mysql://demo:fixture@my:3306/test?"+mode+"\n";
    for(const native of [false,true]){
      const failure=run(native,args,input,2);
      assert(!failure.err.includes("fixture"));
      // rustls reports an unknown issuer without distinguishing a
      // self-signed root from an omitted issuer.
      assert.match(failure.err,native ? /unable to verify the first certificate/ : /self signed certificate in certificate chain/);
    }
    count++;
  }
  for(const [name,url,queries] of [
    ["pgfields","postgres://ignored:unused@pg:1/other?USER=postgres&user=ignored&password=fixture&dbname=test&PORT=5432.0&port=1",[
      "SELECT current_user AS name, current_database() AS db, inet_server_port() AS port",
    ]],
    ["pgencoded","postgres://%FF:unused@pg:1/%FE?user=postgres&password=fixture&dbname=test&port=0x1538",[
      "SELECT current_user AS name, current_database() AS db, inet_server_port() AS port",
    ]],
    ["myfields","mysql://demo:fixture@my:3306/test?user=ignored&password=unused&dbname=other&port=1",[
      "SELECT current_user() AS name, database() AS db, @@port AS port",
    ]],
    ["pgprefer","postgres://postgres:fixture@pg:5432/test?ssl_mode=preferred",[
      "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
    ]],
    ...["ssl=false","tls=TRUE","sslmode=require","ssl-mode=preferred","SSL_MODE=allow"].map((mode,i)=>
      ["mytls"+i,"mysql://demo:fixture@my:3306/test?"+mode,["SHOW SESSION STATUS LIKE 'Ssl_version'"]] as const),
    ["postgres","postgres://postgres:fixture@pg:5432/test",pg],
    ["settings","postgres://postgres:fixture@pg:5432/test?search_path=team&search_path=public&TimeZone=Asia%2FKathmandu&statement_timeout=3500&extra_float_digits=0&DateStyle=ISO%2C+DMY&application_name=agentio+test&application_name=second&connect_timeout=4&ssl=false",[
      "SELECT current_setting('application_name') AS app, current_setting('TimeZone') AS zone, current_setting('search_path') AS path, current_setting('statement_timeout') AS timeout, current_setting('extra_float_digits') AS precision, current_setting('DateStyle') AS style",
      "SELECT value FROM selected_schema",
      "SELECT '02/03/2024'::date AS d, '2024-01-01 01:02:03'::timestamptz AS moment",
    ]],
    ["options","postgres://postgres:fixture@pg:5432/test?options=-c+search_path%3Dteam&agentio.fixture=one%26two%3Dthree&max=3&idle_timeout=3&prepare=false",[
      "SELECT value, current_setting('agentio.fixture') AS custom FROM selected_schema",
    ]],
    ["pgpool","postgres://postgres:fixture@pg:5432/test?max=1&idle_timeout=0.5&max_lifetime=60&connect_timeout=3",[
      "SELECT 12 AS value",
    ]],
    ["pgtimeout","postgres://postgres:fixture@pg:5432/test?connect_timeout=0.5",[
      "SELECT 12 AS value FROM pg_sleep(0.7)",
    ]],
    ["localtime","postgres://postgres:fixture@pg:5432/localtime_test",[
      "SELECT current_setting('TimeZone') AS zone, current_setting('DateStyle') AS style, '02/03/2024'::date AS d, '2024-01-01 01:02:03'::timestamptz AS moment, extract(hour FROM '2024-01-01 01:02:03+00'::timestamptz) AS hour",
      "SELECT ARRAY['2020-03-29 01:00:00'::timestamptz, '1980-01-01 03:00:00'::timestamptz] AS dates",
    ]],
    ["mysql","mysql://demo:fixture@my:3306/test",my],
    ["mypool","mysql://demo:fixture@my:3306/test?max=1&idle_timeout=0.5&max_lifetime=60&connect_timeout=3",[
      "SELECT 12 AS value",
    ]],
    ["mytimeout","mysql://demo:fixture@my:3306/test?connect_timeout=0.5",[
      "SELECT SLEEP(0.7) AS value",
    ]],
    ["mysqloptions","mysql://demo:fixture@my:3306/test?charset=utf8mb4&collation=utf8mb4_bin&timezone=%2B02%3A00",[
      "SELECT @@session.time_zone as zone, @@session.character_set_connection AS encoding, @@session.collation_connection AS coll, 'A' = 'a' AS same",
    ]],
    ["mysql2","mysql2://demo:fixture@my/test?sslmode=require",[
      "SELECT DATABASE() AS db, CURRENT_USER() AS account",
      "SHOW SESSION STATUS LIKE 'Ssl_version'",
      ...my.slice(-2)
    ]],
    ["uppermysql2","MYSQL2://demo:fixture@my:3306/test",my.slice(-2)],
    ["mariadb","mariadb://demo:fixture@my:3306/test",my.slice(-2)],
    ["upper","MYSQL://demo:fixture@my:3306/test",my.slice(-2)],
    ["upperpg","POSTGRESQL://postgres:fixture@pg:5432/test",pg.slice(-2)]
  ] as const){
    run(true,["sql","profile","add","--profile",name],url+"\n");
    if(name==="postgres"){
      run(true,["sql","query","CREATE SCHEMA team; CREATE TABLE team.selected_schema AS SELECT 1 AS value; CREATE TABLE public.selected_schema AS SELECT 2 AS value","--profile",name]);
      for(const field of ["schema=public","nonexistent_option=123","options%5Bsearch_path%5D=team"]){
        const args=["sql","profile","add","--profile","bad-setting"];
        const input=url+"?"+field+"\n";
        const expected=run(false,args,input,2);
        const actual=run(true,args,input,2);
        assert(!actual.err.includes("fixture") && !actual.err.includes("postgres://postgres:"));
        assert.deepEqual(actual.err.split("Validating connection...").at(-1),expected.err.split("Validating connection...").at(-1));
        count++;
      }
      for(const sql of [
        ...["SQL, DMY","German","Postgres, MDY"].map(style=>
          `SET DateStyle TO '${style}'; SELECT DATE '2024-12-30' AS d, ARRAY[DATE '2024-01-03'] AS dates, TIMESTAMP '2024-01-03 04:05:06.789' AS t, 42 AS n`),
        ...["Asia/Kathmandu","America/New_York"].map(zone=>
          `SET TIME ZONE '${zone}'; SELECT '1800-01-01 00:00:01.123456+00'::timestamptz AS t, ARRAY['1799-12-31 23:59:59+00'::timestamptz] AS dates`)
      ]){
        const args=["sql","query",sql,"--profile",name];
        assert.deepEqual(run(true,args),run(false,args));
        count++;
      }
      for(const sql of [
        "SET bytea_output='escape'; SELECT decode('00ab415c','hex') AS b",
        "SELECT i, CASE WHEN i=2 THEN 'a'::bytea END AS b, set_config('bytea_output','escape',false) FROM generate_series(1,2) i"
      ]){
        for(const limit of ["1","100"]){
          const args=["sql","query",sql,"--profile",name,"--limit",limit];
          assert.deepEqual(run(true,args,"",5),run(false,args,"",5));
          count++;
        }
      }
    }
    if(name==="mysql" || name==="postgres")for(const sql of [
        ...(name==="postgres"?[String.raw`SELECT '{"k":"\udfff"}'::json AS a; SELECT ARRAY['["\ud800"]'::json] AS b`]:[]),
        name==="mysql"?"SELECT x'00ff' AS data; SELECT x'0141' AS data":"SELECT decode('00ff','hex') AS data; SELECT ARRAY['abc'::bytea,NULL] AS data",
        "CREATE TEMPORARY TABLE work(id int); INSERT INTO work VALUES (1),(2); SELECT * FROM work ORDER BY id",
        "SELECT 1 AS x UNION ALL SELECT 2;", "SELECT 1 AS one; SELECT 2 AS two", "SELECT 1 AS x; SELECT 2 AS y WHERE FALSE; SELECT 3 AS z",
        "SELECT 1 as x WHERE FALSE; SELECT 2 as y WHERE FALSE", "SELECT 1 AS x UNION ALL SELECT 2; SELECT 3 AS y"]){
      for(const limit of ["1","100"]){
        const args=["sql","query",sql,"--profile",name,"--limit",limit];
        assert.deepEqual(run(true,args),run(false,args));
        count++;
      }
    }
    if(name==="mysql"){
      for(const sql of [
        "CREATE TABLE extra_types (s SET('one','two'), t TINYINT(1), n TINYINT UNSIGNED, m MEDIUMINT UNSIGNED, b BIT(9), f FLOAT, d DECIMAL(32,10), e ENUM('abc','xyz'), fixed CHAR(10), raw VARBINARY(10), txt TEXT); INSERT INTO extra_types VALUES ('one,two',1,255,16777215,511,1.234567890123,15.1234,'abc','space   ',X'0000ff','some text'),('two',-1,0,0,1,-1.23e-6,0,'xyz','',X'','')",
        "CREATE TABLE legacy_dates(id INT, d DATE, dt DATETIME(6), ts TIMESTAMP(6))",
        `SET sql_mode='ALLOW_INVALID_DATES'; INSERT INTO legacy_dates VALUES
          (1,'0000-00-00','0000-00-00 00:00:00','0000-00-00 00:00:00'),
          (2,'2024-00-15','2024-01-00 12:34:56.100023',NULL),
          (3,'2023-02-29','2024-02-31 13:15:44','2020-03-29 03:00:00.123999'),
          (4,'0000-01-01','1969-12-31 23:59:59.999999','2000-01-01 01:00:00'),
          (5,NULL,NULL,NULL)`,
        "CREATE TABLE typed_rows (i BIGINT, u BIGINT UNSIGNED, f FLOAT, b BINARY(3), t TIMESTAMP(6), j JSON, flag BIT(1), bits BIT(2), y YEAR, label ENUM('yes','no'), enabled BOOL)",
        "INSERT INTO typed_rows VALUES (2147483648,4294967295,1.34,x'0001ff','2022-01-01 10:20:30.123999','[1,2]',1,1,2024,'yes',2),(-2147483648,4294967296,NULL,NULL,NULL,NULL,0,3,2000,'no',0)"
      ])run(true,["sql","query",sql,"--profile",name]);
    }
    for(const readOnly of [false,true]){
      if(readOnly)run(true,["sql","profile","update","--profile",name,"--read-only"]);
      if(name==="mysql" || name==="postgres"){
        for(const sql of ["SELECT * FROM missing_table","SELECT no_such_column","SELEC 1"]){
          const args=["sql","query",sql,"--profile",name];
          assert.deepEqual(run(true,args,"",5),run(false,args,"",5));
          count++;
        }
      }
      for(const sql of queries){
        const args=["sql","query",sql,"--profile",name];
        const expected=run(false,args);
        if(name.startsWith("mytls")){
          if(name==="mytls0")assert.match(expected.out,/"Value": ""/);
          else assert.match(expected.out,/"Value": "TLSv/);
        }
        assert.deepEqual(run(true,args),expected);
        count++;
      }
    }
  }
  console.log("Matched",count,"PostgreSQL and MySQL query outcomes with Bun, including read-only transactions");
}finally{rmSync(home,{recursive:true,force:true})}
