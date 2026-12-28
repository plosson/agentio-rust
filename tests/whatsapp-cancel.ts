import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];

async function cancel(cli:string[],remote:boolean,afterQr:boolean){
  const home=mkdtempSync("/tmp/wa-cancel-");
  const calls:string[]=[];
  let interrupt:()=>void;
  const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
    const path=new URL(req.url).pathname;
    assert.equal(req.headers.get("authorization"),"Bearer "+token);
    if(path==="/v1/profiles")return Response.json({profiles:[],canManageProfiles:true,services:[]});
    assert.equal(path,"/v1/sessions/whatsapp/demo/pair");
    calls.push(req.method);
    if(req.method==="GET"){
      if(afterQr&&calls.length===2)return Response.json({state:"pairing",qr:"fixture"});
      // A slow poll should not prevent the CLI from cancelling the link.
      interrupt();
      await Bun.sleep(2500);
      if(!calls.includes("DELETE"))calls.push("late reply");
      return Response.json({state:"paired",account:"demo"});
    }
    // The phone may have linked before the daemon saw the cancellation.
    // A failed cleanup still leaves the CLI interrupted.
    if(afterQr&&req.method==="DELETE")return Response.json({code:"NOT_FOUND",error:"gone"},{status:404});
    return Response.json({ok:true});
  }});
  const url=server.url.origin;
  const token=remote?"agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo":"local-fixture";
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",
    AGENTIO_PASSPHRASE:"temporary cancellation fixture",AGENTIO_TOKEN:remote?token:""};
  try{
    if(!remote){
      assert.equal(Bun.spawnSync([...cli,"vault","init","--no-migrate"],{env,stdin:"ignore"}).exitCode,0);
      writeFileSync(home+"/daemon.json",JSON.stringify({url,pid:process.pid,token}));
    }
    const child=Bun.spawn([...cli,"whatsapp","profile","add","--profile","demo","--json"],{
      env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
    interrupt=()=>child.kill("SIGINT");
    const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
    return {calls:[...calls],code,out,err};
  }finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
}
for(const remote of [false,true])for(const afterQr of [false,true]){
  const expected=await cancel(bun,remote,afterQr);
  assert.deepEqual(expected.calls,afterQr?["POST","GET","GET","DELETE"]:["POST","GET","DELETE"]);
  assert.equal(expected.code,130);
  assert.equal(expected.err,"");
  if(afterQr)assert.deepEqual(JSON.parse(expected.out),{v:1,event:"qr",qr:"fixture"});
  else assert.equal(expected.out,"");
  assert.deepEqual(await cancel(rust,remote,afterQr),expected);
}
console.log("WhatsApp pairing cancelled during an outstanding local and hub poll");
