import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {createInterface} from "node:readline";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const token="FixturePhone0001",passphrase="temporary notification test";
let release:(()=>void)|undefined;
let mode=200;
const waiting:Array<()=>void>=[];
const events:any[]=[];
const pager=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const raw=await req.text();
 if(raw==="{")return Response.json({},{status:400});
 assert.equal(new URL(req.url).pathname,"/p/"+token);
 const page=JSON.parse(raw);
 events.push({method:req.method,page});
 const status=mode;
 if(status===-1)await new Promise<void>(resolve=>waiting.push(resolve));
 if(status===0)await new Promise<void>(resolve=>{release=resolve});
 if(status>=400)return Response.json({error:{message:"refused "+token}},{status});
 return Response.json({id:"test",view_url:"https://example.test/one"});
}});
async function exercise(cmd:string[]){
 const home=mkdtempSync("/tmp/notify-");
 const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:passphrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
 for(const args of [["vault","init","--no-migrate"],["pagerio","profile","add","--profile","phone","--url",pager.url.origin+"/p/"+token]]){
   const cli=Bun.spawn([...rust,...args],{env,stdout:"ignore",stderr:"pipe",timeout:10000});
   assert.equal(await cli.exited,0,await new Response(cli.stderr).text());
 }
 const proc=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
 let log="";
 proc.stderr.on("data",chunk=>log+=chunk);
 const lines=createInterface({input:proc.stdout}),exit=once(proc,"exit");
 const timer=setTimeout(()=>proc.kill("SIGKILL"),60000);
 try{
  const {url}=JSON.parse((await once(lines,"line"))[0]);
  let cookie="";
  async function api(path:string,method="GET",body?:unknown){
    const res=await fetch(url+"/ui/api/"+path,{method,headers:{cookie,"content-type":"application/json"},
      body:JSON.stringify(body),signal:AbortSignal.timeout(5000)});
    if(res.headers.has("set-cookie"))cookie=res.headers.get("set-cookie")!.split(";")[0];
    const raw=await res.text();
    assert(!raw.includes(token));
    return {status:res.status,body:raw?JSON.parse(raw):null};
  }
  const test=()=>api("passkeys/notify/test","POST",{});
  const set=(profile:string|null)=>api("passkeys/notify","PUT",{profile});
  const unlock=()=>api("unlock","POST",{passphrase});
  const results=[await test(),await unlock(),await test(),await set("phone"),await api("passkeys")];
  for(mode of [200,400,404,429,500])results.push(await test());
  async function paused(){
    mode=0;
    release=undefined;
    const pending=test();
    for(let i=0;i<100&&!release;i++)await Bun.sleep(20);
    assert(release,"pager was not contacted");
    const health=await fetch(url+"/health",{signal:AbortSignal.timeout(1500)});
    assert.equal(health.status,200);
    return {pending};
  }
  const {pending}=await paused();
  results.push(await set(null),await api("passkeys"),await test());
  release!();
  results.push(await pending);
  assert.equal(events.length,6);
  for(const event of events){
    assert.equal(event.page.url,url+"/ui");
    event.page.url="HUB/ui";
  }
  const report={results,pages:events.splice(0)};
  if(cmd===rust){
    for(const action of ["logout","lock"]){
      assert.equal((await set("phone")).status,204);
      const {pending}=await paused();
      assert.equal((await api(action,"POST",{})).status,204);
      assert.equal((await pending).status,401);
      release!();
      assert.equal((await unlock()).status,200);
    }
    assert.equal(events.length,2);
    mode=-1;
    const batch:ReturnType<typeof test>[]=[];
    try{
      for(let n=1;n<=16;n++){
        batch.push(test());
        for(let i=0;i<100&&waiting.length<n;i++)await Bun.sleep(10);
        assert.equal(waiting.length,n);
      }
      const limited=await test();
      assert.equal(limited.status,429);
      assert.equal(limited.body.code,"RATE_LIMITED");
      assert.equal(events.length,18);
    }finally{
      mode=200;for(const resume of waiting)resume();
      for(const result of await Promise.all(batch))assert.equal(result.status,204);
    }
    assert.equal((await test()).status,204);
  }
  return report;
 }finally{
  release?.();proc.kill();await exit;lines.close();clearTimeout(timer);
  rmSync(home,{recursive:true,force:true});
  assert(!log.includes(token)&&!log.includes("refused "));
 }
}
try{
 const expected=await exercise(reference);
 assert.deepEqual(await exercise(rust),expected);
 console.log("Dashboard notification responses and deliveries matched Bun, including a paused pager and concurrent changes");
 console.log("Pending notification responses were cancelled on logout and vault lock, and the delivery limit recovered after completion");
}finally{pager.stop(true)}
