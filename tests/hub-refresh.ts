import {holdWriter} from "./hold-writer";
import { encryptVault, decryptVault } from "../../src/vault/crypto";
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const phrase="temporary refresh passphrase";
async function exercise(cmd:string[]){
  const home=mkdtempSync("/tmp/hub-refresh-");
  const env={AGENTIO_PLUGIN_PATHS:home+"/rotator.ts",...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
  function cli(args:string[]){
    const child=Bun.spawnSync([...rust,...args],{env,timeout:10000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  writeFileSync(home+"/rotator.ts",`
    import {CliError} from "/work/src/utils/errors";
    import {appendFileSync,existsSync} from "node:fs";
    export default {apiVersion:1,id:"rotator",displayName:"Rotator",description:"Refresh fixture",
      profile:{
        async setup(){return {credentials:{}}},
        async validate(){return {valid:true}},
        refresh:{secretFields:["privateKey","1"],applies(c){
            if(c[0]==="reject")throw Error("Eligibility rejected "+c[1]);
            if(c.name==="config")throw new CliError("CONFIG_ERROR","Missing setting");
            if(c.name==="api")throw new CliError("API_ERROR","Provider not responding");
            if(c.name==="gate")throw Error("Eligibility unavailable");
            if(c.name==="provider")throw Object.assign(Error("Eligibility unavailable"),{code:"AUTH_FAILED",suggestion:"PRIVATE hint"});
            if(c.name==="plain")throw "Eligibility unavailable";
            if(c.name==="malformed")throw new CliError("INVALID_PARAMS","Invalid expiry","Repair metadata");
            return c.name!=="static";
          },
          isStale:(c,now,buffer)=>buffer===600000&&(c.count===0||c[0]==="rotate"),
          async run(c){
            if(c[0]==="rotate")return {name:"upgrade",count:1,privateKey:"PRIVATE rotated"};
            const root=process.env.HOME+"/";
            appendFileSync(root+"events",c.name+" start\\n");
            if(c.name==="expired")throw new CliError("TOKEN_EXPIRED","Sign in again","Renew access");
            if(c.name==="auth")throw new CliError("AUTH_EXPIRED","Authorization ended","Contact admin");
            if(c.name==="echo")throw Error("Rejected "+c.privateKey);
            if(c.name==="broken")throw Error("Upstream unavailable");
            if(c.name.startsWith("slow")){
              const end=Date.now()+10000;
              while(!existsSync(root+c.name)&&Date.now()<end)await Bun.sleep(20);
              if(!existsSync(root+c.name))throw Error("Timed out");
            }
            appendFileSync(root+"events",c.name+" done\\n");
            return {...c,count:c.count+1,privateKey:"PRIVATE replacement"};
          }
        }
      },commands:[{path:"show",description:"Show",examples:["agentio rotator show"],async run(){return {}}}]
    };
  `);
  cli(["vault","init","--no-migrate"]);
  const path=readFileSync(home+"/vault.path","utf8").trim();
  const names=["config","api","gate","provider","plain","malformed","static","normal","expired","auth","broken","slow1","slow2","slow3","slow4","slow5","slow6","fast","readonly","imported","probe","echo"];
  const data={version:1,config:{profiles:{
    spotify:["legacy","array","flag","unicode"],
    rotator:["legacy","array","flag","upgrade","arrayecho","unicode","tail",...names.map(name=>({name,readOnly:name==="imported"?1:name==="readonly"})),"empty"],
    retired:["gone","empty"],whatsapp:["device"],secrets:["shared","legacy","absent"]
  }},credentials:{
    spotify:{unicode:"🚀λ",legacy:"demo",array:["one","two"],flag:true},
    rotator:{unicode:"🚀λ",tail:"x🚀",legacy:"demo",array:["one","PRIVATE"],flag:5,upgrade:["rotate"],arrayecho:["reject","PRIVATE index"],
      ...Object.fromEntries(names.map(name=>[name,{name,count:0,privateKey:"PRIVATE original"}]))},
    retired:{gone:{secret:"PRIVATE"}},whatsapp:{device:{storeKey:"PRIVATE"}},secrets:{shared:{values:{}},legacy:"legacy",absent:false}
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
    const key=cli(["key","create","reader","--url",url,"--all"]);
    const limited=cli(["key","create","limited","--url",url,"--profiles","rotator/slow2","--read-only"]);
    const forbidden=await fetch(url+"/v1/profiles/rotator/normal/credentials",{method:"POST",headers:{authorization:"Bearer "+limited}});
    assert.equal(forbidden.status,403);
    async function request(profile:string,status=false,query="",token=key){
      const route=profile+(status?"":"/credentials")+query;
      const res=await fetch(url+"/v1/profiles/"+route,{method:status?"GET":"POST",
        headers:{authorization:"Bearer "+token},signal:AbortSignal.timeout(18000)});
      const value=await res.json();
      assert(!JSON.stringify(value).includes("PRIVATE"));
      return {route,status:res.status,value};
    }
    for(const id of ["rotator/config","rotator/api","rotator/gate","rotator/provider","rotator/plain","rotator/malformed","secrets/legacy","secrets/absent","retired/gone","retired/empty","whatsapp/device","secrets/shared","rotator/empty",
        "rotator/unknown","rotator/static","rotator/expired","rotator/auth","rotator/broken","rotator/readonly","rotator/imported"]){
      events.push(await request(id,true),await request(id),await request(id,false,"?refresh=false"));
    }
    for(const id of ["rotator/legacy","rotator/flag","rotator/array","spotify/legacy","spotify/flag","spotify/array"]){
      events.push(await request(id,true),await request(id),await request(id,false,"?refresh=false"));
    }
    for(const [id,expected] of [
      ["spotify/unicode",{"0":"\ud83d","1":"\ude80","2":"λ"}],
      ["rotator/unicode",{"0":"\ud83d","2":"λ"}],
      ["rotator/tail",{"0":"x","2":"\ude80"}]
    ] as const){
      for(const query of ["","?refresh=false"]){
        const result=await request(id,false,query);
        assert.deepEqual(result.value.credentials,expected,id+query);
        events.push(result);
      }
    }
    const upgrade=await request("rotator/upgrade");
    assert.equal(upgrade.value.refreshed,true);
    assert.deepEqual(upgrade.value.credentials,{name:"upgrade",count:1});
    events.push(upgrade,await request("rotator/upgrade"));
    for(const q of ["?refresh=%66alse","?refresh=true&refresh=false","?refresh=false&refresh=true",""])
      events.push(await request("rotator/normal",false,q));
    events.push(await request("rotator/probe",true,"?refresh=false"),await request("rotator/probe"));
    const trace=()=>readFileSync(home+"/events","utf8");
    async function waitFor(line:string){
      for(let i=0;i<200;i++){if(trace().includes(line))return;await Bun.sleep(20)}
      throw Error("Did not observe "+line);
    }
    const release=(name:string)=>writeFileSync(home+"/"+name,"ok");
    const first=request("rotator/slow1");
    await waitFor("slow1 start");
    try{
      const second=request("rotator/slow1");
      const health=await fetch(url+"/health",{signal:AbortSignal.timeout(2000)});
      assert.equal(health.status,200);
      events.push(await request("rotator/fast"));
      assert(!trace().includes("slow1 done"));
      release("slow1");
      events.push(await first,await second);
      assert.equal(trace().match(/slow1 start/g)?.length,1);
    }finally{release("slow1")}
    const saved=async()=>JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    const rotated=(await saved()).credentials.rotator;
    assert.deepEqual(rotated.array,["one","PRIVATE"]);
    assert.equal(rotated.legacy,"demo");
    assert.equal(rotated.upgrade.privateKey,"PRIVATE rotated");
    assert.equal(rotated.slow1.privateKey,"PRIVATE replacement");
    assert.equal(rotated.expired.privateKey,"PRIVATE original");
    if(cmd===rust){
      const arrayEcho=await request("rotator/arrayecho");
      assert.match(arrayEcho.value.error,/Eligibility rejected \[redacted\]/);
      const echo=await request("rotator/echo");
      assert.equal(echo.status,409);
      assert.match(echo.value.error,/Rejected \[redacted\]/);
      // A caller can lose access, or a profile can change, while the
      // exchange runs. A late result must never overwrite a replacement.
      const pendingCommit=request("rotator/slow6");
      await waitFor("slow6 start");
      await holdWriter(home,async()=>{
        release("slow6");
        await waitFor("slow6 done");
        await Bun.sleep(200);
        assert.equal((await fetch(url+"/health",{signal:AbortSignal.timeout(1500)})).status,200);
        assert.equal((await saved()).credentials.rotator.slow6.count,0);
      });
      assert.equal((await pendingCommit).value.refreshed,true);
      assert.equal((await saved()).credentials.rotator.slow6.count,1);
      assert.equal(trace().match(/slow6 start/g)?.length,1);

      const revoked=request("rotator/slow2",false,"",limited);
      await waitFor("slow2 start");
      const {kid}=JSON.parse(Buffer.from(limited.split(".")[1],"base64url").toString());
      cli(["key","revoke",kid]);
      release("slow2");
      assert.equal((await revoked).status,401);
      assert.equal((await saved()).credentials.rotator.slow2.count,0);

      const replaced=request("rotator/slow3");
      await waitFor("slow3 start");
      const {token}=JSON.parse(readFileSync(home+"/daemon.json","utf8"));
      const updated=await fetch(url+"/v1/profiles/rotator/slow3",{
        method:"PUT",headers:{authorization:"Bearer "+token,"content-type":"application/json"},
        body:JSON.stringify({credentials:{name:"slow3",count:99,privateKey:"PRIVATE changed"}}),
        signal:AbortSignal.timeout(5000)});
      assert.equal(updated.status,201);
      release("slow3");
      assert.equal((await replaced).status,409);
      assert.equal((await saved()).credentials.rotator.slow3.count,99);

      const auth=await fetch(url+"/ui/api/unlock",{method:"POST",
        headers:{"content-type":"application/json"},body:JSON.stringify({passphrase:phrase})});
      assert.equal(auth.status,200);
      const cookie=auth.headers.get("set-cookie")!.split(";")[0];
      const locked=request("rotator/slow4");
      await waitFor("slow4 start");
      const lock=await fetch(url+"/ui/api/lock",{method:"POST",body:"{}",
        headers:{cookie,"content-type":"application/json"},signal:AbortSignal.timeout(3000)});
      assert.equal(lock.status,204);
      assert.equal((await locked).status,503);
      release("slow4");
      await waitFor("slow4 done");
      assert.equal((await saved()).credentials.rotator.slow4.count,0);
      console.log("Revocation, profile replacement and vault lock during refresh passed");
      const unlock=async()=>{
        const res=await fetch(url+"/ui/api/unlock",{method:"POST",
          headers:{"content-type":"application/json"},body:JSON.stringify({passphrase:phrase})});
        assert.equal(res.status,200);
      };
      await unlock();
      const changing=request("rotator/slow5");
      await waitFor("slow5 start");
      const waiting=request("rotator/slow5");
      await Bun.sleep(125);
      const before=readFileSync(path),copy=home+"/copy.enc";
      writeFileSync(copy,before);
      writeFileSync(home+"/vault.path","\uFEFF "+copy+"\r\n");
      await unlock();
      assert.equal((await changing).status,503);
      assert.equal((await waiting).status,503);
      release("slow5");
      await waitFor("slow5 done");
      assert.equal((await request("rotator/slow5",false,"?refresh=false")).value.credentials.count,0);
      assert(readFileSync(path).equals(before));
      assert(readFileSync(copy).equals(before));
      console.log("Vault switch cancelled running and queued refreshes across identical vault copies");
    }
    return events;
  }finally{
    child.kill();await exit;clearTimeout(timer);rmSync(home,{recursive:true,force:true});
  }
}
const expected=await exercise(reference),actual=await exercise(rust);
assert.equal(actual.length,expected.length);
for(const [i,event] of expected.entries())assert.deepEqual(actual[i],event);
console.log(expected.length,"hub credential comparisons and concurrent refresh checks passed");
