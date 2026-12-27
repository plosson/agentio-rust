// Run inside tests/servers.sh with disposable databases on an internal network.
import assert from "node:assert/strict";
import {existsSync, mkdtempSync, rmSync} from "node:fs";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv"));
const bun = ["bun", "../src/index.ts"], rust = ["./target/release/agentio"];
const databases = {
  postgres: "postgres://postgres:fixture@pg:5432/test",
  mysql2: "mysql2://demo:fixture@my/test?sslmode=require",
  mysql: "mysql://demo:fixture@my:3306/test?sslmode=require"
};

async function exercise(server:string[], client:string[]) {
  const home = mkdtempSync("/tmp/sql-hub-");
  const env = {...process.env, HOME:home, AGENTIO_HOME:home, AGENTIO_TOKEN:"",
    AGENTIO_PASSPHRASE:"temporary SQL hub fixture", AGENTIO_NO_AUTO_UPDATE:"1", NODE_ENV:"test"};
  function local(...args:string[]) {
    const p = Bun.spawnSync([...server,...args],{env,stdin:"ignore",timeout:12000});
    assert.equal(p.exitCode,0,p.stderr.toString());
    return p.stdout.toString().trim();
  }
  try {
    local("vault","init","--no-migrate");
    return await withDashboard(server,async(base,cookie)=>{
      const url = new URL(base).origin;
      const key = (name:string,...flags:string[]) => local("key","create",name,"--url",url,
        "--requests-per-minute","unlimited",...flags);
      const manager = key("manager","--all","--can-manage-profiles");
      const results = [];
      function run(token:string, ok:boolean, args:string[], input="") {
        const p = Bun.spawnSync([...client,"sql",...args],{env:{...env, HOME:home+"/client",
          AGENTIO_HOME:home+"/client", AGENTIO_TOKEN:token, AGENTIO_PASSPHRASE:""},
          stdin:input ? Buffer.from(input+"\n") : "ignore", timeout:12000});
        const out = p.stdout.toString().replaceAll(/untrusted-data-[a-f0-9-]+/g,"untrusted-data-ID");
        const err = p.stderr.toString().replaceAll(url,"HUB");
        assert(p.exitCode !== null && (p.exitCode===0)===ok,args.join(" ")+" "+err);
        results.push({out,err,code:p.exitCode});
        return out;
      }
      for (const [name,connection] of Object.entries(databases)) {
        run(manager,true,["profile","add","--profile",name],connection);
        const reader = key(name,"--profiles","sql/"+name,"--read-only");
        const query = (token:string,sql:string,ok=true) => run(token,ok,["query","--profile",name,sql]);
        const path = base+"profiles/sql/"+name;
        const status = await fetch(path+"/status",{headers:{cookie}});
        assert.equal(status.status,200);
        const report = await status.json();
        assert.equal(report.status,"ok",JSON.stringify(report));
        results.push(report);
        query(manager,"CREATE TABLE hub_records (id INTEGER PRIMARY KEY)");
        query(manager,"INSERT INTO hub_records VALUES (1)");
        const select = "SELECT id FROM hub_records ORDER BY id";
        const original = query(reader,select);
        assert.match(original,/"id": 1/);
        query(reader,"INSERT INTO hub_records VALUES (2)",false);
        assert.equal(query(manager,select),original);
        for (const readOnly of [true,false]) {
          const edit = await fetch(path,{method:"PATCH",headers:{cookie,"content-type":"application/json"},
            body:JSON.stringify({readOnly})});
          assert(edit.ok,await edit.text());
          query(manager,"UPDATE hub_records SET id=3",!readOnly);
          const rows = query(reader,select);
          if (readOnly) assert.equal(rows,original);
          else assert.match(rows,/"id": 3/);
        }
        const renamed = name+" renamed";
        run(manager,true,["profile","rename","--profile",name,"--to",renamed]);
        query(reader,"SELECT 1",false);
        assert.match(run(reader,true,["query",select]),/"id": 3/);
        run(reader,false,["query","--profile",renamed,"DELETE FROM hub_records"]);
        run(manager,true,["profile","rename","--profile",renamed,"--to",name]);
        assert.match(query(manager,select),/"id": 3/);
        query(manager,"DROP TABLE hub_records");
        run(manager,true,["profile","remove","--profile",name]);
        query(reader,"SELECT 1",false);
        query(manager,"SELECT 1",false);
      }
      assert(!existsSync(home+"/client/vault.path"));
      console.log(client[0],"client against",server[0],"hub passed",results.length,"SQL checks");
      return results;
    },env);
  } finally {
    rmSync(home,{recursive:true,force:true});
  }
}

const reference = await exercise(bun,bun);
for (const [server,client] of [[rust,bun],[bun,rust],[rust,rust]]) {
  const results = await exercise(server,client);
  assert.equal(results.length,reference.length);
  results.forEach((row,i)=>assert.deepEqual(row,reference[i]));
}
