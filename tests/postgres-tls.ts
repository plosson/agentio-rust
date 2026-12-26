// The server uses a disposable CA and a certificate valid only for "pg".
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
assert(existsSync("/.dockerenv"));
const home = mkdtempSync("/tmp/postgres-tls-");
const ca = home + "/root.pem";
const rust = ["./target/release/agentio"], bun = ["bun", "../src/index.ts"];
function run(cmd:string[], args:string[], input="") {
  const dir = home + (cmd === rust ? "/native" : "/reference");
  const env = {...process.env, HOME:dir, AGENTIO_HOME:dir+"/config", NODE_ENV:"test",
    AGENTIO_TOKEN:"", AGENTIO_NO_AUTO_UPDATE:"1", AGENTIO_PASSPHRASE:"temporary TLS test vault"};
  const result = Bun.spawnSync([...cmd,...args],{env, stdin:input?Buffer.from(input+"\n"):"ignore", timeout:10000});
  const err = result.stderr.toString(), out = result.stdout.toString().replaceAll(/untrusted-data-[a-f0-9-]+/g,"untrusted-data-ID");
  assert.doesNotMatch(err+out,/fixture|postgres:\/\/postgres/);
  return {code:result.exitCode,out,err};
}
try {
  const pem = await Bun.stdin.text();
  assert.match(pem,/BEGIN CERTIFICATE/);
  writeFileSync(ca,pem);
  for (const cmd of [rust,bun]) assert.equal(run(cmd,["vault","init","--no-migrate"]).code,0);
  let count = 0;
  for (const [host,mode,reason] of [
    ["pg","ssl=true",""],
    ["pg","sslrootcert="+ca,""],
    ["pg-other","sslrootcert="+ca+"&sslmode=verify-ca",""],
    ["pg-other","sslrootcert="+ca,"Hostname/IP does not match certificate's altnames"],
    ["pg","sslmode=verify-full","unable to verify the first certificate"],
    ["pg","sslmode=verify-ca","unable to verify the first certificate"],
    ["pg","sslrootcert=system","unable to verify the first certificate"],
    ["pg","sslrootcert="+home+"/missing","Unable to access caFile path"],
    ["pg","sslkey="+home+"/missing","Unable to access keyFile path"],
    ["pg","sslcert="+home+"/missing","Unable to access certFile path"],
  ]){
    const url="postgres://postgres:fixture@"+host+":5432/test?"+mode;
    const profile="tls"+count, args=["sql","profile","add","--profile",profile];
    const expected=run(bun,args,url);
    assert.equal(expected.code,reason?2:0,expected.err);
    assert(expected.err.includes(reason),expected.err);
    assert.deepEqual(run(rust,args,url),expected,mode);
    if(!reason){
      const query=["sql","query","SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()","--profile",profile];
      const result=run(bun,query);
      assert.equal(result.code,0,result.err);
      assert.match(result.out,/"ssl": true/);
      assert.deepEqual(run(rust,query),result);
    }
    count++;
  }
  console.log("Matched",count,"PostgreSQL TLS setup cases and verified encrypted sessions");
} finally {
  rmSync(home,{recursive:true,force:true});
}
