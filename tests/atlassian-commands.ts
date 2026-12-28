import {interruptedProvider} from "./interrupted-provider";
import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {existsSync} from "node:fs";
import {Command} from "commander";
import {logThroughStdout} from "../../src/utils/output";
assert(existsSync("/.dockerenv"));

let stdin="",readOnly=false,remote=false;
const credentials={accessToken:"fixture-bearer",cloudId:"team",siteUrl:"https://team.example.org"};
mock.module("../../src/utils/client-factory",()=>({createClientGetter:({createClient})=>async()=>({client:createClient(credentials),profile:"demo"})}));
mock.module("../../src/utils/stdin",()=>({readStdin:async()=>stdin.trim()||null}));
mock.module("../../src/utils/profile-commands",()=>({createProfileCommands:cmd=>cmd.command("profile")}));
mock.module("../../src/plugins/profile-host",()=>({addProfileWithSetup:()=>{throw Error("unexpected setup")}}));
mock.module("../../src/config/config-manager",()=>({isProfileReadOnly:async()=>readOnly}));
mock.module("../../src/auth/remote",()=>({isRemoteMode:()=>remote}));
mock.module("../../src/utils/command-tree",()=>({addExamples:cmd=>cmd,getExamples:()=>undefined}));
const errors=await import("../../src/utils/errors");
mock.module("../../src/utils/errors",()=>({...errors,handleError:e=>{throw e}}));
export function commands(service:string,register:(cmd:Command)=>void,reply:(url:URL,method:string,mode:string,index:number)=>Response){
  const calls:any[]=[];
  let mode="",count=0,failures=0;
  const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
    const u=new URL(req.url);
    const headers=["accept","authorization","content-type"].map(k=>req.headers.get(k));
    calls.push([req.method,u.pathname,Object.fromEntries(u.searchParams),headers,req.method==="GET"?null:await req.json(),u.search]);
    if(mode.startsWith("move-")){
      if(!u.pathname.startsWith("/moved/")){
        if(mode==="move-cross")return Response.redirect(foreign.url.origin+u.pathname+u.search,302);
        return new Response(null,{status:Number(mode.slice(5))||307,headers:{location:"/moved"+u.pathname+u.search}});
      }
      if(mode==="move-retry"&&calls.length===2)return new Response("wait",{status:429,headers:{"retry-after":"0"}});
      u.pathname=u.pathname.slice(6);
    }
    if(mode==="reset-content")return new Response(null,{status:205});
    if(mode==="bom-error")return new Response("\ufeffForbidden",{status:403});
    if(mode.startsWith("raw:write:")){
      if(req.method!=="GET")return new Response(mode.slice(10));
    }else if(mode.startsWith("raw:"))return new Response(mode.slice(4));
    if(mode==="bom")return new Response("\ufeff"+await reply(u,req.method,mode,calls.length).text());
    return reply(u,req.method,mode,calls.length);
  }});
  const foreign=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
    const u=new URL(req.url);
    const headers=["accept","authorization","content-type"].map(k=>req.headers.get(k));
    calls.push([req.method,"foreign",{},headers,null,u.search]);
    return Response.redirect(server.url.origin+"/moved"+u.pathname+u.search,302);
  }});
  let broken:Awaited<ReturnType<typeof interruptedProvider>>;
  const origin=()=>mode.startsWith("cut:")?broken.origin:server.url.origin;
  const originalFetch=globalThis.fetch;
  globalThis.fetch=((input,init)=>{
    const u=new URL(String(input));
    assert.equal(u.origin,"https://api.atlassian.com");
    return originalFetch(origin()+u.pathname+u.search,init);
  }) as typeof fetch;
  async function check(argv:string[],scenario="",input="",ro=false,hub=false){
    mode=scenario; stdin=input; readOnly=ro; remote=hub;
    const args=[service,...argv];
    const program=new Command();
    register(program);
    const log=console.log,info=console.info,error=console.error,write=process.stdout.write;
    let expected="",diagnostics="";
    logThroughStdout({write(text){expected+=text}});
    console.error=(s="")=>{diagnostics+=s+"\n"};
    process.stdout.write=((s)=>{expected+=s;return true}) as typeof write;
    try{await program.parseAsync(args,{from:"user"})}
    catch(e){if(!e.code&&!((scenario.startsWith("raw:")||scenario==="reset-content")&&(e instanceof SyntaxError||e instanceof TypeError)))throw e;diagnostics+=(e instanceof errors.CliError?e.code:"UNKNOWN_ERROR")+": "+e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")+"\n"}
    finally{console.log=log;console.info=info;console.error=error;process.stdout.write=write}
    const reference=calls.splice(0);
    const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","atlassian::comparison::command_fixture","--ignored","--nocapture"],{
      env:{...process.env,ATL_ARGS:JSON.stringify(args),ATL_BASE:origin(),...(ro?{ATL_READ_ONLY:"1"}:{}),...(hub?{ATL_REMOTE:"1"}:{})},
      stdout:"pipe",stderr:"pipe",stdin:input?Buffer.from(input):"ignore",timeout:12000
    });
    const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
    const actual=out.split("BEGIN OUTPUT\n")[1]?.split("END OUTPUT")[0];
    const requests=calls.splice(0);
    try{
      assert.equal(code,0,err);
      assert.deepEqual(requests,reference);
      if(scenario.startsWith("cut:"))assert.match(diagnostics,/ECONNRESET/);
      assert.equal(err,diagnostics);
      assert.equal(actual,expected);
    }catch(e){
      failures++;
      console.error("FAILED",args.join(" "),scenario,e.message.slice(0,480));
    }
    count++;
    return reference;
  }
  async function transport(read:string[],write:string[]){
    broken=await interruptedProvider(async req=>{
      const u=new URL(req.url);
      const headers=["accept","authorization","content-type"].map(k=>req.headers.get(k));
      calls.push([req.method,u.pathname,Object.fromEntries(u.searchParams),headers,req.method==="GET"?null:await req.json(),u.search]);
      if(req.method==="GET"&&mode.endsWith(":write")){
        return {status:200,data:await reply(u,req.method,"",calls.length).json(),complete:true};
      }
      const status=Number(mode.split(":")[1]);
      return {status,data:status===200?{}:{message:"incomplete"},chunked:mode.includes(":chunked")};
    });
    for(const mode of ["cut:200","cut:403","cut:429","cut:503","cut:200:chunked","cut:429:chunked"]){
      const retries=service==="jira"&&/^cut:(429|503)/.test(mode);
      assert.equal((await check(read,mode)).length,retries?5:1);
      const writes=await check(write,mode+":write");
      assert.equal(writes.filter(r=>r[0]!=="GET").length,retries?5:1);
    }
    broken.stop();
    const trace=await check(read,"move-cross");
    assert.deepEqual(trace.map(c=>c[3][1]),["Bearer fixture-bearer",null,null]);
    for(const status of [301,302,303,307,308]){
      assert.equal((await check(read,"move-"+status)).length,2);
      if(status>=307)await check(write,"move-"+status);
    }
    for(const scenario of ["bom","bom-error","reset-content","raw:","raw:not JSON","raw:{","raw:<html>"])await check(read,scenario);
  }
  function finish(){
    foreign.stop(true);
    server.stop(true);
    assert.equal(failures,0);
    console.log("Matched "+count+" "+service+" commands, requests and outputs against Bun");
  }
  return {check,finish,transport};
}
