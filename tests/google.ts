import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {existsSync,readFileSync,unlinkSync} from "node:fs";
import {Command} from "commander";

if(!await Bun.file("/.dockerenv").exists()) throw Error("Docker only");
const token="synthetic-google-token";
let readOnly=false, stdin="";

// Keep the reference command handlers, validation, read-only policy and SDK.
// Isolate profile lookup, terminal input and registration of unrelated commands.
mock.module("../../src/plugins/google/profile-tokens",()=>({getValidTokens:async()=>({tokens:{access_token:token},profile:"demo"})}));
mock.module("../../src/config/config-manager",()=>({isProfileReadOnly:async()=>readOnly}));
mock.module("../../src/auth/remote",()=>({isRemoteMode:()=>false}));
mock.module("../../src/utils/stdin",()=>({readStdin:async()=>stdin?stdin.trim():null}));
const errors=await import("../../src/utils/errors");
mock.module("../../src/utils/errors",()=>({...errors,handleError:(e)=>{throw e}}));
mock.module("../../src/utils/profile-commands",()=>({createProfileCommands:(cmd)=>cmd.command("profile")}));
mock.module("../../src/plugins/profile-host",()=>({addProfileWithSetup:()=>{throw Error("unexpected profile setup")}}));
mock.module("../../src/plugins/google/shared",()=>({googleSnakeSetup:()=>()=>{},googleCamelSetup:()=>()=>{}}));
mock.module("../../src/plugins/google/token-manager",()=>({createGoogleAuth:()=>({})}));
mock.module("../../src/utils/client-factory",()=>({createClientGetter:({createClient})=>async()=>({client:createClient({accessToken:token}),profile:"demo"})}));
mock.module("../../src/utils/command-tree",()=>({addExamples:cmd=>cmd}));

export function redirect(url:string,resources:any[]){
  for(const resource of resources){
    for(const name of ["list","get","getContent","updateContent","insert","patch","delete","query","move","clear","export","batchUpdate","create","update","copy","append"]){
      const original=resource[name]?.bind(resource);
      if(original) resource[name]=(params,options={})=>original(params,{...options,rootUrl:url,headers:{Authorization:"Bearer "+token},retry:false});
    }
  }
}

export async function compareGoogle(
  register:(program:Command)=>void, argv:string[], base:string, calls:unknown[],
  options:{readOnly?:boolean, stdin?:string, invalid?:boolean, resetFiles?:()=>void}={}
){
  const program=new Command();
  register(program);
  readOnly=!!options.readOnly;
  stdin=options.stdin??"";
  calls.length=0;
  let expected="", expectedErr="";
  const write=process.stdout.write;
  if(argv[0]==="gscript" && argv[1]==="get")process.stdout.write=((s)=>{expected+=s;return true}) as typeof write;
  const log=console.log, error=console.error;
  console.error=(s="")=>{expectedErr+=s+"\n"};
  console.log=(s="")=>{expected+=s+"\n"};
  try {await program.parseAsync(argv,{from:"user"});}
  catch(e) {if(!e.code)throw e; expected=e.code+": "+e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")+"\n";}
  finally {process.stdout.write=write;console.log=log;console.error=error;}
  const output=argv.includes("--output")?argv[argv.indexOf("--output")+1]:undefined;
  const bytes=output && existsSync(output)?readFileSync(output):undefined;
  if(output && bytes)unlinkSync(output);
  options.resetFiles?.();
  const reference=calls.splice(0);
  assert.equal(reference.length===0,readOnly || !!options.invalid,argv.join(" ")+" "+expected);
  const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","google::comparison::fixture","--ignored","--nocapture"],{
    env:{...process.env,GOOGLE_CASE:JSON.stringify(argv),GOOGLE_FIXTURE:base,...(readOnly?{GOOGLE_READ_ONLY:"1"}:{})},
    stdout:"pipe",stderr:"pipe",stdin:stdin?Buffer.from(stdin):"ignore"
  });
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert.equal(code,0,err);
  if(output)assert.deepEqual(existsSync(output)?readFileSync(output):undefined,bytes);
  const actual=out.split("BEGIN OUTPUT\n")[1]?.split("END OUTPUT")[0];
  // Bun starts three independent inspections concurrently before a Docs upload.
  // Compare that group as a set, while keeping any media write in its original position.
  function ordered(rows:any[]) {
    if(argv[0]!=="gdocs" || argv[1]!=="update")return rows;
    const upload=rows.findIndex(r=>r.path.startsWith("/upload/"));
    const split=upload<0?rows.length:upload;
    return [...rows.slice(0,split).sort((a,b)=>a.path.localeCompare(b.path)),...rows.slice(split)];
  }
  try {assert.deepEqual(ordered(calls),ordered(reference)); assert.equal(actual,expected);assert.equal(err,expectedErr);}
  catch(e){console.error(argv);throw e;}
}
