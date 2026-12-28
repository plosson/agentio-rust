import {interruptedProvider} from "./interrupted-provider";
import {metadataResponse} from "./nested-json";
import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {relative} from "node:path";
import {mkdirSync,symlinkSync,rmSync,mkdtempSync,existsSync,readFileSync,writeFileSync,unlinkSync,statSync} from "node:fs";
import {Command} from "commander";
import {logThroughStdout} from "../../src/utils/output";

if(!await Bun.file("/.dockerenv").exists()) throw Error("Docker only");
const token="synthetic-google-token";
let accessLevel="full",readOnly=false, stdin="", webhook=false,scope:string|undefined;

// Keep the reference command handlers, validation, read-only policy and SDK.
// Isolate profile lookup, terminal input and registration of unrelated commands.
mock.module("../../src/plugins/google/profile-tokens",()=>({getValidTokens:async()=>({tokens:{access_token:token},profile:"demo"})}));
mock.module("../../src/config/config-manager",()=>({isProfileReadOnly:async()=>readOnly}));
mock.module("../../src/auth/remote",()=>({isRemoteMode:()=>false}));
mock.module("../../src/utils/stdin",()=>({readStdin:async()=>stdin?stdin.trim():null,readStdinRaw:async()=>stdin||null}));
const errors=await import("../../src/utils/errors");
mock.module("../../src/utils/errors",()=>({...errors,handleError:(e)=>{throw e}}));
mock.module("../../src/utils/profile-commands",()=>({createProfileCommands:(cmd)=>cmd.command("profile")}));
mock.module("../../src/plugins/profile-host",()=>({addProfileWithSetup:()=>{throw Error("unexpected profile setup")}}));
mock.module("../../src/plugins/google/shared",()=>({googleSnakeSetup:()=>()=>{},googleCamelSetup:()=>()=>{}}));
mock.module("../../src/plugins/google/token-manager",()=>({createGoogleAuth:()=>({})}));
mock.module("../../src/utils/client-factory",()=>({createClientGetter:({createClient})=>async()=>({client:createClient({accessToken:token,accessLevel,scope,type:webhook?"webhook":"oauth",email:"test@example.org"}),profile:"demo"})}));
mock.module("../../src/utils/command-tree",()=>({addExamples:cmd=>cmd}));

// Gaxios exposes HTTP status and the JSON service code separately.
const serviceErrors:Record<string,[number,unknown,string]>={
  codeDenied:[400,403,"Document policy"],codeMissing:[403,404,"Gone"],
  codeExpired:[400,401,""],codeQuota:[400,429,"  "],codeOther:[404,5,"Rejected"],
  codeString:[403,"404","Text code"],codeZero:[404,0,""],codeNull:[401,null,""],
  codeEmpty:[403,"",""],codeFraction:[403,404.5,"Bad code"],
};
const otherErrors:Record<string,()=>Response>={
  plainCode:()=>new Response(JSON.stringify({error:{code:404,message:"Missing"}}),{status:400}),
  blobCode:()=>new Response(JSON.stringify({error:{code:404,message:"Missing"}}),{status:400,headers:{"content-type":"application/octet-stream"}}),
  codeDetails:()=>Response.json({error:{errors:[{message:"First"},{message:"Second"}]}},{status:400}),
  codeBoth:()=>Response.json({error:{message:"Primary",errors:[{message:"Secondary"}]}},{status:400}),
  codeNoMessage:()=>Response.json({error:{code:400}},{status:400}),
  codeEmptyError:()=>Response.json({error:""},{status:400}),
  codeBlank:()=>Response.json({error:{errors:[{message:""}]}},{status:400}),
  codeEmptyBody:()=>new Response(null,{status:400}),
  codeRaw:()=>new Response("No access",{status:400}),
};
export const serviceErrorIds=[...Object.keys(serviceErrors),...Object.keys(otherErrors)];
export function serviceError(path:string){
  const id=path.split("/").at(-1)!;
  if(Object.hasOwn(otherErrors,id))return otherErrors[id]();
  if(!Object.hasOwn(serviceErrors,id))return;
  const [status,code,message]=serviceErrors[id];
  return Response.json({error:{code,message}},{status});
}

