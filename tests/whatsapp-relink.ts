import assert from "node:assert/strict";
import {copyFileSync,existsSync,mkdtempSync,readdirSync,rmSync,unlinkSync,writeFileSync} from "node:fs";
import {createInterface} from "node:readline";
import {Readable} from "node:stream";
import {networkInterfaces} from "node:os";
import {decryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const phrase="temporary relinking fixture";

async function exercise(native:boolean){
  const home=mkdtempSync("/tmp/wa-relink-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
    AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  const cli=(args:string[])=>{
    const child=Bun.spawnSync([...rust,...args],{env,stdin:"ignore",timeout:10000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  };
  const daemon=native?[home+"/agentio"]:["bun","--preload","./tests/whatsapp-peer-preload.ts","../src/index.ts"];
  const saved=async()=>JSON.parse(await decryptVault(await Bun.file(home+"/vault.enc").text(),phrase));
  const results=[];
  try{
    cli(["vault","init","--no-migrate"]);
    if(native){
      copyFileSync(rust[0],home+"/agentio");
      copyFileSync("tests/whatsapp-peer.ts",home+"/peer.ts");
      writeFileSync(home+"/agentio-session","#!/bin/sh\nexec /usr/local/bin/bun "+home+"/peer.ts\n",{mode:0o700});
    }
    await withDashboard(daemon,async(base,cookie)=>{
      const token=cli(["key","create","manager","--url",new URL(base).origin,"--all","--can-manage-profiles"]);
      async function link(cmd:readonly string[],name:string,remote:boolean,edit?:object){
        const child=Bun.spawn([...cmd,"whatsapp","profile","add","--profile",name,"--json"],{
          env:remote?{...env,AGENTIO_TOKEN:token,AGENTIO_HOME:home+"/client",AGENTIO_PASSPHRASE:""}:env,
          stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:16000});
        const events=[];
        try{
          for await(const line of createInterface({input:Readable.fromWeb(child.stdout)})){
            const event=JSON.parse(line);
            events.push(event);
            if(event.event!=="qr")continue;
            if(edit){
              const r=await fetch(base+"profiles/whatsapp/"+name,{method:"PATCH",
                headers:{cookie,"content-type":"application/json"},body:JSON.stringify(edit)});
              assert.equal(r.status,200,await r.text());
            }
            writeFileSync(home+"/scan","ok");
          }
          assert.equal(await child.exited,0,await new Response(child.stderr).text());
          assert.deepEqual(events,[{v:1,event:"qr",qr:"fixture"},{v:1,event:"paired",profile:name,number:"+12345678"}]);
          results.push(events);
          unlinkSync(home+"/scan");
        }finally{child.kill()}
      }
      for(const [name,first,second] of [["one",bun,rust],["two",rust,bun]] as const){
        await link(first,name,false);
        const before=(await saved()).credentials.whatsapp[name];
        const description="Edited while linking "+name;
        await link(second,name,true,{readOnly:true,description});
        const vault=await saved(),after=vault.credentials.whatsapp[name];
        assert.notDeepEqual(before,after);
        assert.deepEqual(vault.config.profiles.whatsapp.find(p=>p.name===name),{name,readOnly:true,description});
        if(native)assert.deepEqual(readdirSync(home+"/sessions/whatsapp").sort(),
          Object.values(vault.credentials.whatsapp).map(c=>c.sessionId).sort());
      }
    },env);
    await withDashboard(daemon,async(base,cookie)=>{
      for(const name of ["one","two"]){
        const url=base+"profiles/whatsapp/"+name+"/status";
        const r=await fetch(url,{headers:{cookie}});
        assert.equal(r.status,200);
        const status=await r.json();
        assert.equal(status.readOnly,true);
        assert.equal(status.description,"Edited while linking "+name);
        assert.equal(status.status,"ok");
        results.push(status);
        for(const client of [rust,bun]){
          const child=Bun.spawnSync([...client,"whatsapp","send","Team","fixture","--profile",name],
            {env,stdin:"ignore",timeout:10000});
          assert.notEqual(child.exitCode,0);
          results.push(child.exitCode);
          assert.match(child.stderr.toString(),/read-only/);
        }
        assert(!existsSync(home+"/requests"));
      }
    },env);
    return results;
  }finally{rmSync(home,{force:true,recursive:true})}
}
const expected=await exercise(false);
assert.deepEqual(await exercise(true),expected);
console.log("Both WhatsApp clients matched across pairing, remote relinking, concurrent edits and daemon restart");
