import { encryptVault, decryptVault } from "../../src/vault/crypto";
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const phrase="temporary list passphrase";
async function exercise(cmd:string[], list:unknown,creds:unknown) {
  const home=mkdtempSync("/tmp/profile-edits-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"1"};
  function cli(args:string[],client=cmd){
    const result=Bun.spawnSync([...client,...args],{env,timeout:10000});
    return [result.exitCode,result.stdout.toString().replaceAll(home,"HOME"),result.stderr.toString()] as const;
  }
  assert.equal(cli(["vault","init","--no-migrate"],rust)[0],0);
  const token=cli(["key","create","fixture","--url","http://localhost","--all","--can-manage-profiles"],rust)[1].trim();
  const path=readFileSync(home+"/vault.path","utf8").trim();
  const data=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
  data.config.profiles={secrets:list,whatsapp:list};
  data.credentials={secrets:creds};
  const initial=await encryptVault(JSON.stringify(data),phrase);
  const events:any[]=[];
  const states=new Map<string,any>();
  async function snapshot(){
    const raw=readFileSync(path,"utf8");
    if(states.has(raw))return states.get(raw);
    const next=JSON.parse(await decryptVault(raw,phrase));
    const state=[next.config.profiles,next.credentials,next.config.apiKeys.map((k:any)=>k.allowedProfiles)];
    states.set(raw,state);
    return state;
  }
  for(const args of ["secrets list --profile known","secrets list","secrets profile update --profile known --read-only","profile rename secrets known invalid/name","profile rename secrets known moved","profile remove secrets known","secrets profile add --profile known","secrets profile add --profile new","secrets profile add","profile reauth secrets known"]){
    writeFileSync(path,initial);
    events.push([args,cli(args.split(" ")),await snapshot()]);
  }
  writeFileSync(path,initial);
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
  const timer=setTimeout(()=>child.kill("SIGKILL"),30000);
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  child.stderr!.resume();
  try {
    const {url}=JSON.parse((await once(lines,"line"))[0]);
    const login=await fetch(url+"/ui/api/unlock",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({passphrase:phrase})});
    assert.equal(login.status,200,await login.text());
    const cookie=login.headers.get("set-cookie")!.split(";")[0];
    const api="/v1/profiles/secrets/known",admin="/ui/api/profiles/secrets/known";
    for(const [route,method,body] of [
      ["/v1/sessions/whatsapp/missing","GET"],
      ["/v1/sessions/whatsapp/missing/pair","GET"],
      ["/v1/sessions/whatsapp/missing/pair","POST",{phone:"invalid"}],
      [api,"GET"],[api+"/credentials","POST",{}],
      [admin,"PATCH",{description:"updated"}],
      [api,"PUT",{credentials:{values:{A:"new"}}}],
      [api,"PATCH",{name:"moved"}],[admin,"DELETE"],[api,"DELETE"]
    ] as const){
      const response=await fetch(url+route,{method,headers:{"content-type":"application/json",...(route.startsWith("/ui/")?{cookie}:{authorization:"Bearer "+token})},
        body:JSON.stringify(body),signal:AbortSignal.timeout(6000)});
      events.push([route+" "+method,[response.status,response.status===204?null:await response.json()],await snapshot()]);
    }
    return events;
  }finally{child.kill();await exit;clearTimeout(timer);rmSync(home,{recursive:true,force:true})}
}
const grant={known:{values:{A:"initial"}}};
let count=0;
for(const [list,creds] of [[{broken:true},grant],[[null],grant],[[null,"known"],grant],[["known",null],grant],[false,grant],[["known"],"damaged"],[["known"],false]]){
  const expected=await exercise(reference,list,creds);
  const actual=await exercise(rust,list,creds);
  for(const [index,event] of expected.entries()){
    assert.deepEqual(actual[index],event,JSON.stringify({list,index,command:event[0]}));
    count++;
  }
}
console.log(count,"profile lookup, credential write and edit comparisons passed");

// Named properties of a JS array disappear when the vault is serialized.
// Rust must refuse the write, keep the index intact and keep the hub alive.
const damaged=await exercise(rust,["known"],[]);
for(const [command,result,state] of damaged){
  if(command.startsWith("secrets profile add")||command.endsWith(" PUT")){
    assert.equal(result[0],command.endsWith(" PUT")?500:1);
    assert.deepEqual(state[1].secrets,[]);
    assert.equal(state[0].secrets.length,1);
  }
}
console.log("Invalid array credential map writes refused");