export const editorBatches:Record<string,unknown>={
  unicode:"A😀",customLength:{length:"5"},missingLength:{done:true},emptyReplies:null,
  falseReplies:false,numericReplies:[{width:1e-7,small:1e-6,large:1e21,rounded:9007199254740993,keys:{"22":"a","3":"b"}}],
};
export function editorBatchReply(path:string){
  const id=path.split("/").at(-1)?.split(":batchUpdate")[0];
  if(path.endsWith("/extrabatch:batchUpdate"))return metadataResponse({replies:[{created:"item"},{}],extra:"@extra@"});
  if(path.endsWith("/deepreplies:batchUpdate"))return metadataResponse({replies:[{}, {extra:"@extra@"},null]});
  if(id && path.endsWith(":batchUpdate") && Object.hasOwn(editorBatches,id))return Response.json({replies:editorBatches[id]});
}

export function editorListReply(size:string|null){
  switch(size){
    case "18":return metadataResponse({files:[{id:"id",name:"Team",owners:[{emailAddress:"owner@example.org",photo:"@extra@"}],modifiedTime:"now"},{id:"two",extra:"@extra@"}]});
    case "14":return Response.json(null);
    case "15":return Response.json({files:[{id:"valid"},null]});
    case "16":return Response.json({files:[{id:42,name:["Report","2026"],owners:[{displayName:true}],modifiedTime:123,webViewLink:456},{id:false,name:0,owners:[{emailAddress:7}]}]});
    case "17":return Response.json({files:{}});
  }
}

export function redirect(url:string,resources:any[]){
  for(const resource of resources){
    for(const name of ["list","get","upload","getContent","updateContent","modify","batchModify","getProfile","send","insert","patch","delete","query","move","clear","export","batchUpdate","create","update","copy","append"]){
      const original=resource[name]?.bind(resource);
      if(original) resource[name]=(params,options={})=>original(params,{...options,rootUrl:url,headers:{Authorization:"Bearer "+token}});
    }
  }
}

