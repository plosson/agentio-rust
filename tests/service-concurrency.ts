import assert from "node:assert/strict";
import {existsSync,mkdtempSync,mkdirSync,writeFileSync,rmSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/service-lock-");
const plugins=home+"/plugins";
mkdirSync(plugins);
let pause="",started=false,rotations=0,writes=0;
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=new URL(req.url).pathname;
  const {id,method}=path==="/mcp"?await req.json():{id:0,method:path};
  if(method==="/rotate")rotations++;
  if(method==="/write")writes++;
  if(method===pause){
    started=true;
    for(let i=0;i<600&&pause;i++)await Bun.sleep(25);
    if(pause)return new Response("timed out",{status:500});
  }
  const reply=(result:unknown)=>Response.json({jsonrpc:"2.0",id,result});
  if(method==="server/discover")return reply({serverInfo:{title:"Local"},supportedVersions:["2026-07-28"]});
  if(method==="tools/list")return reply({tools:[{name:"echo",inputSchema:{type:"object"},annotations:{readOnlyHint:true}}]});
  if(method==="tools/call")return reply({content:[{type:"text",text:"finished"}]});
  return new Response("ok");
}});
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PLUGIN_PATHS:plugins,
  AGENTIO_PASSPHRASE:"temporary CLI refresh fixture",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",FIXTURE:server.url.origin};
