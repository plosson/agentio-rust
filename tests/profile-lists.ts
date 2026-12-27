import { encryptVault, decryptVault } from "../../src/vault/crypto";
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const phrase="temporary list passphrase";
async function exercise(cmd:string[], list:unknown) {
  const home=mkdtempSync("/tmp/profile-lists-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"1"};
  function cli(args:string[],client=cmd){
    const result=Bun.spawnSync([...client,...args],{env,timeout:10000});
    return [result.exitCode,result.stdout.toString().replaceAll(home,"HOME"),result.stderr.toString()] as const;
  }
  assert.equal(cli(["vault","init","--no-migrate"],rust)[0],0);
  const token=cli(["key","create","fixture","--url","http://localhost","--all"],rust)[1].trim();
  const path=readFileSync(home+"/vault.path","utf8").trim();
  const data=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
  data.config.profiles={secrets:["known"],slack:list,whatsapp:[]};
  // Unknown services from an imported vault sort after built-ins. An
  // astral character sorts before U+E000 in JavaScript, and after it in UTF-8.
  if(list===null){
    for(const id of ["lab-\uE000","lab-🌿","lab-🌱","lab-A"])data.config.profiles[id]=["imported"];
  }
  writeFileSync(path,await encryptVault(JSON.stringify(data),phrase));
  const events:any[]=[];
  for(const args of [["status","--json","--no-test"],["profile","list"],["profile","list","secrets"],["profile","list","slack"],["slack","profile","list"],["reauth","--all"]]){
    events.push(cli(args));
  }
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
  const timer=setTimeout(()=>child.kill("SIGKILL"),30000);
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  let logs="";
  child.stderr!.on("data",chunk=>logs+=chunk.toString());
  try {
    const {url}=JSON.parse((await once(lines,"line"))[0]);
    const login=await fetch(url+"/ui/api/unlock",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({passphrase:phrase})});
    assert.equal(login.status,200,await login.text());
    const cookie=login.headers.get("set-cookie")!.split(";")[0];
    for(const route of ["/ui/api/profiles","/ui/api/status?test=false","/ui/api/profiles/secrets/known/status","/v1/profiles","/v1/services/missing"]){
      const response=await fetch(url+route,{headers:route.startsWith("/ui/")?{cookie}:{authorization:"Bearer "+token}});
      const body=await response.json();
      if(list===null && (route==="/ui/api/profiles" || route==="/v1/profiles")){
        assert.deepEqual(body.profiles.map(p=>p.service),["secrets","lab-A","lab-🌱","lab-🌿","lab-\uE000"]);
      }
      events.push([response.status,body]);
    }
    const key=data.config.apiKeys[0];
    const update=await fetch(url+"/ui/api/keys/"+key.id,{method:"PATCH",headers:{cookie,"content-type":"application/json"},
      body:JSON.stringify({name:"changed",allowedProfiles:["secrets/known"]})});
    const result=await update.json();
    events.push([update.status,result.error??result.name,result.code??result.allowedProfiles]);
    const saved=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    const broken=!!list;
    assert.equal(update.status,broken?500:200);
    assert.equal(saved.config.apiKeys[0].name,broken?"fixture":"changed");
    assert.deepEqual(saved.config.apiKeys[0].allowedProfiles,broken?"*":["secrets/known"]);
    const until=Date.now()+5000;
    while(!logs.includes("keepalive outcome=")&&Date.now()<until)await Bun.sleep(25);
    assert(logs.includes(broken?"keepalive outcome=aborted":"keepalive outcome=pass"),logs);
    assert.equal(logs.includes("session outcome=reconcile_failed"),broken,logs);
    events.push(["keepalive",broken?"aborted":"pass"],["reconcile_failed",broken]);
    return events;
  }finally{child.kill();await exit;clearTimeout(timer);rmSync(home,{recursive:true,force:true})}
}
let count=0;
for(const list of [{broken:true},[null],null,false,"legacy",0,""]){
  const expected=await exercise(reference,list);
  const actual=await exercise(rust,list);
  for(const [index,event] of expected.entries()){
    assert.deepEqual(actual[index],event,JSON.stringify({list,index}));
    count++;
  }
}
console.log(count,"profile list, status, reauth, dashboard, hub and key scope comparisons passed");