export async function compareGoogle(
  register:(program:Command)=>void, argv:string[], base:string, calls:unknown[],
  options:{omitResetUrl?:boolean,accessLevel?:string,scope?:string,webhook?:boolean,readOnly?:boolean, stdin?:string|Uint8Array, invalid?:boolean, resetFiles?:()=>void,
    renderedOutput?:{path:string,read:()=>string}}={}
){
  const program=new Command();
  register(program);
  accessLevel=options.accessLevel??"full";
  readOnly=!!options.readOnly;
  webhook=!!options.webhook;
  scope=options.scope;
  const input=Buffer.from(options.stdin??"");
  stdin=input.toString("utf8");
  calls.length=0;
  const output=options.renderedOutput?.path??(argv[1]!=="attachment" && argv.includes("--output")?argv[argv.indexOf("--output")+1]:undefined);
  const snapshot=()=>output && existsSync(output) && statSync(output).isFile()?readFileSync(output):undefined;
  const original=snapshot();
  let expected="", expectedErr="";
  const write=process.stdout.write;
  if(argv[0]==="gdrive" || (argv[0]==="gscript" && argv[1]==="get"))process.stdout.write=((s)=>{
    // Let Bun reject a malformed script source instead of coercing it to text.
    if(argv[0]==="gscript" && typeof s!=="string")return write.call(process.stdout,s);
    expected+=s;
    return true;
  }) as typeof write;
  const log=console.log, info=console.info, error=console.error;
  const exit=process.exit;
  const stopped=Symbol();
  let expectedCode=0;
  if(["gmail","gdrive"].includes(argv[0]))process.exit=((code:number)=>{expectedCode=code;throw stopped;}) as typeof exit;
  console.error=(s="")=>{expectedErr+=s+"\n"};
  logThroughStdout({write(text){expected+=text}});
  try {await program.parseAsync(argv,{from:"user"});}
  catch(e) {
    if(e!==stopped){
      const directoryError=argv[0]==="gchat" && argv[1]==="directory" && e.message?.startsWith("listDirectoryPeople failed:");
      const native=e.syscall || (argv[0]==="gchat" && (e.code==="ECONNRESET" || e instanceof SyntaxError)) || directoryError || (argv[0]==="gcal" && e instanceof RangeError) ||
        (["gmail","gchat","gdocs","gcal","gtasks","gdrive","gscript","gsheets","gslides"].includes(argv[0]) && e instanceof TypeError) ||
        (argv[0]==="gmail" && argv[1]==="draft" && e.message?.startsWith("Not a Gmail thread ID: ")) ||
        (argv[0]==="gscript" && e instanceof SyntaxError);
      if(!e.code && !native)throw e;
      // handleError only exposes codes from CliError, even if an SDK
      // exception carries a numeric HTTP status or a socket error code.
      const code=e instanceof errors.CliError?e.code:"UNKNOWN_ERROR";
      expected+=code+": "+e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")+"\n";
    }
  }
  finally {process.exit=exit;process.stdout.write=write;console.log=log;console.info=info;console.error=error;}
  if(argv[0]==="gchat" && process.exitCode){expectedCode=Number(process.exitCode);process.exitCode=0;}
  // Bun writes a replacement character for a lone surrogate when a
  // UTF-16 preview ends midway through a supplementary character.
  expected=Buffer.from(expected).toString("utf8");
  const bytes=snapshot();
  const rendered=options.renderedOutput?.read();
  // Both implementations must start with the same destination, including
  // a previous successful export when the next request fails.
  if(output && original)writeFileSync(output,original);
  else if(output && bytes)unlinkSync(output);
  options.resetFiles?.();
  const reference=calls.splice(0);
  assert.equal(reference.length===0,readOnly || !!options.invalid,argv.join(" ")+" "+expected);
  const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","google::comparison::fixture","--ignored","--nocapture"],{
    env:{...process.env,GOOGLE_CASE:JSON.stringify(argv),GOOGLE_FIXTURE:base,GOOGLE_ACCESS:accessLevel,...(scope?{GOOGLE_SCOPE:scope}:{}),...(webhook?{GOOGLE_WEBHOOK:"1"}:{}),...(readOnly?{GOOGLE_READ_ONLY:"1"}:{})},
    stdout:"pipe",stderr:"pipe",stdin:input.length?input:"ignore"
  });
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert.equal(code,expectedCode,argv.join(" ")+err);
  if(options.renderedOutput)assert.equal(options.renderedOutput.read(),rendered,argv.join(" "));
  else if(output)assert.deepEqual(snapshot(),bytes,argv.join(" "));
  const actual=out.split("BEGIN OUTPUT\n")[1]?.split("END OUTPUT")[0];
  // Bun starts three independent inspections concurrently before a Docs upload.
  // Compare that group as a set, while keeping any media write in its original position.
  function ordered(rows:any[]) {
    if(argv[0]==="gmail" && argv[1]==="label" && argv.includes("--thread")){
      const reads=rows.filter(r=>r.path.includes("/threads/parallel"));
      if(reads.length){
        assert(rows.slice(1,1+reads.length).every(r=>r.path.includes("/threads/parallel")));
        return [rows[0],...reads.sort((a,b)=>a.path.localeCompare(b.path)),...rows.slice(1+reads.length)];
      }
    }
    if(argv[0]==="gchat" && argv[1]==="send"){
      const uploads=rows.filter(r=>r.path.startsWith("/upload/"));
      if(uploads.length>1){
        assert(rows.slice(1,1+uploads.length).every(r=>r.path.startsWith("/upload/")));
        return [rows[0],...uploads.sort((a,b)=>a.body.filename.localeCompare(b.body.filename)),...rows.slice(uploads.length+1)];
      }
    }
    if(argv[0]==="gchat" && argv[1]==="list"){
      const start=rows.findIndex(r=>r.path.includes("/people/"));
      if(start>=0){
        assert(rows.slice(start).every(r=>r.path.includes("/people/")));
        return [...rows.slice(0,start),...rows.slice(start).sort((a,b)=>a.path.localeCompare(b.path))];
      }
    }
    if(argv[0]==="gchat" && ["members","attachments"].includes(argv[1]))return [...rows].sort((a,b)=>a.path.localeCompare(b.path));
    if(argv[0]==="gmail" && argv[1]==="filters" && ["get","list"].includes(argv[2]))return [...rows].sort((a,b)=>a.path.localeCompare(b.path));
    if(argv[0]!=="gdocs" || argv[1]!=="update")return rows;
    const upload=rows.findIndex(r=>r.path.startsWith("/upload/"));
    const split=upload<0?rows.length:upload;
    return [...rows.slice(0,split).sort((a,b)=>a.path.localeCompare(b.path)),...rows.slice(split)];
  }
  const timing=(s:string)=>argv[0]==="gchat" && argv[1]==="attachments"?s.split("\n").sort().join("\n"):argv[0]==="gmail"?s.replace(/(\] chunk .*? in )\d+ms/g,"$1<duration>ms"):s;
  const timestamp=(s:string)=>argv[0]==="gchat" && argv[1]==="directory"?s.replace(/Fetched at: \d{4}-.*Z/,"Fetched at: <time>"):s;
  // Rust deliberately excludes request URLs from network diagnostics.
  // Strip only the loopback Gaxios prefix from the Bun error on disconnect.
  if(options.omitResetUrl){
    expected=expected.replace(/request to http:\/\/127\.0\.0\.1:\d+\/\S* failed, reason: (?=ECONNRESET:)/,"");
    assert(!actual.includes(new URL(base).origin));
  }
  try {assert.deepEqual(ordered(calls),ordered(reference)); assert.equal(timestamp(actual),timestamp(expected));assert.equal(timing(err),timing(expectedErr));}
  catch(e){console.error(argv);throw e;}
}

