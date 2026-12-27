// Run with the isolated database servers in tests/servers.sh.
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";
import {decryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/sql-prompts-"),phrase="temporary interactive SQL vault";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
  AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",TERM:"xterm"};
const clients=[["bun","../src/index.ts"],["./target/release/agentio"]];
function run(cmd:string[],vars:Record<string,string>={},input=""){
  const p=Bun.spawnSync(cmd,{env:{...env,...vars},stdin:input?Buffer.from(input+"\n"):"ignore",timeout:15000});
  const result=p.stdout.toString()+p.stderr.toString();
  assert(!result.includes("fixture"),"SQL setup exposed password");
  assert.equal(p.exitCode,0,result.slice(-550));
  return result.replaceAll(/untrusted-data-[a-f0-9-]+/g,"untrusted-data-ID");
}
try{
  run([...clients[1],"vault","init","--no-migrate"]);
  const user="team@local",password="fixture:/@?%+ #",database="team #1";
  for(const [scheme,host,port,select,query] of [
    ["postgres","pg","5432","postgres","SELECT current_user AS login, current_database() AS db"],
    ...["mysql","mysql2","mariadb"].map(s=>[s,"my","3306","mysql","SELECT SUBSTRING_INDEX(CURRENT_USER(), '@%', 1) AS login, DATABASE() AS db"])
  ]){
    const key=scheme==="postgres"?"PGPASSWORD":scheme==="mariadb"?"MARIADB_PASSWORD":"MYSQL_PASSWORD";
    // Only the primary adapter names are offered by the interactive menu.
    const interactive=scheme==="mysql"||scheme==="postgres";
    for(const supplied of interactive?[true,false]:[false]){
      const vars={PGPASSWORD:"unused",MYSQL_PASSWORD:"unused",MARIADB_PASSWORD:"unused",[key]:supplied?"unused":password};
      const login=encodeURIComponent(user)+(supplied?":"+encodeURIComponent(password):"");
      const encoded=scheme+"://"+login+"@"+host+":"+port+"/"+encodeURIComponent(database);
      for(const [index,client] of clients.entries()){
        const name=scheme+index+(supplied?"-explicit":"-default");
        const add=[...client,"sql","profile","add","--read-only","--profile",name];
        const result=interactive?run(["bun","tests/answer-terminal.ts",add.join(" ")+" --interactive",
          "Database type",select,"Host [localhost]",host,"Port ["+port+"]","",
          "Database name",database,"Username",user,"Password",supplied?password:""],vars):run(add,vars,encoded);
        assert(result.includes("Connected to: "+user+"@"+host+"/team%20%231"),result.slice(-350));
        const vault=JSON.parse(await decryptVault(readFileSync(home+"/vault.enc","utf8"),phrase));
        assert(vault.credentials.sql[name].url===encoded,"Unexpected URL in vault");
        if(!supplied)assert(!JSON.stringify(vault.credentials.sql[name]).includes("fixture"));
        assert.equal(vault.config.profiles.sql.find(p=>p.name===name).readOnly,true);
        const outputs=clients.map(binary=>run([...binary,"sql","query",query,"--profile",name],vars));
        assert.equal(outputs[1],outputs[0]);
        assert(outputs[0].includes('"login": "team@local"')&&outputs[0].includes('"db": "team #1"'),outputs[0]);
      }
    }
  }
  console.log("Both SQL setup menus saved encoded PostgreSQL and MySQL connections usable by either client");
}finally{rmSync(home,{recursive:true,force:true})}
