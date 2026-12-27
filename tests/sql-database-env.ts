// Run only against the internal database network created by servers.sh.
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/sql-database-env-");
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const defaults={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",
  AGENTIO_PASSPHRASE:"temporary database name comparison",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",
  PGDATABASE:"",MYSQL_DATABASE:"",MARIADB_DATABASE:""};
function run(cmd:string[],args:string[],settings:Record<string,string>,url?:string,status=0){
  const child=Bun.spawnSync([...cmd,...args],{env:{...defaults,...settings},
    stdin:url?Buffer.from(url+"\n"):"ignore",timeout:12000});
  const err=child.stderr.toString();
  const out=child.stdout.toString().replaceAll(/untrusted-data-[a-f0-9-]+/g,"untrusted-data-ID");
  assert(!(out+err).includes("fixture"),"Exposed password");
  assert.equal(child.exitCode,status,args.join(" ")+" "+err);
  return status?err.split("Validating connection...").at(-1)!:out;
}
try{
  run(rust,["vault","init","--no-migrate"],{});
  let checks=0;
  for(const [scheme,key] of [["postgres","PGDATABASE"],["postgresql","PGDATABASE"],
      ["mysql","MYSQL_DATABASE"],["mysql2","MYSQL_DATABASE"],["mariadb","MARIADB_DATABASE"]]){
    const pg=key==="PGDATABASE";
    const prefix=scheme+"://"+(pg?"postgres:fixture@pg:5432/":"demo:fixture@my:3306/");
    const selected=pg?"postgres":"information_schema";
    const env={PGDATABASE:"wrong_pg",MYSQL_DATABASE:"wrong_mysql",MARIADB_DATABASE:"wrong_maria",[key]:selected};
    const sql=pg?"SELECT current_database() AS db":"SELECT DATABASE() AS db";
    const stem=key.slice(0,-"DATABASE".length);
    const user=pg?"postgres":"demo",host=pg?"pg":"my";
    const settings={USER:"unused",[stem+"USER"]:user,[stem+"HOST"]:"unused",
      [stem+"PORT"]:pg?"0x1538":"0xcea"};
    const fallback=scheme+"://:fixture@"+host+"/test";
    const login=["sql","profile","add","--profile",scheme+"-endpoint","--read-only"];
    const identity=["sql","query",pg?"SELECT current_user AS role_name":"SELECT CURRENT_USER() AS role_name",
      "--profile",scheme+"-endpoint"];
    const checkEndpoint=(url:string,vars:Record<string,string>)=>{
      const expected=run(bun,login,vars,url);
      assert.equal(run(rust,login,vars,url),expected);
      const output=run(bun,identity,vars);
      assert(output.includes(user),output);
      assert.equal(run(rust,identity,vars),output);
      checks++;
    };
    checkEndpoint(fallback,settings);
    checkEndpoint(fallback,{USER:user,[stem+"USER"]:"",[stem+"PORT"]:""});
    const ignored={[stem+"USER"]:"unused",[stem+"PORT"]:"bad",[stem+"HOST"]:"unused"};
    checkEndpoint(prefix+"test",ignored);
    if(pg){
      checkEndpoint(scheme+":///test?password=fixture",{...settings,PGHOST:host});
      checkEndpoint(scheme+":///test?password=fixture&host=pg&user=postgres&port=5432",ignored);
    }
    for(const invalid of ["0","65536","1.5","bad"]){
      const vars={...settings,[stem+"PORT"]:invalid};
      const expected=run(bun,login,vars,fallback,2);
      assert.match(expected,/argument 'port'/);
      assert.equal(run(rust,login,vars,fallback,2),expected);
      checks++;
    }
    const closed={[stem+"HOST"]:"127.0.0.1",[stem+"PORT"]:"1"};
    const noHost=scheme+":///test";
    const diagnostic=run(bun,login,closed,noHost,2);
    assert.match(diagnostic,/Failed to connect to 127.0.0.1:1/);
    assert.equal(run(rust,login,closed,noHost,2),diagnostic);
    checks++;
    // The test user can read test, but has no privileges on mysql.
    const empty=["sql","profile","add","--profile",scheme,"--read-only"];
    if(key==="MYSQL_DATABASE"){
      const denied=run(bun,empty,{},prefix,2);
      assert.match(denied,/to database 'mysql'/);
      assert.equal(run(rust,empty,{},prefix,2),denied);
    }else{
      run(rust,empty,{},prefix);
      const query=["sql","query",sql,"--profile",scheme];
      const output=run(bun,query,{});
      assert.match(output,pg?/"db": "postgres"/:/"db": null/);
      assert.equal(run(rust,query,{}),output);
    }
    checks++;
    for(const [i,path] of ["test",pg?"missing?dbname=test":"missing","%FF"].entries()){
      const name=scheme+i;
      const add=["sql","profile","add","--profile",name,"--read-only"];
      const setup=run(bun,add,env,prefix+path);
      assert.equal(run(rust,add,env,prefix+path),setup);
      const query=["sql","query",sql,"--profile",name];
      const check=(vars:Record<string,string>,expected:string)=>{
        const output=run(bun,query,vars);
        assert(output.includes('"db": "'+expected+'"'),output);
        assert.equal(run(rust,query,vars),output);
        checks++;
      };
      check(env,selected);
      if(i===0 || (pg && i===1))check({},"test");
    }
  }
  console.log("Matched",checks,"database and endpoint selections with Bun across five SQL URL schemes");
}finally{rmSync(home,{recursive:true,force:true})}
