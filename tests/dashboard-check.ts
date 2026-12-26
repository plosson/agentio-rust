import {holdWriter} from "./hold-writer";
import { encryptVault, decryptVault } from "../../src/vault/crypto";
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const phrase="temporary check passphrase";
async function exercise(cmd:string[]){
  const home=mkdtempSync("/tmp/dashboard-check-");
  const env={AGENTIO_PLUGIN_PATHS:home+"/rotator.ts",...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
  function cli(args:string[]){
    const child=Bun.spawnSync([...rust,...args],{env,timeout:10000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  writeFileSync(home+"/rotator.ts",`
    import {CliError} from "/work/src/utils/errors";
    import {appendFileSync,existsSync} from "node:fs";
    const root=process.env.HOME+"/";
    // The full dashboard check runs each plugin's hooks in profile order.
    // Track module-local state across stale and forced exchanges and retries.
    let chain=[],visits=0;
    let active=0,refreshes=0;
    async function record(c,step){
      if(existsSync(root+"track")){
        if(c.name==="holdFirst")chain=[];
        if(["stale","retry","static"].includes(c.name))chain.push(c.name+" "+step);
      }
      appendFileSync(root+"events",c.name+" "+step+" "+c.count+"\\n");
      if(c.name==="holdFirst"&&existsSync(root+"race")){
        const until=Date.now()+10000;
        while(!existsSync(root+"resume-"+step)&&Date.now()<until)await Bun.sleep(20);
        if(!existsSync(root+"resume-"+step))throw Error("Timed out");
        appendFileSync(root+"events",step+" resumed\\n");
      }
      if(c.name.startsWith("hold")&&step==="validate"||c.name.startsWith("pause")&&step==="exchange"){
        const until=Date.now()+10000;
        while(!existsSync(root+c.name)&&Date.now()<until)await Bun.sleep(20);
        if(!existsSync(root+c.name))throw Error("Timed out");
        appendFileSync(root+"events",c.name+" done\\n");
      }
    }
    export default {apiVersion:1,id:"rotator",displayName:"Rotator",description:"Status fixture",
      profile:{
        async setup(){return {credentials:{}}},
        async validate({credentials:c}){
          if(typeof c==="string"||Array.isArray(c))return {valid:true,info:JSON.stringify(c)};
          if(existsSync(root+"crash")){
            if(c.name==="static"){
              appendFileSync(root+"events","exit\\n");
              process.exit(7);
            }
            if(c.name==="retry"){
              appendFileSync(root+"events","pending\\n");
              await Bun.sleep(10000);
            }
          }
          if(existsSync(root+"burst")&&["stale","retry","static"].includes(c.name)){
            return {valid:true,info:c.name.repeat(120000)};
          }
          if(c.name==="observe"&&existsSync(root+"track"))return {valid:true};
          if(c.name==="observe")return {valid:true,info:[++visits,active,refreshes].join("/")};
          if(c.name==="holdFirst")active++;
          try{await record(c,"validate")}finally{if(c.name==="holdFirst")active--}
          if(c.name==="static"&&existsSync(root+"track"))return {valid:true,info:chain.join(", ")};
          if(c.name==="interactive")return {valid:false,error:"re-authenticate first"};
          if((c.name==="retry"||existsSync(root+"race"))&&c.count===0)return {valid:false,error:"try again"};
          return {valid:true,info:"healthy "+c.count};
        },
        refresh:{secretFields:["privateKey"],applies:c=>c.name!=="static",
          isStale:(c,now,buffer)=>buffer===300000&&c.count===0&&c.name!=="pauseLate"&&
            (process.env.RACE_OWNER==="1"||c.name.startsWith("pause")||["stale","expired"].includes(c.name)),
          async run(c){
            refreshes++;
            await record(c,"exchange");
            if(c.name==="expired")throw new CliError("TOKEN_EXPIRED","Expired");
            return {...c,count:c.count+1};
          }
        }
      },commands:[{path:"show",description:"Show",examples:["agentio rotator show"],async run(){return {}}}]
    };
  `);
  cli(["vault","init","--no-migrate"]);
  const path=readFileSync(home+"/vault.path","utf8").trim();
  const names=["observe","holdFirst","stale","retry","expired","interactive","static","pauseProbe","pauseLogout","pauseAbandon","holdLogout","pauseLock"];
  const data={version:1,config:{profiles:{
    rotator:["legacy","array",...names.map(name=>({name,readOnly:name==="retry"})),{name:"observe",description:"imported duplicate"},"empty"],
    retired:["gone"],whatsapp:["device"],secrets:["shared"]
  }},credentials:{
    rotator:{legacy:"demo",array:["one","two"],...Object.fromEntries(names.map(name=>[name,{name,count:0,privateKey:"PRIVATE original"}]))},
    retired:{gone:{secret:"PRIVATE"}},whatsapp:{device:{storeKey:"PRIVATE"}},secrets:{shared:{values:{}}}
  }};
  writeFileSync(home+"/events","");
  writeFileSync(path,await encryptVault(JSON.stringify(data),phrase));
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
  const timer=setTimeout(()=>child.kill("SIGKILL"),120000);
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  child.stderr!.resume();
  const events:any[]=[];
  try {
    const {url}=JSON.parse((await once(lines,"line"))[0]);
    const trace=()=>readFileSync(home+"/events","utf8");
    async function waitFor(line:string){
      for(let i=0;i<250;i++){if(trace().includes(line))return;await Bun.sleep(20)}
      throw Error("Did not observe "+line+" in "+trace());
    }
    const release=(name:string)=>writeFileSync(home+"/"+name,"ok");
    let cookie="";
    async function call(route:string,body?:object,timeout=15000){
      const res=await fetch(url+"/ui/api/"+route,{method:body?"POST":"GET",
        headers:{cookie,"content-type":"application/json"},body:JSON.stringify(body),
        signal:AbortSignal.timeout(timeout)});
      if(route==="unlock")cookie=res.headers.get("set-cookie")!.split(";")[0];
      const value=res.status===204?null:await res.json();
      assert(!JSON.stringify(value).includes("PRIVATE"));
      return {route,status:res.status,value};
    }
    const probe=(name:string)=>call("profiles/rotator/"+name+"/status");
    const unlock=()=>call("unlock",{passphrase:phrase});
    await unlock();
    events.push(await call("status?test=false"));
    assert.equal(trace(),"");
    events.push(await probe("legacy"),await probe("array"));
    const observe=async()=>{
      const answer=await probe("observe");
      assert.equal(answer.status,200);
      events.push(answer);
      return answer.value.info;
    };
    assert.equal(await observe(),"1/0/0");
    const slow=probe("holdFirst");
    await waitFor("holdFirst validate");
    try{
      const health=await fetch(url+"/health",{signal:AbortSignal.timeout(2000)});
      assert.equal(health.status,200);
      events.push(await call("status?test=false",undefined,2000),await probe("static"));
      assert.equal(await observe(),"2/1/0");
      const edit=await fetch(url+"/ui/api/profiles/rotator/static",{method:"PATCH",
        headers:{cookie,"content-type":"application/json"},body:JSON.stringify({description:"Updated while validating"}),
        signal:AbortSignal.timeout(3000)});
      assert.equal(edit.status,200);
      assert(!trace().includes("holdFirst done"));
    }finally{release("holdFirst")}
    events.push(await slow);
    const paused=probe("pauseProbe");
    await waitFor("pauseProbe exchange");
    const {token}=JSON.parse(readFileSync(home+"/daemon.json","utf8"));
    const concurrent=fetch(url+"/v1/profiles/rotator/pauseProbe/credentials",{
      method:"POST",headers:{authorization:"Bearer "+token},signal:AbortSignal.timeout(10000)});
    try{
      events.push(await call("profiles",undefined,2000));
      assert(!trace().includes("pauseProbe done"));
    }finally{release("pauseProbe")}
    events.push(await paused);
    const response=await concurrent;
    assert.equal(response.status,200);
    const {credentials,refreshed}=await response.json();
    assert.deepEqual(credentials,{name:"pauseProbe",count:1});
    assert.equal(refreshed,false);
    assert.equal(trace().match(/pauseProbe exchange/g)?.length,1);
    assert.equal(await observe(),"3/0/1");
    // A provider can rotate a credential before its response reaches the
    // hub. Logout must not lose the replacement or repeat that exchange.
    const rotating=probe("pauseLogout");
    await waitFor("pauseLogout exchange");
    assert.equal((await call("logout",{},2000)).status,204);
    assert.equal((await call("profiles")).status,401);
    if(cmd===rust)assert.equal((await rotating).status,401);
    const queued=fetch(url+"/v1/profiles/rotator/pauseLogout/credentials",{
      method:"POST",headers:{authorization:"Bearer "+token},signal:AbortSignal.timeout(10000)});
    if(cmd===rust){
      await holdWriter(home,async()=>{
        release("pauseLogout");
        await waitFor("pauseLogout done");
        await Bun.sleep(150);
        assert.equal((await fetch(url+"/health",{signal:AbortSignal.timeout(2000)})).status,200);
        const initial=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
        assert.equal(initial.credentials.rotator.pauseLogout.count,0);
      });
    }else{
      release("pauseLogout");
      await rotating;
    }
    const grant=await queued;
    assert.equal(grant.status,200);
    const result=await grant.json();
    assert.deepEqual(result.credentials,{name:"pauseLogout",count:1},cmd[0]+" "+trace());
    assert.equal(result.refreshed,false);
    const disk=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    assert.equal(disk.credentials.rotator.pauseLogout.count,1);
    assert.equal(trace().match(/pauseLogout exchange/g)?.length,1);
    if(cmd===rust)assert(!trace().includes("pauseLogout validate"));
    await unlock();
    if(cmd===rust){
      const detached=probe("pauseAbandon");
      await waitFor("pauseAbandon exchange");
      const pending=probe("holdLogout");
      await waitFor("holdLogout validate");
      await call("logout",{},2000);
      assert.equal((await pending).status,401);
      assert.equal((await detached).status,401);
      release("holdLogout");
      await waitFor("holdLogout done");
      await unlock();
      const locked=probe("pauseLock");
      await waitFor("pauseLock exchange");
      await call("lock",{},2000);
      assert.equal((await locked).status,401);
      release("pauseLock");release("pauseAbandon");
      await waitFor("pauseLock done");await waitFor("pauseAbandon done");
      await unlock();
      const data=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
      assert.equal(data.credentials.rotator.pauseLock.count,0);
      assert.equal(data.credentials.rotator.pauseAbandon.count,0);
      assert.equal((await probe("observe")).value.info,"1/0/0");
    }else{
      release("holdLogout");release("pauseLock");release("pauseAbandon");
    }
    writeFileSync(home+"/events","");
    release("track");
    events.push(await call("status"),await probe("stale"),await probe("retry"),await probe("expired"));
    assert.equal(events.at(-4).value.services.rotator.find((row:any)=>row.profile==="static").description,"Updated while validating");
    assert.equal(events.at(-4).value.services.rotator.find((row:any)=>row.profile==="static").info,
      "stale exchange, stale validate, retry validate, retry exchange, retry validate, static validate");
    events.push(trace());
    const stored=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    for(const name of ["stale","retry","pauseProbe","pauseLock"])assert.equal(stored.credentials.rotator[name].count,1);
    if(cmd===rust){
      // A CLI exchange starts during validation. Its replacement must never
      // be forced through another exchange on the failed validation's behalf.
      writeFileSync(home+"/events","");
      release("race");
      const check=probe("holdFirst");
      await waitFor("holdFirst validate");
      const owner=Bun.spawn([...rust,"rotator","show","--profile","holdFirst"],{
        env:{...env,RACE_OWNER:"1"},timeout:15000,stderr:"inherit"
      });
      await waitFor("holdFirst exchange");
      release("resume-validate");
      await waitFor("validate resumed");
      await Bun.sleep(300);
      release("resume-exchange");
      assert.equal(await owner.exited,0);
      assert.notEqual((await check).status,200);
      assert.equal(trace().match(/holdFirst exchange/g)?.length,1);
      console.log("Dashboard discarded a forced refresh after a concurrent CLI rotation");
      // Replies exceed socket buffers and must never interleave.
      release("burst");
      await Promise.all(["stale","retry","static"].map(async name=>{
        const row=await probe(name);
        assert.equal(row.status,200);
        assert(row.value.info===name.repeat(120000));
      }));
      rmSync(home+"/burst");
      // A broken plugin host wakes every waiter. A later check imports a
      // new instance without replaying either hook on the new process.
      release("crash");
      const pending=probe("retry");
      await waitFor("pending");
      const failed=await Promise.all([pending,probe("static")]);
      for(const row of failed)assert.notEqual(row.status,200);
      assert.equal(trace().match(/pending/g)?.length,1);
      assert.equal(trace().match(/exit/g)?.length,1);
      rmSync(home+"/crash");
      rmSync(home+"/track");
      assert.equal((await probe("observe")).value.info,"1/0/0");
      console.log("Concurrent large replies, host failure and recovery passed");
      // A failed validation forces this exchange. After logout the hub
      // must still compare the grant with the owner's latest replacement.
      const late=url+"/v1/profiles/rotator/pauseLate";
      const replace=async(count:number)=>{
        const response=await fetch(late,{method:"PUT",headers:{authorization:"Bearer "+token,
          "content-type":"application/json"},body:JSON.stringify({credentials:{name:"pauseLate",count}}),
          signal:AbortSignal.timeout(3000)});
        assert.equal(response.status,201);
        await response.text();
      };
      await replace(0);
      const forced=probe("pauseLate");
      await waitFor("pauseLate exchange");
      assert(trace().includes("pauseLate validate 0"));
      assert.equal((await call("logout",{},2000)).status,204);
      assert.equal((await forced).status,401);
      await replace(99);
      release("pauseLate");
      await waitFor("pauseLate done");
      const current=await fetch(late+"/credentials",{method:"POST",headers:{authorization:"Bearer "+token},
        signal:AbortSignal.timeout(5000)});
      assert.equal(current.status,200);
      assert.equal((await current.json()).credentials.count,99);
      const saved=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
      assert.equal(saved.credentials.rotator.pauseLate.count,99);
      assert.equal(trace().match(/pauseLate exchange/g)?.length,1);
      console.log("Dashboard logout retained rotations, respected locks and preserved concurrent replacements");
    }
    return events;
  }finally{
    child.kill();await exit;clearTimeout(timer);rmSync(home,{recursive:true,force:true});
  }
}
const expected=await exercise(reference),actual=await exercise(rust);
assert.deepEqual(actual,expected);
console.log("Dashboard comparison, validation order, forced refresh, responsiveness, logout and locking passed");
