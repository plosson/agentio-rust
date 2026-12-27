import assert from "node:assert/strict";
import {existsSync} from "node:fs";

export async function withDashboard<T>(cmd:string[], check:(base:string,cookie:string)=>Promise<T>,env=process.env){
  assert(existsSync("/.dockerenv"));
  assert(env.AGENTIO_HOME?.startsWith("/tmp/"));
  const args=["daemon","start","--json","--host","127.0.0.1","--port","0"];
  const harness=cmd[0]===process.env.RUST_TEST_BIN;
  const child=Bun.spawn(harness?cmd:[...cmd,...args],{
    env:{...env,...(harness?{STATUS_ARGS:JSON.stringify(args)}:{}),AGENTIO_KEEPALIVE_HOURS:"0"},stdout:"pipe",stderr:"pipe",timeout:90000});
  try{
    let line="";
    const marker=harness?"BEGIN OUTPUT\n":"";
    for await(const part of child.stdout){
      line+=new TextDecoder().decode(part);
      if(line.includes(marker)&&line.slice(line.indexOf(marker)+marker.length).includes("\n"))break;
    }
    assert(line.includes(marker),"Missing dashboard startup output");
    line=line.slice(line.indexOf(marker)+marker.length);
    const base=JSON.parse(line.split("\n")[0]).url+"/ui/api/";
    const login=await fetch(base+"unlock",{method:"POST",headers:{"content-type":"application/json"},
      body:JSON.stringify({passphrase:env.AGENTIO_PASSPHRASE})});
    assert(login.ok,await login.text());
    const cookie=login.headers.get("set-cookie")!.split(";")[0];
    return await check(base,cookie);
  }finally{
    child.kill();
    await child.exited;
  }
}
