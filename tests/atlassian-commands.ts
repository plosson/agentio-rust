import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {existsSync} from "node:fs";
import {Command} from "commander";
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
    calls.push([req.method,u.pathname,Object.fromEntries(u.searchParams),headers,req.method==="GET"?null:await req.json()]);
    return reply(u,req.method,mode,calls.length);
  }});
  const originalFetch=globalThis.fetch;
  globalThis.fetch=((input,init)=>{
    const u=new URL(String(input));
    assert.equal(u.origin,"https://api.atlassian.com");
    return originalFetch(server.url.origin+u.pathname+u.search,init);
  }) as typeof fetch;
  async function check(argv:string[],scenario="",input="",ro=false,hub=false){
    mode=scenario; stdin=input; readOnly=ro; remote=hub;
    const args=[service,...argv];
    const program=new Command();
    register(program);
    const log=console.log,error=console.error,write=process.stdout.write;
    let expected="",diagnostics="";
    console.log=(s="")=>{expected+=s+"\n"};
    console.error=(s="")=>{diagnostics+=s+"\n"};
    process.stdout.write=((s)=>{expected+=s;return true}) as typeof write;
    try{await program.parseAsync(args,{from:"user"})}
    catch(e){if(!e.code)throw e;diagnostics+=e.code+": "+e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")+"\n"}
    finally{console.log=log;console.error=error;process.stdout.write=write}
    const reference=calls.splice(0);
    const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","atlassian::comparison::command_fixture","--ignored","--nocapture"],{
      env:{...process.env,ATL_ARGS:JSON.stringify(args),ATL_BASE:server.url.origin,...(ro?{ATL_READ_ONLY:"1"}:{}),...(hub?{ATL_REMOTE:"1"}:{})},
      stdout:"pipe",stderr:"pipe",stdin:input?Buffer.from(input):"ignore",timeout:12000
    });
    const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
    const actual=out.split("BEGIN OUTPUT\n")[1]?.split("END OUTPUT")[0];
    const requests=calls.splice(0);
    try{
      assert.equal(code,0,err);
      assert.deepEqual(requests,reference);
      assert.equal(err,diagnostics);
      assert.equal(actual,expected);
    }catch(e){
      failures++;
      console.error("FAILED",args.join(" "),scenario,e.message.slice(0,480));
    }
    count++;
    return reference;
  }
  function finish(){
    server.stop(true);
    assert.equal(failures,0);
    console.log("Matched "+count+" "+service+" commands, requests and outputs against Bun");
  }
  return {check,finish};
}