writeFileSync(plugins+"/rotate.ts",`
export default {
  apiVersion:1,id:"rotate",displayName:"Rotation",description:"Offline refresh fixture",
  profile:{
    async setup(){return {credentials:{state:"old",secret:"synthetic"}}},
    async validate({credentials:c}){return {valid:true,info:c.state}},
    async reauthenticate(){return {state:"new-login",secret:"synthetic"}},
    refresh:{
      secretFields:["secret"],applies:()=>true,isStale:c=>c.state==="old",
      async run(c){
        const res=await fetch(process.env.FIXTURE+"/rotate");
        if(!res.ok)throw Error("failed exchange");
        return {...c,state:"fresh"};
      }
    }
  },
  commands:[
    {path:"show",description:"Inspect",examples:["agentio rotate show"],async run(_,ctx){return ctx.credentials.state}},
    {path:"modify",description:"Modify",examples:["agentio rotate modify"],access:"write",async run(){await fetch(process.env.FIXTURE+"/write");return "done"}}
  ]
};
`);
async function run(args:string[],timeout=12000){
  const child=Bun.spawn(["./target/release/agentio",...args],{env,timeout,stdin:"ignore",stdout:"pipe",stderr:"pipe"});
  const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  return {status,out:out.trim(),err};
}
async function ok(args:string[],timeout?:number){
  const r=await run(args,timeout);
  assert.equal(r.status,0,args.join(" ")+" "+JSON.stringify(r));
  return r.out;
}
async function held(stage:string,args:string[],task:()=>Promise<void>){
  pause=stage;started=false;
  const pending=run(args,22000);
  try{
    for(let i=0;i<300&&!started;i++)await Bun.sleep(25);
    if(!started)throw Error(stage+" did not start "+JSON.stringify(await pending));
    await task();
  }finally{pause=""}
  return await pending;
}
const add=["rotate","profile","add","--profile","one"];
const writeOther=async()=>{await ok(["secrets","set","DEMO","changed"],4000)};
try{
  await ok(["vault","init","--no-migrate"]);
  await ok(["secrets","profile","add","--profile","other"]);
  await ok(add);
  let second:ReturnType<typeof run>;
  const first=await held("/rotate",["rotate","show"],async()=>{
    second=run(["rotate","show"]);
    await Bun.sleep(400);
    await writeOther();
    assert.equal(rotations,1);
  });
  assert.equal(first.status,0,first.err);
  assert.equal(first.out,"fresh");
  assert.equal((await second!).out,"fresh");
  assert.equal(rotations,1);
  assert.equal(await ok(["secrets","get","DEMO"]),"changed");
  await ok(add);
  const replaced=await held("/rotate",["rotate","show"],async()=>{
    await ok(["profile","reauth","rotate","one","--no-browser"],4000);
  });
  assert.notEqual(replaced.status,0);
  assert.match(replaced.err,/Profile changed during refresh/);
  assert.equal(await ok(["rotate","show"]),"new-login");
  await ok(add);
  const denied=await held("/rotate",["rotate","modify"],async()=>{
    await ok(["rotate","profile","update","--profile","one","--read-only"],4000);
  });
  assert.match(denied.err,/read-only/);
  assert.equal(writes,0);
  console.log("CLI refresh serialized same-profile callers and respected concurrent sign-in and read-only changes");
  await ok(add);
  const daemon=Bun.spawn(["./target/release/agentio","daemon","start","--json","--host","127.0.0.1","--port","0"],{
    env:{...env,AGENTIO_KEEPALIVE_HOURS:"0"},stdout:"pipe",stderr:"inherit",timeout:60000
  });
  try {
    const {url}=JSON.parse(new TextDecoder().decode((await daemon.stdout.getReader().read()).value));
    const key=await ok(["key","create","fixture","--url",url,"--all"]);
    const viaHub=()=>fetch(url+"/v1/profiles/rotate/one/credentials",{
      method:"POST",headers:{authorization:"Bearer "+key},signal:AbortSignal.timeout(15000)
    });
    async function checkHub(pending:Promise<Response>){
      const response=await pending;
      const body=await response.json();
      assert.equal(response.status,200,JSON.stringify(body));
      assert.equal(body.credentials.state,"fresh");
    }
    let before=rotations;
    let remote:Promise<Response>;
    const owner=await held("/rotate",["rotate","show"],async()=>{
      remote=viaHub();
      await Bun.sleep(400);
      assert.equal((await fetch(url+"/health",{signal:AbortSignal.timeout(2000)})).status,200);
      await writeOther();
      assert.equal(rotations,before+1);
    });
    assert.equal(owner.out,"fresh",owner.err);
    await checkHub(remote!);
    assert.equal(rotations,before+1);
    await ok(add);
    before=rotations;
    pause="/rotate";started=false;
    remote=viaHub();
    for(let i=0;i<300&&!started;i++)await Bun.sleep(25);
    assert(started);
    const follower=run(["rotate","show"]);
    await Bun.sleep(400);
    await writeOther();
    assert.equal(rotations,before+1);
    pause="";
    await checkHub(remote);
    assert.equal((await follower).out,"fresh");
    assert.equal(rotations,before+1);
    console.log("CLI and daemon shared one exchange in either order while health checks and unrelated writes continued");
  }finally{pause="";daemon.kill();await daemon.exited}
  for(const [stage,args] of [
    ["server/discover",["mcp","add","sample",server.url.origin+"/mcp","--profile","demo"]],
    ["tools/list",["sample","refresh"]],
    ["tools/call",["sample","echo"]]
  ] as const){
    const r=await held(stage,[...args],writeOther);
    assert.equal(r.status,0,JSON.stringify(r));
    if(stage==="tools/call")assert.equal(r.out,"finished");
  }
  const signIn=await held("server/discover",["sample","profile","add","--profile","demo"],async()=>{
    await ok(["sample","profile","remove","--profile","demo"],4000);
  });
  assert.notEqual(signIn.status,0);
  assert.match(signIn.err,/Profile changed during sign-in/);
  await ok(["sample","profile","add","--profile","demo"]);
  const removed=await held("tools/list",["sample","refresh"],async()=>{
    await ok(["sample","profile","remove","--profile","demo"],4000);
  });
  assert.notEqual(removed.status,0);
  assert.match(removed.err,/Profile changed during refresh/);
  console.log("MCP discovery, catalog refresh and tool execution released the writer lock and guarded concurrent deletion");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
