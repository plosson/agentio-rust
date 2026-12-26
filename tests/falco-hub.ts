import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {createInterface} from "node:readline";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
const pass="temporary hub rotation fixture";
const profile={userEmail:"user@example.test",organizationId:"org",organizationName:"Org",
  accessToken:"old-access",refreshToken:"private-old",refreshExpiryDate:4102444800000,
  expiryDate:Date.now()+450000};
const grants={rotating:profile,fresh:{...profile,expiryDate:4102444800000},
  interrupted:{...profile,refreshToken:"private-interrupted"},denied:{...profile,refreshToken:"private-denied"},
  expired:{...profile,refreshExpiryDate:0},failed:{...profile,refreshToken:"private-failed"}};
const initial={version:1,config:{profiles:{falco:Object.keys(grants).map(name=>({name}))}},
  credentials:{falco:grants}};
async function exercise(native:boolean){
  const home=mkdtempSync("/tmp/falco-hub-");
  const calls:string[]=[];
  const provider=await interruptedProvider(async req=>{
    const path=new URL(req.url).pathname;
    if(path==="/peppol/documents/org"){
      assert.equal(req.headers.get("authorization"),"Bearer old-access");
      calls.push("list");
      return {status:200,data:[],complete:true};
    }
    assert.equal(path,"/oauth2/token");
    const form=Object.fromEntries(await req.formData());
    assert.equal(form.grant_type,"refresh_token");
    assert.equal(form.scope,"myhorus billing oclaf");
    if(form.refresh_token==="private-failed"){
      calls.push("failed");
      return {status:401,data:{error:"rejected"},complete:true};
    }
    if(form.refresh_token==="private-interrupted"){
      calls.push("interrupted");
      return {status:200,data:{access_token:"private-partial",refresh_token:"private-unused",expires_in:3600,refresh_token_expires_in:7200},chunked:true};
    }
    if(form.refresh_token==="private-denied"){
      calls.push("denied");
      return {status:401,data:{error:"private-detail"}};
    }
    assert.equal(form.refresh_token,"private-old");
    calls.push("rotate");
    await Bun.sleep(200);
    return {status:200,complete:true,data:{metadata:JSON.parse("[".repeat(200)+"0"+"]".repeat(200)),access_token:"new-access",refresh_token:"private-new",
      expires_in:"3600.125",refresh_token_expires_in:7200.25}};
  });
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:pass,
    NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_KEEPALIVE_HOURS:"0",FALCO_FIXTURE:provider.origin};
  function cli(...args:string[]){
    const child=Bun.spawnSync(["./target/release/agentio",...args],{env,timeout:10000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  const reference=["bun","--preload","./tests/falco-preload.ts","../src/index.ts"];
  const fixture=(name:string)=>[process.env.RUST_TEST_BIN!,"--exact","falco::comparison::"+name,"--ignored","--nocapture"];
  try{
    cli("vault","init","--no-migrate");
    const path=readFileSync(home+"/vault.path","utf8").trim();
    writeFileSync(path,await encryptVault(JSON.stringify(initial),pass));
    // Seven and a half minutes is outside the CLI window but inside the hub window.
    const args=["falco","peppol","list","--profile","rotating"];
    const list=Bun.spawn(native?fixture("fixture"):[...reference,...args],{
      env:{...env,FALCO_CASE:JSON.stringify(args)},stdout:"ignore",stderr:"pipe",timeout:10000});
    assert.equal(await list.exited,0,await new Response(list.stderr).text());
    assert.deepEqual(calls,["list"]);
    const cmd=native?fixture("hub_fixture"):[...reference,"daemon","start","--json","--host","127.0.0.1","--port","0"];
    const child=spawn(cmd[0],cmd.slice(1),{env:{...env,AGENTIO_PASSPHRASE:undefined}});
    const exit=once(child,"exit"),timer=setTimeout(()=>child.kill("SIGKILL"),40000);
    child.stderr!.resume();
    try{
      const lines=createInterface({input:child.stdout!});
      let url="";
      for await(const line of lines){
        if(!line.startsWith("{"))continue;
        url=JSON.parse(line).url;
        if(url)break;
      }
      assert.match(url,/^http:\/\/127\.0\.0\.1:\d+$/);
      const unlock=await fetch(url+"/ui/api/unlock",{method:"POST",
        headers:{"content-type":"application/json"},body:JSON.stringify({passphrase:pass})});
      assert.equal(unlock.status,200);
      const key=cli("key","create","reader","--url",url,"--all");
      async function request(name:string,query=""){
        const reply=await fetch(url+"/v1/profiles/falco/"+name+"/credentials"+query,{
          method:"POST",headers:{authorization:"Bearer "+key},signal:AbortSignal.timeout(10000)});
        const body=await reply.json();
        assert(!JSON.stringify(body).includes("private-"));
        return {status:reply.status,body};
      }
      const events=[];
      for(const name of ["fresh","expired","failed","interrupted","denied"])events.push(await request(name));
      events.push(await request("rotating","?refresh=false"));
      assert.deepEqual(events.map(e=>e.status),[200,409,409,409,409,200]);
      assert.deepEqual(calls,["list","failed","interrupted","denied"]);
      const start=Date.now();
      const pair=await Promise.all([request("rotating"),request("rotating")]);
      pair.sort((a,b)=>Number(b.body.refreshed)-Number(a.body.refreshed));
      assert.deepEqual(pair.map(r=>r.body.refreshed),[true,false]);
      const saved=JSON.parse(await decryptVault(readFileSync(path,"utf8"),pass)).credentials.falco;
      const issued=saved.rotating.expiryDate-3600125;
      assert(issued>=start&&issued<=Date.now());
      assert.equal(saved.rotating.refreshExpiryDate,issued+7200250);
      assert.equal(saved.rotating.refreshToken,"private-new");
      for(const name of ["fresh","expired","failed","interrupted","denied"] as const)assert.deepEqual(saved[name],grants[name]);
      for(const result of [...pair,await request("rotating")]){
        assert.equal(result.status,200);
        const c=result.body.credentials;
        assert.equal(c.accessToken,"new-access");
        assert.equal(c.expiryDate,saved.rotating.expiryDate);
        assert.equal(c.refreshExpiryDate,saved.rotating.refreshExpiryDate);
        c.expiryDate-=issued;
        c.refreshExpiryDate-=issued;
        events.push(result);
      }
      assert.deepEqual(calls,["list","failed","interrupted","denied","rotate"]);
      return events;
    }finally{
      if(child.exitCode===null)child.kill();
      await exit;
      clearTimeout(timer);
    }
  }finally{provider.stop();rmSync(home,{recursive:true,force:true})}
}
const expected=await exercise(false);
assert.deepEqual(await exercise(true),expected);
console.log("Falco CLI and hub refresh windows, concurrent rotation, persistence and redaction matched");
