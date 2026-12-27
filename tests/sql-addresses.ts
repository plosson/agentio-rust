// Run inside tests/servers.sh with the disposable PostgreSQL server.
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";
import {decryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/pg-addresses-");
const phrase="temporary SQL address comparison";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",
  AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
function run(client:string[],args:string[],input=""){
  const p=Bun.spawnSync([...client,...args],{env,stdin:input?Buffer.from(input+"\n"):"ignore",timeout:10000});
  const out=p.stdout.toString().replaceAll(/untrusted-data-[a-f0-9-]+/g,"untrusted-data-ID");
  const err=p.stderr.toString();
  assert(!out.includes("fixture")&&!err.includes("fixture"),"Exposed password");
  assert.equal(p.exitCode,0,err);
  return out;
}
try{
  run(rust,["vault","init","--no-migrate"]);
  const addresses=[
    "pg:5432/test?user=postgres&password=fixture",
    "pg/test?password=fixture",
    "postgres@pg/test?password=fixture",
    "pg:1/test?port=5432&user=postgres&password=fixture",
    "pg:5432/other?dbname=test&user=postgres&password=fixture&application_name=address",
    "postgres:fixture@pg:5432/test",
    "postgres://pg/test?password=fixture",
  ];
  for(const [index,url] of addresses.entries()){
    const name="address"+index;
    const add=["sql","profile","add","--profile",name,"--read-only"];
    // Bun displays the password of an opaque URL. Skip that setup
    // comparison and always leave the Rust-written profile for queries.
    const expectedSetup=url.startsWith("postgres:fixture@")?undefined:run(bun,add,url);
    const actual=run(rust,add,url);
    if(expectedSetup!==undefined)assert.equal(actual,expectedSetup);
    const query=["sql","query","SELECT current_user AS role, current_database() AS db, current_setting('application_name') AS app","--profile",name];
    const expected=run(bun,query);
    assert.match(expected,/"db": "test"/);
    assert.equal(run(rust,query),expected);
  }
  const vault=JSON.parse(await decryptVault(readFileSync(home+"/vault.enc","utf8"),phrase));
  for(const [i,url] of addresses.entries()){
    const profile=vault.credentials.sql["address"+i];
    assert.equal(profile.url,url);
    assert(!profile.displayName.includes("fixture"));
    if(url.startsWith("postgres:fixture@"))assert.equal(profile.displayName,"database");
  }
  const status=run(rust,["status","--json"]);
  assert.deepEqual(JSON.parse(status),JSON.parse(run(bun,["status","--json"])));
  assert(JSON.parse(status).services.sql.every((row:any)=>row.status==="ok"));
  console.log("Matched PostgreSQL setup, persisted queries and status for",addresses.length,"addresses");
}finally{rmSync(home,{recursive:true,force:true})}
