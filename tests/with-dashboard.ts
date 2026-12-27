import assert from "node:assert/strict";
import {existsSync} from "node:fs";

export async function withDashboard<T>(cmd:string[], check:(base:string,cookie:string)=>Promise<T>){
  assert(existsSync("/.dockerenv"));
  assert(process.env.AGENTIO_HOME?.startsWith("/tmp/"));
  const child=Bun.spawn([...cmd,"daemon","start","--json","--host","127.0.0.1","--port","0"],{
    env:{...process.env,AGENTIO_KEEPALIVE_HOURS:"0"},stdout:"pipe",stderr:"pipe",timeout:90000});
  try{
    let line="";
    for await(const part of child.stdout){
      line+=new TextDecoder().decode(part);
      if(line.includes("\n"))break;
    }
    const base=JSON.parse(line.split("\n")[0]).url+"/ui/api/";
    const login=await fetch(base+"unlock",{method:"POST",headers:{"content-type":"application/json"},
      body:JSON.stringify({passphrase:process.env.AGENTIO_PASSPHRASE})});
    assert(login.ok,await login.text());
    const cookie=login.headers.get("set-cookie")!.split(";")[0];
    return await check(base,cookie);
  }finally{
    child.kill();
    await child.exited;
  }
}