// Serve a plausible file, then close before the HTTP body is complete.
export async function mediaFailure(calls:unknown[]){
  const provider=await interruptedProvider(async req=>{
    const path=new URL(req.url).pathname;
    calls.push({path,method:req.method});
    const complete=path==="/resume" && calls.filter((r:any)=>r.path===path).length===3;
    return {status:200,data:new Response(complete?"a".repeat(1024*1024+1):"partial",{headers:{"content-type":"text/markdown"}}),complete,chunked:path==="/chunked"};
  });
  return {stop:provider.stop,redirect:(id:string)=>Response.redirect(provider.origin+"/"+id,302)};
}

export async function checkDestinations(check:(args:string[])=>Promise<void>,args:string[]){
  const dir=mkdtempSync("/tmp/google-output-");
  const save=(path:string)=>check([...args,"--output",path]);
  try {
    mkdirSync(dir+"/real/sub",{recursive:true});
    symlinkSync("real/sub",dir+"/link");
    symlinkSync("loop",dir+"/loop");
    // Preserve the literal .. component until the filesystem follows the link.
    const base=relative(process.cwd(),dir);
    await save(base+"/link/../out");
    assert(statSync(dir+"/real/out").size>0);
    await save(base+"/missing/../out");
    assert(!existsSync(dir+"/out"));
    await save(base+"/loop");
    await save("/dev/full");
  } finally {
    rmSync(dir,{recursive:true,force:true});
  }
}

export async function checkMedia(check:(args:string[])=>Promise<void>,calls:unknown[],args:(id:string)=>string[]){
  const target=mkdtempSync("/tmp/google-media-")+"/out";
  writeFileSync(target,"previous",{mode:0o640});
  const original=statSync(target);
  for(const id of ["cut","chunked","resume"]){
    await check([...args(id),"--output",target]);
    assert.equal(calls.filter((r:any)=>r.path==="/"+id).length,3);
    const saved=statSync(target);
    assert.equal(saved.ino,original.ino);
    assert.equal(saved.mode,original.mode);
    assert.equal(saved.size,id==="resume"?1024*1024+1:8);
    if(id!=="resume")assert.equal(readFileSync(target,"utf8"),"previous");
  }
}
