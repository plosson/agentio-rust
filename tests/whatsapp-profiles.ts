import assert from "node:assert/strict";
import {copyFileSync,existsSync,mkdirSync,mkdtempSync,readdirSync,readFileSync,rmSync,statSync,writeFileSync} from "node:fs";
import {profileDaemons,clientEnv} from "./profile-daemons";
import {bytes} from "./whatsapp-peer";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/wa-profiles-"),out=home+"/downloads",log=home+"/requests";
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:"temporary phone fixture",AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const init=Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env:process.env});
assert.equal(init.exitCode,0,init.stderr.toString());
const {createStore}=await import("../../src/daemon/plugin-store");
const {updateVault}=await import("../../src/vault/vault");
const credentials:Record<string,{sessionId:string,sessionKey:string,storeKey:string}>={};
for(const [name,id] of [["demo","a"],["reader","b"]]){
  const {key,store}=await createStore("whatsapp",name);
  store.close();
  const sessionId=id.repeat(64),folder=home+"/sessions/whatsapp/"+sessionId;
  mkdirSync(folder,{recursive:true});
  writeFileSync(folder+"/device.db","synthetic");
  credentials[name]={sessionId,sessionKey:"c".repeat(64),storeKey:key};
}
await updateVault(v=>{
  v.config.profiles.whatsapp=[{name:"demo"},{name:"reader",readOnly:true}];
  v.credentials.whatsapp=credentials;
});
copyFileSync(rust[0],home+"/agentio");
copyFileSync("tests/whatsapp-peer.ts",home+"/peer.ts");
writeFileSync(home+"/agentio-session","#!/bin/sh\nexec /usr/local/bin/bun "+home+"/peer.ts\n",{mode:0o700});
const baseline=new Map<string,unknown>();
let comparisons=0;
try{
  await profileDaemons(()=>process.env,["whatsapp/demo","whatsapp/reader"],async hub=>{
    for(const [profile,restricted] of [["demo",false],["reader",false],["demo",true]] as const){
      const readOnly=restricted||profile==="reader";
      async function compare(step:string[],input=""){
        const args=["whatsapp",...step,"--profile",profile];
        const label=JSON.stringify([args,restricted,input]);
        async function run(native:boolean){
          rmSync(out,{force:true,recursive:true});mkdirSync(out);
          writeFileSync(log,"");
          const env={...process.env,...clientEnv(hub,native?"rust":"bun",restricted)};
          const child=Bun.spawn([...(native?rust:bun),...args],{env,stdin:input?new Blob([input]):"ignore",
            stdout:"pipe",stderr:"pipe",timeout:12000});
          const [code,stdout,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
          for(const key of [hub.token,hub.restricted])assert(!(stdout+err).includes(key));
          const calls=readFileSync(log,"utf8").split("\n").filter(Boolean).map(line=>JSON.parse(line));
          const denied=readOnly&&step[0]==="send";
          assert.equal(code===0,!denied,label+" "+err);
          if(denied)assert.match(err,/read-only/);
          const ops=denied||step[0]==="status"?[]:step.includes("--download-media")?["read","media"]:[step[0]==="download"?"media":step[0]];
          assert.deepEqual(calls.map(c=>c.op),ops,label);
          for(const call of calls){
            assert.equal(call.readOnly,readOnly);
            if(call.op==="read")assert.equal(call.params.receipts,!readOnly&&!step.includes("--no-read-receipts"));
          }
          const files=readdirSync(out).map(name=>{
            if(step[2]==="extra")assert.equal(name,"1970-01-01_00-00-10_extra.png");
            const path=out+"/"+name;
            assert.deepEqual(readFileSync(path),bytes);
            return [name,statSync(path).mode&0o777];
          });
          assert.equal(files.length,Number(ops.includes("media")));
          return {code,stdout,err,calls,files};
        }
        const reference=await run(false);
        assert.deepEqual(await run(true),reference,label);
        // Each daemon listens on a different ephemeral port.
        if(step[0]==="status"){
          assert(reference.stdout.includes(hub.origin+" (hub)"));
          reference.stdout=reference.stdout.replace(hub.origin,"<hub>");
        }
        if(baseline.has(label))assert.deepEqual(reference,baseline.get(label),label);
        else baseline.set(label,reference);
        comparisons++;
      }
      for(const step of [["status"],["contacts"],["contacts","Él"],["conversations"],["conversations","--unread-only","--limit","3"],
          ["read","Team","--last","2"],["read","Team","--no-read-receipts"],["read","Team","--download-media",out],
          ["download","Team","img","--out",out],["download","Team","extra","--out",out]])await compare(step);
      await compare(["send","Team","Hello"]);
      await compare(["send","Team"],"  Message from stdin\n");
    }
  },{rust:[home+"/agentio"],bun:["bun","--preload","./tests/whatsapp-peer-preload.ts","../src/index.ts"]});
  assert.equal(comparisons,baseline.size*2);
  console.log("Matched",comparisons,"WhatsApp comparisons through both daemons");
}finally{rmSync(home,{force:true,recursive:true})}
