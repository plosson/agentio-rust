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
function run(cmd:string[],args:string[],input?:string,env=environment(cmd)){
  const result=Bun.spawnSync([...cmd,...args],{env,stdin:input===undefined?"ignore":Buffer.from(input+"\n"),timeout:10000});
  let out=result.stdout.toString(),err=result.stderr.toString();
  for(const secret of ["fake@secret","fake%40secret","postgres://demo","mysql://demo"]){
    assert(!out.includes(secret)&&!err.includes(secret),"diagnostics leaked connection material");
  }
  return {status:result.exitCode,out,err};
}
try{
  for(const cmd of [rust,reference])assert.equal(run(cmd,["vault","init","--no-migrate"]).status,0);
  const invalid=[
    "us%:fake%40secret@127.0.0.1:1/db",
    "us%2:fake%40secret@127.0.0.1:1/db",
    "us%xx:fake%40secret@127.0.0.1:1/db",
    "us%FE:fake%40secret@127.0.0.1:1/db",
    "demo:fake%40secret%FF@127.0.0.1:1/db",
    "demo:fake%40secret@127.0.0.1:1/db%ED%A0%80",
    "demo:fake%40secret@127.0.0.1:1/db?application_name=test%00name",
    "us%00er:fake%40secret@127.0.0.1:1/db",
    "demo:fake%40secret%00@127.0.0.1:1/db",
    "demo:fake%40secret@127.0.0.1:1/db%00",
    "demo:fake%40secret@127.0.0.1:0/db",
    "demo:fake%40secret@127.0.0.1:1/db?user=u%00x",
    "demo:fake%40secret@127.0.0.1:1/db?password=x%00x",
    "demo:fake%40secret@127.0.0.1:1/db?dbname=a%00b",
  ].flatMap(authority=>["postgres","mysql"].map(s=>s+"://"+authority));
  for(const scheme of ["MSSQL","pg","postgresql+psycopg","sqlite3","mysql+mysqlconnector"]){
    invalid.push(scheme+"://demo:fake%40secret@127.0.0.1:1/db");
  }
  // Imported connections can be used without going through setup.
  Object.assign(process.env,environment(reference));
  const {updateVault}=await import("../../src/vault/vault");
  await updateVault(v=>{
    v.config.profiles.sql=invalid.map((_,i)=>({name:"bad"+i}));
    v.credentials.sql=Object.fromEntries(invalid.map((url,i)=>["bad"+i,{url}]));
  });
  const compareSaved=(args:string[])=>{
    const expected=run(reference,args);
    assert.deepEqual(run(rust,args,undefined,environment(reference)),expected,args.join(" "));
  };
  compareSaved(["status","--json"]);
  for(const i of invalid.keys())compareSaved(["sql","query","SELECT 1","--profile","bad"+i]);
  await updateVault(v=>{delete v.config.profiles.sql;delete v.credentials.sql});
  for(const url of invalid){
    const args=["sql","profile","add","--profile","invalid"];
    const expected=run(reference,args,url);
    assert.equal(expected.status,2);
    assert.deepEqual(run(rust,args,url),expected);
  }
  console.log("Matched SQL URI validation for setup, imported queries and status");
  const cases=["","   ",":memory:","sqlite::memory:","sqlite://:memory:",
    "sqlite://"+root+"/absent/fail.db","not-a-url",
    "localhost:1/test","127.0.0.1:1/db","localhost:bad/db","/tmp/demo.db",
    "localhost:1/db?connect_timeout=bad","127.0.0.1:1/db?port=0",
    "postgres://demo:fake%40secret@127.0.0.1:bad/db",
    ...["postgres","postgresql","mysql","mysql2","MYSQL2"].map(s=>s+"://demo:fake%40secret@127.0.0.1:1/db"),
    "sqlite://"+root+"/demo.db","file://"+root+"/demo.db"];
  // A shorthand URI can look like a scheme followed by a password.
  // Never expose it in the displayed name, even if connection fails.
  const hidden=run(rust,["sql","profile","add"],"demo:fake%40secret@127.0.0.1:1/db");
  assert.equal(hidden.status,2);
  assert.match(hidden.err,/Failed to connect to database: Failed to connect to 127.0.0.1:1/);
  // Use a closed loopback port. Invalid settings must win over the
  // connection error, and valid settings must reach the driver.
  let checked=0;
  for(const scheme of ["postgres","mysql"]){
    for(const option of [
      "port=0","port=1.5","port=bad","port=65536","port=1&port=1","port=0x2",
      "port=&PORT=2","PORT=2&port=1","port=bad&max=0","port=0&sslmode=bad",
      "ssl=BAD","tls=off","sslmode=0","SSL_MODE=true","ssl-mode=unknown",
      "ssl=invalid&max=0","sslmode=require&sslmode=disable","ssl=true&ssl=false",
      ...(scheme==="postgres"?[
        "sslrootcert=/missing/ca","sslcert=/missing/client","sslkey=/missing/key",
        "sslrootcert=/missing/ca&sslkey=/missing/key&sslcert=/missing/client",
        "sslrootcert=/missing/ca&max=0","sslkey=/missing/key&sslmode=invalid"
      ]:[]),
      "max=0","max=0.25","max=-1","max=2147483649","max=inf","max=+",
      "max=0x%2B1","max=1&max=2","MAX=0&max=1","max=2&MAX=0",
      "idle_timeout=-1","idle_timeout=bad","IDLE_TIMEOUT=2&IDLE_TIMEOUT=3",
      "max_lifetime=Infinity","MAX_LIFETIME=-0.1","max_lifetime=2147483649",
      "connect_timeout=2147483649","connect_timeout=bad&max_lifetime=-3",
      "max=0&max_lifetime=-3","max=0&connect_timeout=-2&max_lifetime=-3&idle_timeout=-4",
      "max=&idle_timeout=&max_lifetime=","max=2.5&idle_timeout=0.5&max_lifetime=1",
      "max=0x2&connect_timeout=1&CONNECT_TIMEOUT=bad"
    ]){
      const url=scheme+"://demo:fake%40secret@127.0.0.1:1/db?"+option;
      const args=["sql","profile","add","--profile","settings"];
      const expected=run(reference,args,url);
      assert.equal(expected.status,2,option);
      assert.deepEqual(run(rust,args,url),expected,scheme+" "+option);
      checked++;
    }
  }
  console.log("Matched "+checked+" SQL connection option checks");
  // Accept the TCP connection but never finish the server handshake.
  // The driver identifies its precise phase only on Bun.
  let accepted=0;
  const stalled=Bun.listen({hostname:"127.0.0.1",port:0,socket:{open(){accepted++},data(){}}});
  try {
    for(const scheme of ["postgres","mysql"]){
      const base=scheme+"://demo:fake%40secret@127.0.0.1:"+stalled.port+"/test?max=1&connect_timeout=";
      for(const value of ["invalid","-1","1&connect_timeout=2"]) {
        const a=["sql","profile","add","--profile","timeout"];
        const expected=run(reference,a,base+value);
        assert.equal(expected.status,2);
        assert.deepEqual(run(rust,a,base+value),expected);
      }
      for(const cmd of [reference,rust]){
        const before=accepted;
        const child=Bun.spawn([...cmd,"sql","profile","add","--profile","timeout"],{
          env:environment(cmd),stdin:Buffer.from(base+"0.25\n"),stdout:"pipe",stderr:"pipe",timeout:5000
        });
        const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
        assert.equal(code,2);
        assert.equal(accepted,before+1);
        assert.match(err,/Connection timeout after 250ms/);
        assert.doesNotMatch(out+err,/fake(@|%40)secret/);
      }
    }
  } finally {stalled.stop(true)}
  console.log("SQL connection timeout, invalid settings and password redaction passed");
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
    if(url==="sqlite://"+file||url==="file://"+file){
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
