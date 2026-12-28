import { encryptVault } from "../../src/vault/crypto";
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const phrase="temporary session passphrase";
async function exercise(cmd:string[]){
  const home=mkdtempSync("/tmp/session-api-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
  function cli(args:string[]){
    const child=Bun.spawnSync([...rust,...args],{env,timeout:10000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  cli(["vault","init","--no-migrate"]);
  const path=readFileSync(home+"/vault.path","utf8").trim();
  const data={version:1,config:{profiles:{
    whatsapp:["one",{name:"imported",readOnly:"true"},{name:"two",readOnly:true},"hidden","lost"],secrets:["shared"]
  }},credentials:{whatsapp:{lost:{storeKey:"synthetic",sessionId:"a".repeat(64),sessionKey:"b".repeat(64)}}}};
  writeFileSync(path,await encryptVault(JSON.stringify(data),phrase));
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
  const timer=setTimeout(()=>child.kill("SIGKILL"),120000);
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  const audit:string[]=[];
  function capture(line:string){
    const match=line.match(/ v1 action=((?:pair|session)[^ ]*) key=[^ ]+ (\([^)]+\)) profile=whatsapp\/[^ ]+ outcome=(\w+)/);
    if(match)audit.push(match.slice(1).join(" "));
  }
  lines.on("line",capture);
  const errors=createInterface({input:child.stderr!});
  errors.on("line",capture);
  const events:any[]=[];
  try {
    const {url}=JSON.parse((await once(lines,"line"))[0]);
    function create(name:string,...flags:string[]){
      return cli(["key","create",name,"--url",url,"--profiles","whatsapp/one,whatsapp/two,whatsapp/lost,whatsapp/imported",...flags]);
    }
    const reader=create("reader","--read-only");
    const manager=create("manager","--can-manage-profiles");
    const observer=create("observer","--read-only","--can-manage-profiles");
    async function request(route:string,method="GET",body?:string,key=manager){
      const res=await fetch(url+"/v1/sessions/"+route,{method,body,headers:{
        "content-type":"application/json",authorization:"Bearer "+key},signal:AbortSignal.timeout(6000)});
      const value=res.status===204?null:await res.json();
      events.push({route,method,status:res.status,value});
    }
    for(const route of ["secrets/shared","unavailable/one","bad.name/one","constructor/one",
        "whatsapp/","whatsapp/one/","whatsapp/one/status","whatsapp/one/pair/extra",
        "whatsapp/%FF","whatsapp/%zz","whatsapp/a%2Fb","whatsapp/constructor",
        "whatsapp/absent","whatsapp/hidden","whatsapp/one","whatsapp/two","%77hatsapp/%6Fne"])
      await request(route);
    await request("whatsapp/imported");
    await request("whatsapp/imported/send","POST","{}");
    await request("whatsapp/lost");
    await request("whatsapp/lost/contacts","POST");
    await request("whatsapp/one","GET",undefined,reader);
    for(const name of ["one","two","hidden","absent"]){
      const base="whatsapp/"+name;
      await request(base,"POST","{}");
      await request(base+"/pair","PUT","{}");
      await request(base+"/send","POST","{");
      await request(base+"/contacts","POST");
      await request(base+"/unknown","POST","{}");
      for(const key of [manager,reader,observer]){
        await request(base+"/pair","GET",undefined,key);
        await request(base+"/pair","DELETE",undefined,key);
        await request(base+"/pair","POST","null",key);
      }
    }
    for(const op of ["read","contacts","conversations","media","send","status","other"]){
      for(const body of ["  ","[]","null","{","{}"])await request("whatsapp/one/"+op,"POST",body);
    }
    for(const body of ["\ufeff{}","\ufeff\ufeff{}"," \ufeff ","\u0085","\ufeff[]"])
      await request("whatsapp/one/contacts","POST",body);
    await request("whatsapp/one/send","POST","{",reader);
    await request("secrets/shared/pair","POST","{");
    await request("secrets/shared/read","POST","{");
    for(const body of [undefined,"  ","[]","{",...[
        {phone:"+12\ufeff345678",readOnly:null},{phone:"+12\u0085345678",readOnly:null},{phone:null},{phone:123},{phone:""},{phone:"01234567"},{phone:"123456"},
        {phone:"1234567890123456"},{phone:"user@g.us"},{phone:"+12.345678"},
        {phone:"+33 (6) 12-34-56-78",readOnly:null},{readOnly:"true"}].map(v=>JSON.stringify(v))])
      await request("whatsapp/new/pair","POST",body);
    for(const name of ["a%2Fb","constructor","a".repeat(201),"A".repeat(67)])
      await request("whatsapp/"+name+"/pair","POST","{}");
    assert(!existsSync(home+"/sessions/whatsapp/"+"a".repeat(64)));
    const auth=await fetch(url+"/ui/api/unlock",{method:"POST",
      headers:{"content-type":"application/json"},body:JSON.stringify({passphrase:phrase})});
    assert.equal(auth.status,200);
    const cookie=auth.headers.get("set-cookie")!.split(";")[0];
    for(const route of ["status","profiles/whatsapp/lost/status"]){
      const res=await fetch(url+"/ui/api/"+route,{headers:{cookie}});
      assert.equal(res.status,200);
      const value=await res.json();
      if(route==="status"){
        const version=cmd===rust?Bun.TOML.parse(readFileSync("Cargo.toml","utf8")).package.version:
          JSON.parse(readFileSync("../package.json","utf8")).version;
        assert.equal(value.version,version);
        delete value.version;
      }
      assert(!JSON.stringify(value).includes("synthetic"));
      events.push({route,value});
    }
    assert(audit.includes("session.send (reader) read_only"));
    assert(audit.includes("pair.cancel (manager) not_found"));
    events.push({audit});
    return events;
  }finally{
    child.kill();await exit;clearTimeout(timer);rmSync(home,{recursive:true,force:true});
  }
}
const expected=await exercise(reference),actual=await exercise(rust);
assert.equal(actual.length,expected.length);
let failures=0;
for(const [i,event] of expected.entries()){
  try {assert.deepEqual(actual[i],event)}
  catch {console.error(i,JSON.stringify(event),JSON.stringify(actual[i])); failures++;}
}
assert.equal(failures,0);
console.log(expected.length,"session API comparisons passed");
