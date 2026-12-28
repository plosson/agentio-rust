import assert from "node:assert/strict";
import {existsSync,mkdtempSync,renameSync,rmSync,utimesSync,watch,writeFileSync} from "node:fs";
import {Database} from "bun:sqlite";
import {encryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv"));
const phrase="temporary concurrent status check";
const names=[...Array.from({length:32},(_,i)=>"early"+i),"removed","added"];
const vault=(updated:boolean)=>encryptVault(JSON.stringify({
  version:1,
  config:{profiles:{secrets:updated?["added"]:names}},
  credentials:{secrets:updated?{added:{}}:{removed:{}}},
}),phrase);
const before=await vault(false),after=await vault(true);

async function run(cli:string[],json:boolean,switchVault=false){
  const home=mkdtempSync("/tmp/status-skip-"),path=home+"/vault.enc";
  writeFileSync(home+"/vault.path",path);
  writeFileSync(path,before);
  // Bun checks mtime to invalidate the vault cache.
  utimesSync(path,1,1);
  writeFileSync(path+".new",after);
  if(switchVault)writeFileSync(home+"/next.path",path+".new");
  // The usage store opens on the first credential read, after profile
  // selection. Replace the encrypted file before the last two reads.
  let replaced=false;
  const watcher=watch(home,(_,name)=>{
    if(!replaced&&name==="usage.db"){
      if(switchVault)renameSync(home+"/next.path",home+"/vault.path");
      else renameSync(path+".new",path);
      replaced=true;
    }
  });
  try{
    const child=Bun.spawn([...cli,"status","--no-test",...(json?["--json"]:[])],{
      env:{...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
        AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"},
      stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:15000
    });
    const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
    assert(replaced);
    if(switchVault){
      assert.notEqual(code,0);
      assert.match(err,/Vault changed during profile check/);
      assert.equal(out,"");
      return;
    }
    assert.equal(code,0,err);
    const rows=json?JSON.parse(out).services.secrets:undefined;
    if(json)assert.deepEqual(rows.map(row=>row.profile),names);
    const db=new Database(home+"/usage.db");
    try{
      const events=db.query("SELECT profile,outcome FROM events ORDER BY profile").all();
      assert.equal(events.length,names.length);
      return {rows:json?rows.slice(-2).map(row=>row.status):out.replace(home,"HOME"),
        events:events.filter(e=>names.slice(-2).includes(e.profile))};
    }finally{db.close()}
  }finally{watcher.close();rmSync(home,{recursive:true,force:true})}
}

for(const json of [true,false]){
  const expected=await run(["bun","../src/index.ts"],json);
  assert(expected);
  if(json)assert.deepEqual(expected.rows,["no-creds","skipped"]);
  else assert.match(expected.rows,/removed .*no credentials/);
  assert.deepEqual(expected.events,[
    {profile:"added",outcome:"ok"},{profile:"removed",outcome:"not_found"}
  ]);
  assert.deepEqual(await run(["./target/release/agentio"],json),expected);
}
await run(["./target/release/agentio"],true,true);
console.log("Skipped status checks follow credential changes in rows and usage and reject vault switches");
