import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,rmSync,readFileSync} from "node:fs";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {createInterface} from "node:readline";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const phrase="temporary daemon fixture",root=mkdtempSync("/tmp/daemon-hooks-");
const file=root+"/fixture.ts",extension=root+"/extension.ts";
writeFileSync(extension,`
  import plugin from "./fixture.ts";
  const validate=plugin.profile.validate;
  plugin.profile.validate=ctx=>({...validate(ctx),info:"extended "+plugin.count()});
  export default {apiVersion:1,id:"extension",displayName:"Extension",description:"Extend hooks",commands:[]};
`);
writeFileSync(file,`
import {appendFileSync} from "node:fs";
if(process.env.IMPORT_TRACE)appendFileSync(process.env.IMPORT_TRACE,"hooks\\n");
let checks=0;
export default {count:()=>checks,apiVersion:1,id:"hooks",displayName:"Hooks",description:"Daemon hooks",
  profile:{
    setup(){},
    validate({credentials:c}){console.log("hook validate",c.name);return {valid:true,info:"healthy "+checks}},
    refresh:{
      secretFields:["private"],
      applies(c){
        if(c.name==="ok")checks++;
        console.log("hook check",c.name);
        if(c.name==="plain")throw "Provider offline";
        if(c.name==="library")throw Object.assign(Error("Provider unavailable"),{code:"NETWORK_ERROR"});
        if(c.name==="gate")throw Error(process.env.ECHO_FAILURE ? "Rejected "+c.private+"\\nsecond line" : "Eligibility unavailable");
        return true;
      },
      isStale(c){return !c.fresh},
      async run(c){
        console.log("hook refresh",c.name);
        if(c.name==="bad")throw Error("Rejected "+c.private);
        return {...c,fresh:true};
      }
    }
  },commands:[]};
`);
async function exercise(cmd:string[],home:string,echo=false){
  const env={...process.env,ECHO_FAILURE:echo?"yes":"",HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
    AGENTIO_PLUGIN_PATHS:file+":"+extension,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"\ufeff2\ufeff"};
  function cli(...args:string[]){
    const child=Bun.spawnSync([...rust,...args],{env,timeout:12000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  cli("vault","init","--no-migrate");
  const path=home+"/vault.enc",data=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
  const names=["gate","plain","library","bad","ok","missing"];
  data.config.profiles.hooks=names.map(name=>({name}));
  data.credentials.hooks=Object.fromEntries(names.slice(0,-1).map(name=>[name,{name,private:"synthetic-private"}]));
  writeFileSync(path,await encryptVault(JSON.stringify(data),phrase));
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{
    env:{...env,IMPORT_TRACE:home+"/imports",AGENTIO_PASSPHRASE:""}});
  const exit=once(child,"close"),timer=setTimeout(()=>child.kill("SIGKILL"),30000);
  const stdout:string[]=[],lines=createInterface({input:child.stdout!});
  lines.on("line",line=>stdout.push(line));
  let logs="";
  child.stderr!.on("data",chunk=>logs+=chunk);
  try{
    const {url,locked}=JSON.parse((await once(lines,"line"))[0]);
    assert(locked);
    const token=cli("key","create","fixture","--url",url,"--all");
    const post=(route:string,body:object,headers={})=>fetch(url+route,{method:"POST",
      headers:{"content-type":"application/json",...headers},body:JSON.stringify(body),signal:AbortSignal.timeout(6000)});
    const unlock=await post("/ui/api/unlock",{passphrase:phrase});
    assert(unlock.ok);
    const cookie=unlock.headers.get("set-cookie")!.split(";")[0];
    for(let i=0;i<200&&!logs.includes("outcome=pass");i++)await Bun.sleep(50);
    assert(logs.includes("outcome=pass"));
    const response=await post("/v1/profiles/hooks/ok/credentials",{},{authorization:"Bearer "+token});
    assert(response.ok);
    assert.deepEqual((await response.json()).credentials,{name:"ok",fresh:true});
    const status=await fetch(url+"/ui/api/profiles/hooks/ok/status",{headers:{cookie},signal:AbortSignal.timeout(6000)});
    // Keepalive, a hub credential request and the dashboard use one plugin instance.
    assert.equal((await status.json()).info,"extended 3");
    assert.equal(readFileSync(home+"/imports","utf8"),"hooks\n");
    for(const [name,reason] of [["plain","Provider offline"],["library","Provider unavailable"]]){
      const row=await fetch(url+"/ui/api/profiles/hooks/"+name+"/status",{headers:{cookie},signal:AbortSignal.timeout(6000)});
      assert.equal(row.status,200);
      const report=await row.json();
      assert.equal(report.status,"invalid");
      assert.equal(report.error,reason);
    }
    if(echo){
      // A new vault session gets a new module instance. All extension
      // modules must be present even when only one service is requested.
      assert((await post("/ui/api/lock",{},{cookie})).ok);
      const again=await post("/ui/api/unlock",{passphrase:phrase});
      assert(again.ok);
      const next=again.headers.get("set-cookie")!.split(";")[0];
      const check=await fetch(url+"/ui/api/profiles/hooks/ok/status",{headers:{cookie:next},signal:AbortSignal.timeout(6000)});
      assert.match((await check.json()).info,/^extended [12]$/);
      assert.equal(readFileSync(home+"/imports","utf8"),"hooks\nhooks\n");
    }
  }finally{
    child.kill("SIGTERM");
    const [code]=await exit;
    clearTimeout(timer);
    assert.equal(code,0);
  }
  assert(!logs.includes("synthetic-private"));
  return {stdout:stdout.slice(1),messages:logs.split("\n").map(line=>line.replace(/^\d{4}-\S+ keepalive /,"keepalive "))
    .filter(line=>/^(hook |keepalive |Token keepalive |Ignoring AGENTIO_KEEPALIVE)/.test(line))};
}
try{
  const expected=await exercise(reference,root+"/bun"),actual=await exercise(rust,root+"/rust");
  assert.deepEqual(expected.stdout.map(line=>JSON.parse(line).event),["stopped"]);
  assert(expected.messages.includes("hook validate ok"));
  assert(expected.messages.includes("Token keepalive every 2h"));
  assert(expected.messages.includes("keepalive profile=hooks/gate outcome=failed reason=Eligibility unavailable"));
  assert.deepEqual(actual,expected);
  // A noisy provider must not leak its private key or inject a new log line.
  const protectedRun=await exercise(rust,root+"/echo",true);
  assert(protectedRun.messages.includes("keepalive profile=hooks/gate outcome=failed reason=Rejected [redacted] second line"));
  console.log("Daemon JSON events, keepalive, hub reads and dashboard plugin logs matched Bun");
}finally{rmSync(root,{recursive:true,force:true})}
