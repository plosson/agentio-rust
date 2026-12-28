import assert from "node:assert/strict";
import {copyFileSync,existsSync,mkdtempSync,readdirSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const phrase="temporary pairing removal fixture";
const seed=await encryptVault(JSON.stringify({
  version:1,config:{profiles:{whatsapp:["during","after"]}},credentials:{whatsapp:{}}
}),phrase);
async function exercise(native:boolean){
  const home=mkdtempSync("/tmp/pair-remove-"),file=home+"/vault.enc";
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
    AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  writeFileSync(home+"/vault.path",file);
  writeFileSync(file,seed);
  if(native){
    copyFileSync("./target/release/agentio",home+"/agentio");
    writeFileSync(home+"/agentio-session",`#!/usr/local/bin/bun
import {createInterface} from "node:readline";
for await(const line of createInterface({input:process.stdin})){
  const {op}=JSON.parse(line);
  if(op==="status")console.log(JSON.stringify({result:{state:"pairing",qr:"fixture"}}));
  if(op==="logout"&&JSON.parse(line).params.provisional){
    await Bun.write(import.meta.dir+"/rolled-back",process.cwd());
    console.log('{"result":null}');
  }
}
`,{mode:0o700});
  }
  const cmd=native?[home+"/agentio"]:["bun","--preload","./tests/whatsapp-peer-preload.ts","../src/index.ts"];
  try{
    return await withDashboard(cmd,async(base,cookie)=>{
      const {token}=await Bun.file(home+"/daemon.json").json();
      const key=Bun.spawnSync(["./target/release/agentio","key","create","other","--url",
        new URL(base).origin,"--all","--can-manage-profiles"],{env,stdin:"ignore",timeout:6000});
      assert.equal(key.exitCode,0,key.stderr.toString());
      const other=key.stdout.toString().trim();
      const results=[];
      for(const name of ["during","after"]){
        const path=new URL("/v1/sessions/whatsapp/"+name+"/pair",base);
        async function pair(method="GET",caller=token){
          const r=await fetch(path,{method,headers:{authorization:"Bearer "+caller,"content-type":"application/json"},
            body:method==="POST"?"{}":undefined,signal:AbortSignal.timeout(6000)});
          return {status:r.status,value:r.status===204?null:await r.json()};
        }
        assert.equal((await pair("POST")).status,202);
        let poll;
        for(let i=0;i<60;i++){
          poll=await pair();
          if(poll.value.qr)break;
          await Bun.sleep(50);
        }
        assert.equal(poll.value.qr,"fixture");
        const root=home+"/sessions/whatsapp";
        const provisional=native?root+"/"+readdirSync(root)[0]:null;
        if(name==="after")assert.equal((await pair("DELETE")).status,204);
        const removed=await fetch(base+"profiles/whatsapp/"+name,{method:"DELETE",headers:{cookie,"content-type":"application/json"}});
        assert.equal(removed.status,204,await removed.text());
        for(let i=0;i<60;i++){
          poll=await pair();
          if(poll.value.state!=="waiting")break;
          await Bun.sleep(50);
        }
        assert.equal((await pair("GET",other)).status,404);
        assert.equal((await pair("DELETE",other)).status,404);
        results.push(poll,await pair("DELETE"),await pair());
        if(native){
          assert.equal(await Bun.file(home+"/rolled-back").text(),provisional);
          assert.deepEqual(readdirSync(root),[]);
        }
      }
      const saved=JSON.parse(await decryptVault(await Bun.file(file).text(),phrase));
      assert.equal(saved.config.profiles.whatsapp?.length??0,0);
      assert.deepEqual(Object.keys(saved.credentials.whatsapp??{}),[]);
      return results;
    },env);
  }finally{rmSync(home,{recursive:true,force:true})}
}
const expected=await exercise(false);
const cancelled={status:200,value:{state:"error",message:"pairing was cancelled"}};
const cycle=[cancelled,{status:204,value:null},cancelled];
assert.deepEqual(expected,[...cycle,...cycle]);
assert.deepEqual(await exercise(true),expected);
console.log("Pairing results retained through dashboard removal during and after cancellation");
