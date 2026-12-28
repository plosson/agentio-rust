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

// Wait for one background refresh pass before inspecting the saved vault.
export async function keepalivePass(cmd:string[],env:NodeJS.ProcessEnv,locked:boolean,beforeUnlock:()=>void){
  assert(existsSync("/.dockerenv")&&env.AGENTIO_HOME?.startsWith("/tmp/"));
  const phrase=env.AGENTIO_PASSPHRASE!;
  const args=["daemon","start","--json","--host","127.0.0.1","--port","0"];
  const harness=cmd[0]===process.env.RUST_TEST_BIN;
  const child=Bun.spawn(harness?cmd:[...cmd,...args],{
    env:{...env,AGENTIO_KEEPALIVE_HOURS:"1",AGENTIO_PASSPHRASE:locked||harness?"":phrase,
      ...(harness?{STATUS_DAEMON_PASSWORD:locked?"":phrase,STATUS_ARGS:JSON.stringify(args)}:{})},
    stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:30000});
  let logs="";
  const drain=(async()=>{for await(const chunk of child.stderr)logs+=Buffer.from(chunk).toString()})();
  try{
    const reader=child.stdout.getReader();
    let output="";
    const marker=harness?"BEGIN OUTPUT\n":"";
    while(!output.includes(marker)||!output.slice(output.indexOf(marker)+marker.length).includes("\n")){
      const {value,done}=await reader.read();
      assert(!done,logs);
      output+=Buffer.from(value).toString();
    }
    const ready=JSON.parse(output.slice(output.indexOf(marker)+marker.length).split("\n")[0]);
    assert.equal(ready.locked,locked,JSON.stringify({harness,locked,logs}));
    if(locked){
      beforeUnlock();
      const res=await fetch(ready.url+"/ui/api/unlock",{method:"POST",headers:{"content-type":"application/json"},
        body:JSON.stringify({passphrase:phrase}),signal:AbortSignal.timeout(6000)});
      assert.equal(res.status,200);
    }
    for(let n=0;n<400&&!logs.includes("keepalive outcome=pass");n++)await Bun.sleep(50);
    assert.match(logs,/keepalive outcome=pass/);
  }finally{
    child.kill();
    await child.exited;
    await drain;
  }
  return logs;
}
