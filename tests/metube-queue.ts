import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";
import {withDashboard} from "./tests/with-dashboard.ts";

assert(existsSync("/.dockerenv"));
const clip=Buffer.from(process.env.MEDIA_CLIP!,"base64");
assert(clip.length>100);
const clients=[["bun","../src/index.ts"],["./target/release/agentio"]];
const source="http://media-source:8801/queued.mp4";
const home=mkdtempSync("/tmp/metube-queue-");

// Let yt-dlp inspect the headers, then hold the body until both CLI
// processes have printed progress. No fixed sleeps or public media hosts.
let gate=Promise.withResolvers<void>();
const server=Bun.serve({hostname:"0.0.0.0",port:8801,idleTimeout:45,fetch(req){
  if(!["/queued.mp4","/cancel.mp4"].includes(new URL(req.url).pathname))return new Response(null,{status:404});
  const ready=gate.promise;
  const body=new ReadableStream({
    async start(controller){
      controller.enqueue(clip.subarray(0,32));
      await ready;
      if(controller.desiredSize!==null){
        controller.enqueue(clip.subarray(32));
        controller.close();
      }
    }
  });
  return new Response(body,{headers:{"Content-Type":"video/mp4","Content-Length":String(clip.length)}});
}});

async function exercise(daemon:string[],index:number){
  const root=home+"/hub"+index;
  const env={...process.env,HOME:home,AGENTIO_HOME:root,AGENTIO_TOKEN:"",
    AGENTIO_PASSPHRASE:"temporary queue fixture",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
  function local(...args:string[]){
    const child=Bun.spawnSync([...daemon,...args],{env,stdin:"ignore",timeout:12000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  local("vault","init","--no-migrate");
  local("metube","profile","add","--url","http://media-server:8081","--username","","--profile","local");
  return withDashboard(daemon,async base=>{
    const grant=(name:string,...flags:string[])=>local("key","create",name,"--url",new URL(base).origin,
      "--profiles","metube/local","--requests-per-minute","unlimited",...flags);
    const writer=grant("writer"),reader=grant("reader","--read-only");
    const remote=home+"/remote"+index;
    async function run(client:string[],token:string,args:string[],progress?:(err:string)=>void,failure?:string){
      const child=Bun.spawn([...client,"metube",...args,"--profile","local","--json"],{
        env:{...env,AGENTIO_TOKEN:token,AGENTIO_HOME:remote,AGENTIO_PASSPHRASE:""},
        stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:25000});
      const stdout=new Response(child.stdout).text();
      let err="";
      for await(const part of child.stderr){
        err+=Buffer.from(part).toString();
        progress?.(err);
      }
      const out=await stdout;
      assert(!(out+err).includes(token));
      const code=await child.exited;
      if(failure){
        assert(code!==null&&code!==0);
        assert((out+err).includes(failure),out+err);
        // Progress samples before a cancellation depend on the poll instant.
        return {value:out,err:err.replace(/^cancel: .*\n/gm,"")};
      }
      assert.equal(code,0,JSON.stringify({args,out,err}));
      return {value:JSON.parse(out),err};
    }
    const [producer,consumer]=[clients[index],clients[1-index]];
    const {value:[job]}=await run(producer,writer,["get",source,"--no-wait"]);
    assert.equal(job.state,"queued");
    assert(!existsSync(home+"/Downloads"));
    const lists=await Promise.all(clients.map(c=>run(c,reader,["list","--queue"])));
    assert.deepEqual(lists[0],lists[1]);
    assert.equal(lists[0].value[0].key,job.key);
    const seen=new Set<number>();
    const reports=await Promise.all(clients.map((client,i)=>run(client,reader,
      ["status",i===0?job.id:job.key,"--follow"],err=>{
        if(!err.includes("queued: "))return;
        seen.add(i);
        if(seen.size===clients.length)gate.resolve();
      })));
    assert.equal(seen.size,2);
    assert.deepEqual(reports[0].value,reports[1].value);
    assert.equal(reports[0].value.state,"finished");
    for(const report of reports)assert.match(report.err,/queued: finished\n$/);
    for(const [client,token,flags] of [[producer,reader,["--keep"]],[consumer,writer,[]]] as const){
      const {value:[saved]}=await run(client,token,["fetch",job.key,...flags]);
      assert.deepEqual(readFileSync(saved.path),clip);
    }
    assert.deepEqual((await run(consumer,reader,["list"])).value,[]);
    // Cancel a second transfer while both read-only clients are watching.
    gate=Promise.withResolvers<void>();
    const {value:[pending]}=await run(consumer,writer,["get",source.replace("queued","cancel"),"--no-wait"]);
    assert.equal(pending.state,"queued");
    await run(producer,reader,["delete",pending.id],undefined,"PERMISSION_DENIED");
    const watching=clients.map(()=>Promise.withResolvers<void>());
    const watchers=clients.map((client,i)=>run(client,reader,["status",pending.id,"--follow"],err=>{
      if(err.includes("cancel: "))watching[i].resolve();
    },"NOT_FOUND"));
    const cancel=async()=>{
      await Promise.all(watching.map(w=>w.promise));
      const {value:[deleted]}=await run(producer,writer,["delete",pending.key]);
      assert.equal(deleted.key,pending.key);
    };
    const [[left,right]]=await Promise.all([Promise.all(watchers),cancel()]);
    assert.deepEqual(left,right);
    assert((left.value+left.err).includes("is no longer on the server"));
    assert.deepEqual((await run(consumer,reader,["list"])).value,[]);
    gate.resolve();
    assert(!existsSync(remote+"/vault.path"));
    rmSync(home+"/Downloads",{recursive:true});
    return reports[0].value;
  },env);
}
try{
  const expected=await exercise(clients[0],0);
  gate=Promise.withResolvers<void>();
  assert.deepEqual(await exercise(clients[1],1),expected);
  console.log("Both clients followed active MeTube downloads through both hubs, fetched identical files and observed cancellation");
}finally{
  gate.resolve();
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
