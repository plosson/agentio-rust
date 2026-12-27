import {holdFile,holdWriter} from "./hold-writer";
import {strict as assert} from "node:assert";
import {existsSync,readFileSync,writeFileSync,mkdtempSync,statSync,rmSync,mkdirSync} from "node:fs";
import {createConnection} from "node:net";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {createInterface} from "node:readline";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/daemon-cli-");
const config=home+"/config",record=config+"/daemon.json",phrase="synthetic daemon passphrase";
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const env={...process.env,HOME:home,AGENTIO_HOME:config,NODE_ENV:"test",AGENTIO_DAEMON_HOST:"",
  AGENTIO_DAEMON_PORT:"",AGENTIO_PASSPHRASE:"",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_KEEPALIVE_HOURS:"0"};
const pidLine=/agentio-daemon starting \(PID \d+\)/g;
let checks=0;
function cli(cmd:string[],args:string[],extra:Record<string,string>={}){
  const child=Bun.spawnSync([...cmd,...args],{env:{...env,...extra},stdin:"ignore",timeout:8000});
  assert(child.exitCode!==null);
  const out=child.stdout.toString().replace(pidLine,"PID"),err=child.stderr.toString().replace(pidLine,"PID");
  assert(!out.includes(phrase)&&!err.includes(phrase));
  return {status:child.exitCode,out,err};
}
function compare(args:string[],extra:Record<string,string>={}){
  const expected=cli(reference,["daemon",...args],extra),actual=cli(rust,["daemon",...args],extra);
  assert.deepEqual(actual,expected);
  checks++;
}
for(const args of [["status"],["status","--json"],["start","--port","0"],["start","--port","-1","--json"]]) compare(args);
assert.equal(cli(rust,["vault","init","--no-migrate"],{AGENTIO_PASSPHRASE:phrase}).status,0);
for(const value of ["65536","-1","abc","80.5","1e3","0x50","","123456","000000","+4","  -2  ","\ufeffbad\ufeff","\u0085bad\u0085"]){
  compare(["start","--port",value,"--json"],{AGENTIO_PASSPHRASE:"wrong"});
}
compare(["start","--host","  "]);
compare(["start","--host","\ufeff "],{AGENTIO_PASSPHRASE:"wrong"});
compare(["start","--json"],{AGENTIO_DAEMON_PORT:"http"});
compare(["start","--json"],{AGENTIO_DAEMON_HOST:"   "});
compare(["start","--json","--port","0"],{AGENTIO_PASSPHRASE:"wrong"});
// A supervisor can cancel a restart during vault unlock. The current
// daemon must remain discoverable, and no new URL should be announced.
async function interruptStartup(cmd:string[],signal:"SIGTERM"|"SIGINT",password:string){
  const original=JSON.stringify({pid:process.pid,url:"http://127.0.0.1:1",token:"previous-owner"});
  writeFileSync(record,original,{mode:0o600});
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],
    {env:{...env,AGENTIO_PASSPHRASE:password}});
  const timer=setTimeout(()=>child.kill("SIGKILL"),6000);
  const exit=once(child,"close");
  let err="",out="",sent=false;
  child.stdout!.on("data",chunk=>out+=chunk);
  child.stderr!.on("data",chunk=>{
    err+=chunk;
    if(!sent && err.includes("daemon starting")){
      sent=true;
      setTimeout(()=>child.kill(signal),8);
    }
  });
  try{
    assert.equal((await exit)[0],0,err);
    assert(sent);
    assert.deepEqual(out.trim().split("\n").map(line=>JSON.parse(line)),[{v:1,event:"stopped"}]);
    assert.equal(readFileSync(record,"utf8"),original);
    assert(!err.includes("previous-owner")&&!err.includes(phrase));
    assert(err.includes("Received "+signal)&&err.includes("Daemon stopped"));
    return err.replace(pidLine,"PID");
  }finally{clearTimeout(timer);rmSync(record,{force:true})}
}
for(const [signal,password] of [["SIGINT",phrase],["SIGTERM","wrong"]] as const){
  const expected=await interruptStartup(reference,signal,password);
  assert.equal(await interruptStartup(rust,signal,password),expected);
  checks++;
}
// Starting an unlocked daemon only reads the atomically replaced vault.
for(const cmd of [reference,rust])await holdWriter(config,async()=>{
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],
    {env:{...env,AGENTIO_PASSPHRASE:phrase}});
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  const timer=setTimeout(()=>child.kill("SIGKILL"),5000);
  try{
    const [line]=await Promise.race([once(lines,"line"),exit.then(()=>{throw Error("Startup blocked or exited")})]);
    const listening=JSON.parse(line);
    assert.equal(listening.locked,false);
    const res=await fetch(listening.url+"/health",{signal:AbortSignal.timeout(1500)});
    assert.equal((await res.json()).locked,false);
  }finally{
    child.kill();await exit;clearTimeout(timer);lines.close();
  }
});
const url="http://127.0.0.1:1";
for(const rec of ["garbled",{}, {pid:process.pid},{pid:process.pid,url},{pid:2147483647,url},{pid:"abc",url}]){
  writeFileSync(record,typeof rec==="string"?rec:JSON.stringify(rec),{mode:0o600});
  compare(["status","--json"]);
}
rmSync(record);
// A conflict on the first address of localhost must not select another
// address and replace discovery for the still-running owner.
function bindFailure(host:string,port:number){
  const original=JSON.stringify({pid:process.pid,url:"http://127.0.0.1:1",token:"previous-owner"});
  writeFileSync(record,original,{mode:0o600});
  try{
    for(const flags of [[],["--json"]]){
      const args=["daemon","start","--host",host,"--port",String(port),...flags];
      const expected=cli(reference,args);
      assert.equal(expected.status,3,host);
      const actual=cli(rust,args);
      assert.deepEqual(actual,expected);
      assert.equal(readFileSync(record,"utf8"),original);
      assert(!actual.out.includes("previous-owner")&&!actual.err.includes("previous-owner"));
      checks++;
    }
  }finally{rmSync(record,{force:true})}
}
for(const host of ["127.0.0.1","localhost","::1"]){
  const busy=Bun.serve({hostname:host,port:0,fetch:()=>new Response("reserved")});
  try{bindFailure(host,busy.port!)}finally{busy.stop(true)}
}
for(const host of ["bad host","127.0.0.1:8000","192.0.2.1"])bindFailure(host,0);
// A known oversized MCP body is rejected before upload. This also covers
// clients that wait for an HTTP response before transmitting the payload.
async function oversized(base:string){
  const {hostname,host,port}=new URL(base);
  const socket=createConnection({host:hostname,port:Number(port)});
  socket.setTimeout(4000,()=>socket.destroy(new Error("no response to oversized request headers")));
  try{
    await once(socket,"connect");
    let response="";
    socket.on("data",chunk=>response+=chunk);
    const done=once(socket,"end");
    socket.write(["POST /mcp HTTP/1.1","Host: "+host,"Content-Type: application/json",
      "Connection: close","Content-Length: 65537","",""].join("\r\n"));
    await done;
    assert.match(response,/^HTTP\/1\.1 413 /);
    assert.match(response,/"message":"Request too large"/);
  }finally{socket.destroy()}
}
function headers(r:Response){
  return Object.fromEntries(["content-type","cache-control","location","allow","x-content-type-options"].map(k=>[k,r.headers.get(k)]));
}
async function publicRoutes(base:string){
  const events=[];
  for(const [path,method,body] of [
    ["/","GET"],["/ui","GET"],["/ui/icon.png","GET"],["/ui/icon.svg","GET"],["/install.md","GET"],
    ["/health","GET"],["/ui/api/session","GET"],["/mcp","GET"],
    ["/mcp","POST","{"],["/mcp","POST",'{"jsonrpc":"2.0","method":"notifications/initialized"}'],
    ["/mcp","POST",'{"jsonrpc":"2.0","id":4,"method":"ping"}']
  ]){
    const res=await fetch(base+path,{method,body,redirect:"manual",signal:AbortSignal.timeout(6000)});
    const bytes=await res.arrayBuffer();
    events.push({path,method,status:res.status,headers:headers(res),empty:!bytes.byteLength});
  }
  // Origin and method checks take precedence over the public MCP size limit.
  for(const [method,origin] of [["POST","https://other.invalid"],["PUT",base]]){
    const res=await fetch(base+"/mcp",{method,headers:{origin},body:" ".repeat(65537),signal:AbortSignal.timeout(6000)});
    assert.equal(res.status,method==="PUT"?405:403);
    events.push({method,status:res.status,headers:headers(res),body:await res.text()});
  }
  for(const path of ["/install.md","/mcp"]){
    const res=await fetch(base+path,{headers:{Host:"bad_host.invalid"},signal:AbortSignal.timeout(6000)});
    assert.equal(res.status,400);
    events.push({path,status:res.status,headers:headers(res),body:await res.text()});
  }
  return events;
}
// Keep a chunked body incomplete while other clients contact the daemon.
async function slowUpload(base:string,size:number){
  const {hostname,host,port}=new URL(base);
  const socket=createConnection({host:hostname,port:Number(port)});
  socket.setTimeout(4000,()=>socket.destroy(new Error("upload timed out")));
  try{
    await once(socket,"connect");
    const headers=["POST /mcp HTTP/1.1","Host: "+host,"Content-Type: application/json",
      "Connection: close","Transfer-Encoding: chunked"];
    const data=JSON.stringify({jsonrpc:"2.0",id:9,method:"tools/list"}).padEnd(size);
    let response="";
    socket.on("data",chunk=>response+=chunk);
    const done=once(socket,"end");
    socket.write([...headers,"","1","{",""].join("\r\n"));
    await Bun.sleep(100);
    const responses=await Promise.all(Array.from({length:24},async()=>{
      const res=await fetch(base+"/health",{signal:AbortSignal.timeout(2000)});
      return (await res.json()).status;
    }));
    assert(responses.every(s=>s==="ok"));
    socket.write([(data.length-1).toString(16),data.slice(1),"0","",""].join("\r\n"));
    await done;
    if(size>65536){
      assert.match(response,/^HTTP\/1\.1 413 /);
      assert.match(response,/"message":"Request too large"/);
    }else{
      assert.match(response,/^HTTP\/1\.1 200 /);
      assert.match(response,/"name":"install_agentio"/);
    }
  }finally{socket.destroy()}
}
async function exercise(cmd:string[],mode:string){
  const unlocked=mode==="env";
  const extra=unlocked?{AGENTIO_PASSPHRASE:phrase,AGENTIO_DAEMON_HOST:"\ufeff 127.0.0.1 ",AGENTIO_DAEMON_PORT:" 0 \ufeff"}:{};
  const host=mode==="ipv6"?"::1":mode==="bracketed"?"[::1]":"127.0.0.1";
  const args=unlocked?[]:mode==="default"?["--port","0"]:["--host",host,"--port","0"];
  if(mode==="override")Object.assign(extra,{AGENTIO_DAEMON_HOST:"bad host",AGENTIO_DAEMON_PORT:"invalid"});
  if(mode==="unrecorded")mkdirSync(record);
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start",...args,"--json"],{env:{...env,...extra}});
  const timer=setTimeout(()=>child.kill("SIGKILL"),18000);
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  let log="",stdout="";
  child.stderr!.on("data",chunk=>log+=chunk);
  child.stdout!.on("data",chunk=>stdout+=chunk);
  const events:any[]=[];
  try {
    const [line]=await Promise.race([once(lines,"line"),exit.then(()=>{throw Error("unexpected exit "+log)})]);
    const listening=JSON.parse(line);
    assert.equal(listening.event,"listening");
    assert.equal(listening.locked,!unlocked);
    const base=listening.url;
    if(host.includes(":"))assert.equal(base,"http://[::1]:"+new URL(base).port);
    else assert.match(base,/^http:\/\/127\.0\.0\.1:\d+$/);
    if(unlocked){
      for(const size of [65536,65537])await slowUpload(base,size);
      await oversized(base);
      events.push(...await publicRoutes(base));
    }
    const health=await (await fetch(base+"/health")).json();
    assert.equal(health.status,"ok");
    assert.equal(health.locked,!unlocked);
    assert(Number.isInteger(health.uptime)&&health.uptime>=0);
    if(mode!=="unrecorded"){
      assert.equal(statSync(record).mode&0o777,0o600);
      const {url,token,pid}=JSON.parse(readFileSync(record,"utf8"));
      assert.equal(url,base);assert.equal(pid,child.pid);
      assert.match(token,/^[a-zA-Z0-9_-]{43}$/);
      const state=JSON.parse(cli(cmd,["daemon","status","--json"]).out);
      assert.equal(state.running,true);assert.equal(state.url,base);assert.equal(state.locked,!unlocked);
      compare(["status"]);
      async function call(path:string,method="GET",body?:unknown,auth=token){
        const r=await fetch(url+"/v1/"+path,{method,headers:{authorization:"Bearer "+auth,"content-type":"application/json"},
          body:body?JSON.stringify(body):undefined,signal:AbortSignal.timeout(5000)});
        const result=r.status===204?null:await r.json();
        events.push([r.status,result,headers(r)]);
        return r.status;
      }
      assert.equal(await call("profiles"),unlocked?200:503);
      if(unlocked){
        assert.equal(await call("profiles/secrets/demo","DELETE"),404);
        assert.equal(await call("profiles/whatsapp/demo","PUT",{}),400);
        const path="profiles/secrets/example";
        assert.equal(await call(path,"PUT",{credentials:{values:{A:"test-value"}},readOnly:true}),201);
        assert.equal(await call(path),200);
        assert.equal(await call(path+"/credentials","POST"),200);
        assert.equal(await call(path+"/credentials","POST",undefined,"invalid-owner"),401);
        assert.equal(await call(path,"PATCH",{name:"renamed"}),200);
        assert.equal(await call("profiles/secrets/renamed","DELETE"),204);
      }
      assert(!log.includes(token)&&!log.includes("test-value"));
      if(mode==="override")writeFileSync(record,JSON.stringify({pid:process.pid,url}));
      if(mode==="malformed")writeFileSync(record,JSON.stringify({pid,url:null}));
      if(mode==="decimal")writeFileSync(record,JSON.stringify({pid,url}).replace('"pid":'+pid,'"pid":'+pid+'.0'));
    }
    const signal=mode==="override"?"SIGINT":"SIGTERM";
    child.kill(signal);
    assert.equal((await exit)[0],0);
    await Bun.sleep(30);
    assert.deepEqual(stdout.trim().split("\n").map(line=>JSON.parse(line)),[listening,{v:1,event:"stopped"}]);
    assert(log.includes("Daemon ready")&&log.includes("Daemon stopped")&&log.includes("Received "+signal),log);
    assert(!log.includes(phrase));
    assert(log.includes("Daemon API listening on "+(mode==="default"?"0.0.0.0":mode==="bracketed"?"::1":host)+":"+new URL(base).port));
    if(mode==="unrecorded")assert(log.includes("Could not record the daemon address"));
    if(mode==="override"||mode==="malformed"||mode==="unrecorded"){
      assert(existsSync(record));rmSync(record,{recursive:true});
    } else assert(!existsSync(record));
    return events;
  } finally {clearTimeout(timer);if(child.exitCode===null)child.kill("SIGKILL");}
}
for(const mode of ["default","env","override","unrecorded","malformed","decimal","ipv6","bracketed"]){
  // Bun double-brackets an already bracketed host in its discovery URL.
  const expected=await exercise(reference,mode==="bracketed"?"ipv6":mode);
  const actual=await exercise(rust,mode);
  assert.deepEqual(actual,expected);
}
// A rolling restart can overlap the old daemon. A crash can also
// leave an otherwise well-formed record pointing to a dead process.
async function restart(cmd:string[]){
  const children=new Set<ReturnType<typeof spawn>>();
  async function start(){
    const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
    children.add(child);
    const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
    const timer=setTimeout(()=>child.kill("SIGKILL"),12000);
    exit.then(()=>{children.delete(child);clearTimeout(timer);lines.close()});
    const [line]=await Promise.race([once(lines,"line"),exit.then(()=>{throw Error("unexpected exit")})]);
    const info=JSON.parse(readFileSync(record,"utf8"));
    assert.equal(info.pid,child.pid);
    assert.equal(info.url,JSON.parse(line).url);
    return {child,exit,info};
  }
  const status=()=>JSON.parse(cli(cmd,["daemon","status","--json"]).out);
  try{
    const old=await start(),next=await start();
    assert(old.info.token!==next.info.token);
    old.child.kill("SIGTERM");
    assert.equal((await old.exit)[0],0);
    assert.equal(status().url,next.info.url);
    assert(JSON.parse(readFileSync(record,"utf8")).token===next.info.token);
    next.child.kill("SIGKILL");
    await next.exit;
    assert(existsSync(record));
    assert.equal(status().running,false);
    const recovered=await start();
    assert(recovered.info.token!==next.info.token);
    const health=status();
    assert.equal(health.url,recovered.info.url);
    assert(health.running);
    recovered.child.kill("SIGTERM");
    assert.equal((await recovered.exit)[0],0);
    assert(!existsSync(record));
  }finally{for(const child of children)child.kill("SIGKILL")}
}
for(const cmd of [reference,rust])await restart(cmd);
// Supervisors can keep the config directory locked for the whole run.
// Publication and cleanup must still work during a rolling restart.
for(const cmd of [reference,rust])await holdFile(config,()=>restart(cmd));
const lock=config+"/rust-daemon.lock";
assert.equal(statSync(lock).mode&0o777,0o600);
// A stalled discovery writer must not keep the server from listening,
// block a shutdown, or let a cancelled start replace the previous record.
async function busyDiscovery(when:"start"|"stop"|"cancel"){
  const previous=JSON.stringify({pid:process.pid,url,token:"previous-owner"});
  writeFileSync(record,previous,{mode:0o600});
  const child=spawn(rust[0],["daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
  const closed=once(child,"close");
  const timer=setTimeout(()=>child.kill("SIGKILL"),4000);
  let log="",out="",sent=false;
  child.stderr!.on("data",chunk=>{
    log+=chunk;
    if(when==="cancel"&&!sent&&log.includes("Admin UI at")){
      sent=true;
      child.kill("SIGINT");
    }
  });
  child.stdout!.on("data",chunk=>out+=chunk);
  const stop=async()=>{
    child.kill("SIGTERM");
    assert.equal((await closed)[0],0,log);
  };
  try{
    if(when==="cancel"){
      assert.equal((await closed)[0],0,log);
      assert(sent);
      assert.deepEqual(JSON.parse(out),{v:1,event:"stopped"});
    }else{
      const lines=createInterface({input:child.stdout!});
      const [line]=await Promise.race([once(lines,"line"),closed.then(()=>{throw Error("No listening event")})]);
      const ready=JSON.parse(line);
      assert.equal(ready.event,"listening");
      assert((await fetch(ready.url+"/health",{signal:AbortSignal.timeout(1500)})).ok);
      if(when==="stop"){
        assert.equal(JSON.parse(readFileSync(record,"utf8")).pid,child.pid);
        await holdFile(lock,stop);
        // A dead process' record can safely be reclaimed on the next start.
        assert.equal(JSON.parse(cli(rust,["daemon","status","--json"]).out).running,false);
      }else{
        assert(log.includes("Could not record the daemon address: Daemon record is busy"),log);
        await stop();
      }
      assert.equal(JSON.parse(out.trim().split("\n").at(-1)!).event,"stopped");
    }
    if(when!=="stop")assert.equal(readFileSync(record,"utf8"),previous);
    assert(!log.includes("previous-owner")&&!out.includes("previous-owner"));
  }finally{
    clearTimeout(timer);
    if(child.exitCode===null)child.kill("SIGKILL");
    rmSync(record,{force:true});
  }
}
await holdFile(lock,()=>busyDiscovery("start"));
await holdFile(lock,()=>busyDiscovery("cancel"));
await busyDiscovery("stop");
rmSync(home,{recursive:true,force:true});
console.log("Matched "+checks+" daemon CLI cases and 8 lifecycle scenarios, overlapping starts, crash recovery and discovery lock contention");
