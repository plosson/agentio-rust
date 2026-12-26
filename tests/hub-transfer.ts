import {nestedMetadata} from "./nested-json";
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
assert(existsSync("/.dockerenv"));

const rust=["./target/release/agentio"], bun=["bun","../src/index.ts"];
const payload="λ🚀".repeat(1850000)+"-end";
const digest=(bytes:string|Buffer)=>createHash("sha256").update(bytes).digest("hex");
assert(Buffer.byteLength(payload)>10*1024*1024);
async function exercise(server:string[],writer:string[]){
  const home=mkdtempSync("/tmp/hub-transfer-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home+"/owner",AGENTIO_TOKEN:"",
    AGENTIO_PASSPHRASE:"disposable large transfer fixture",AGENTIO_PLUGIN_PATHS:home+"/example.ts",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
  writeFileSync(home+"/example.ts",`
    import {createHash} from "node:crypto";
    import {readFileSync} from "node:fs";
    export default {apiVersion:1,id:"example",displayName:"Example",description:"Large transfers",
      profile:{
        setup(){return {credentials:{text:readFileSync(process.env.HOME+"/input","utf8")},suggestedProfileName:"demo"}},
        validate(){return {valid:true}}
      },
      commands:[{path:"digest",description:"Check content",examples:["agentio example digest"],
        run(_,ctx){return createHash("sha256").update(ctx.credentials.text).digest("hex")}}]};
  `);
  writeFileSync(home+"/input",payload);
  function run(command:string[],args:string[],token="",input=""){
    const child=Bun.spawnSync([...command,...args],{env:token?{...env,
      AGENTIO_HOME:home+"/client",AGENTIO_TOKEN:token,AGENTIO_PASSPHRASE:""}:env,
      stdin:input?Buffer.from(input):"ignore",timeout:30000,maxBuffer:20*1024*1024});
    assert.equal(child.exitCode,0,args.join(" ")+" "+child.stderr.toString().slice(0,200));
    return child.stdout;
  }
  run(rust,["vault","init","--no-migrate"]);
  run(rust,["secrets","profile","add","--profile","demo"]);
  const child=spawn(server[0],[...server.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
  const timer=setTimeout(()=>child.kill("SIGKILL"),120000);
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  child.stderr!.resume();
  try{
    const {url}=JSON.parse((await once(lines,"line"))[0]);
    const manager=run(rust,["key","create","writer","--url",url,"--profiles","secrets/demo","--can-manage-profiles"]).toString().trim();
    if(writer===rust){
      // Exercise the HTTP boundary without storing a huge credential.
      const endpoint=url+"/v1/profiles/secrets/demo";
      const cap=128*1024*1024;
      const body=Buffer.alloc(cap+1,32);
      body.write('{"credentials":{"values":{}},"replaceOnly":true}');
      for(const size of [cap,cap+1]){
        const response=await fetch(endpoint,{method:"PUT",body:body.subarray(0,size),
          headers:{"content-type":"application/json",authorization:"Bearer "+manager},
          signal:AbortSignal.timeout(30000)});
        assert.equal(response.status,size===cap?201:413,server[0]+" "+size);
        await response.arrayBuffer();
      }
    }
    const endpoint=url+"/v1/profiles/secrets/demo";
    const headers={"content-type":"application/json",authorization:"Bearer "+manager};
    const replace=(extra:unknown)=>fetch(endpoint,{method:"PUT",headers,
      body:JSON.stringify({credentials:{values:{SAMPLE:"preserved"},extra},replaceOnly:true})});
    const arrays=(n:number)=>JSON.parse("[".repeat(n)+"0"+"]".repeat(n));
    const extra=server===rust?arrays(508):nestedMetadata;
    const updated=await replace(extra);
    assert.equal(updated.status,201,await updated.text());
    if(server===rust){
      // The PUT body fits in 512 levels, but storing it under credentials.secrets.demo adds two.
      const rejected=await replace(arrays(509));
      assert.equal(rejected.status,400);
      assert.match(await rejected.text(),/nesting/);
    }
    const grant=await fetch(endpoint+"/credentials?refresh=false",{method:"POST",headers});
    assert.equal(grant.status,200);
    assert.deepEqual((await grant.json()).credentials.extra,extra);
    for(const reader of [rust,bun]){
      assert.equal(run(reader,["secrets","get","SAMPLE"],manager).toString(),"preserved");
      assert.equal(run(reader,["secrets","get","SAMPLE"]).toString(),"preserved");
    }
    run(writer,["secrets","set","LARGE"],manager,payload+"\n");
    for(const reader of [rust,bun]){
      assert.equal(digest(run(reader,["secrets","get","LARGE"],manager)),digest(payload));
    }
    assert.equal(digest(run(rust,["secrets","get","LARGE"])),digest(payload));
    run(writer,["secrets","unset","LARGE"],manager);
    run(writer,["example","profile","add","--read-only"],manager);
    for(const reader of [rust,bun]){
      assert.equal(run(reader,["example","digest"],manager).toString().trim(),digest(payload));
    }
    assert.match(run(rust,["profile","list","example"]).toString(),/demo \[read-only\]/);
    console.log(server[0],"hub and",writer[0],"writer passed native and SDK transfers with both readers");
  }finally{
    child.kill();await exit;clearTimeout(timer);lines.close();rmSync(home,{recursive:true,force:true});
  }
}
await exercise(bun,rust);
await exercise(rust,bun);
await exercise(rust,rust);
