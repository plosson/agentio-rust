import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync,writeFileSync} from "node:fs";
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
 const path=new URL(req.url).pathname;
 assert(["/p/"+token,"/legacy/"+token].includes(path));
 const page=JSON.parse(raw);
 events.push({method:req.method,page,relay:path.startsWith("/legacy/")});
 const status=mode;
 if(status===201)return new Response('{"id":"test","view_url":"local","latency":1e400}',{status});
 if(status===413)return new Response('{"error":{"message":"refused '+token+'","limit":1e400}}',{status});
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
  async function api(path:string,method="GET",body?:unknown,headers:Record<string,string>={}){
    const res=await fetch(url+"/ui/api/"+path,{method,headers:{cookie,...headers,"content-type":"application/json"},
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
  // A proxied dashboard must bind passkeys and send restart links to
  // the same public host that the installation guide advertises.
  mode=200;
  for(const host of ["Hub.Example.TEST:8443","vault_box.example.test","vault.example.test.","[::1]:8080","127.0.0.1:8080"]){
    const headers={host,"x-forwarded-proto":"https"};
    const options=await api("passkeys/unlock/options","POST",{},headers);
    if(options.status===200)options.body={rpId:options.body.rpId};
    results.push(options);
    const saved=await api("passkeys/notify","PUT",{profile:"phone"},headers);
    results.push(saved);
    if(saved.status===204){
      assert.equal((await test()).status,204);
      report.pages.push(events.pop());
    }
  }
  // A pre-existing restart target can point at a relay. Compare both
  // providers via the same passkey store format and authenticated API.
  const path=home+"/passkeys.json",saved=await Bun.file(path).json();
  const notify={profile:"phone",url:pager.url.origin+"/legacy/"+token,hubUrl:"https://hub.example.test"};
  writeFileSync(path,JSON.stringify({...saved,notify}));
  for(mode of [200,201,413]){
    const response=await test();
    assert.equal(response.status,mode<400?204:400);
    results.push(response);
    const relay=events.pop();
    assert.equal(relay.relay,true);
    assert.equal(relay.page.url,notify.hubUrl+"/ui");
    report.pages.push(relay);
  }
  mode=200;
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
    const batch=Array.from({length:16},test);
    try{
      for(let i=0;i<100&&waiting.length<16;i++)await Bun.sleep(20);
      assert.equal(waiting.length,16);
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
