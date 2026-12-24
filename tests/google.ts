import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {Command} from "commander";

if(!await Bun.file("/.dockerenv").exists()) throw Error("Docker only");
const token="synthetic-google-token";
let readOnly=false, stdin="";

// Keep the reference command handlers, validation, read-only policy and SDK.
// Isolate profile lookup, terminal input and registration of unrelated commands.
mock.module("../../src/plugins/google/profile-tokens",()=>({getValidTokens:async()=>({tokens:{access_token:token},profile:"demo"})}));
mock.module("../../src/config/config-manager",()=>({isProfileReadOnly:async()=>readOnly}));
mock.module("../../src/auth/remote",()=>({isRemoteMode:()=>false}));
mock.module("../../src/utils/stdin",()=>({readStdin:async()=>stdin.trim()}));
const errors=await import("../../src/utils/errors");
mock.module("../../src/utils/errors",()=>({...errors,handleError:(e)=>{throw e}}));
mock.module("../../src/utils/profile-commands",()=>({createProfileCommands:(cmd)=>cmd.command("profile")}));
mock.module("../../src/plugins/profile-host",()=>({addProfileWithSetup:()=>{throw Error("unexpected profile setup")}}));
mock.module("../../src/plugins/google/shared",()=>({googleSnakeSetup:()=>()=>{}}));
mock.module("../../src/plugins/google/token-manager",()=>({createGoogleAuth:()=>({})}));
mock.module("../../src/utils/command-tree",()=>({addExamples:cmd=>cmd}));

export function redirect(url:string,resources:any[]){
  for(const resource of resources){
    for(const name of ["list","get","insert","patch","delete","query","move","clear"]){
      const original=resource[name]?.bind(resource);
      if(original) resource[name]=(params)=>original(params,{rootUrl:url,headers:{Authorization:"Bearer "+token},retry:false});
    }
  }
}

export async function compareGoogle(
  register:(program:Command)=>void, argv:string[], base:string, calls:unknown[],
  options:{readOnly?:boolean, stdin?:string, invalid?:boolean}={}
){
  const program=new Command();
  register(program);
  readOnly=!!options.readOnly;
  stdin=options.stdin??"";
  calls.length=0;
  let expected="";
  const log=console.log;
  console.log=(s="")=>{expected+=s+"\n"};
  try {await program.parseAsync(argv,{from:"user"});}
  catch(e) {if(!e.code)throw e; expected=e.code+": "+e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")+"\n";}
  finally {console.log=log;}
  const reference=calls.splice(0);
  assert.equal(reference.length===0,readOnly || !!options.invalid,argv.join(" ")+" "+expected);
  const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","google::comparison::fixture","--ignored","--nocapture"],{
    env:{...process.env,GOOGLE_CASE:JSON.stringify(argv),GOOGLE_FIXTURE:base,...(readOnly?{GOOGLE_READ_ONLY:"1"}:{})},
    stdout:"pipe",stderr:"pipe",stdin:stdin?Buffer.from(stdin):"ignore"
  });
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert.equal(code,0,err);
  const actual=out.split("BEGIN OUTPUT\n")[1]?.split("END OUTPUT")[0];
  try {assert.deepEqual(calls,reference); assert.equal(actual,expected);}
  catch(e){console.error(argv);throw e;}
}
