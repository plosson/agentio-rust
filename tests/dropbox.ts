import {deflateSync} from "node:zlib";
import {randomBytes} from "node:crypto";
import {interruptedProvider} from "./interrupted-provider";
import {metadataResponse} from "./nested-json";
import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {existsSync,linkSync,symlinkSync,statSync,mkdtempSync,writeFileSync,truncateSync,readFileSync,unlinkSync} from "node:fs";
import {Command} from "commander";
assert(existsSync("/.dockerenv"));

const payload=randomBytes(128*1024+53);
let mode="", stdin="", diagnostics="", readOnly=false, remote=false;
const credentials={accessToken:"fixture-bearer",refreshToken:"fixture-refresh",appKey:"demo",accountId:"owner",email:"user@example.org"};
mock.module("../../src/utils/client-factory",()=>({createClientGetter:({createClient})=>async()=>({client:createClient(credentials),profile:"demo"})}));
mock.module("../../src/utils/stdin",()=>({confirm:async question=>{
  diagnostics+=question+" (y/n): ";
  return ["y","yes"].includes(stdin.trim().toLowerCase());
}}));
mock.module("../../src/utils/profile-commands",()=>({createProfileCommands:cmd=>cmd.command("profile")}));
mock.module("../../src/plugins/profile-host",()=>({addProfileWithSetup:()=>{throw Error("unexpected setup")}}));
mock.module("../../src/utils/command-tree",()=>({addExamples:cmd=>cmd,getExamples:()=>undefined}));
mock.module("../../src/config/config-manager",()=>({isProfileReadOnly:async()=>readOnly}));
mock.module("../../src/auth/remote",()=>({isRemoteMode:()=>remote}));
const errors=await import("../../src/utils/errors");
mock.module("../../src/utils/errors",()=>({...errors,handleError:e=>{throw e}}));
const {registerDropboxCommands}=await import("../../src/plugins/dropbox/commands");
const oauth=await import("../../src/plugins/dropbox/oauth");

const calls:any[]=[];
const file={".tag":"file",name:"fixture.bin",id:"id:5",path_display:"/Folder/fixture.bin",size:2050,rev:"rev1",server_modified:"2026-03-01T10:00:00Z",content_hash:"hash"};
const folder={".tag":"folder",name:"Folder",path_lower:"/folder"};
const deleted={".tag":"deleted",name:"old",path_lower:"/old"};
const other=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  calls.push(["external",req.method,req.headers.get("authorization"),req.headers.get("Dropbox-API-Arg"),(await req.arrayBuffer()).byteLength]);
  return Response.redirect(server.url.origin+"/moved",302);
}});
const server=Bun.serve({hostname:"127.0.0.1",port:0,maxRequestBodySize:200*1024*1024,async fetch(req){
  const path=new URL(req.url).pathname;
  const auth=req.headers.get("authorization");
  if(mode.startsWith("redirect-") && !(path.endsWith("get_metadata") && mode.includes("download"))){
    const data=await req.arrayBuffer();
    const arg=req.headers.get("Dropbox-API-Arg");
    const mime=req.headers.get("content-type")?.split(";")[0]??null;
    const value=mime==="application/json"?JSON.parse(new TextDecoder().decode(data)):
      mime==="application/x-www-form-urlencoded"?Object.fromEntries(new URLSearchParams(new TextDecoder().decode(data))):Bun.hash(data).toString();
    calls.push([path,req.method,auth,arg?JSON.parse(arg):null,mime,value,data.byteLength]);
    if(mode==="redirect-loop")return new Response(null,{status:307,headers:{location:"/again"}});
    if(path!=="/moved"){
      const location=mode.startsWith("redirect-cross")?other.url.origin+"/cross":"/moved";
      return new Response(null,{status:Number(mode.split("-").at(-1))||302,headers:{location}});
    }
    if(mode.includes("download"))return new Response(new Uint8Array([0,255,1,2]));
    if(mode.includes("token"))return Response.json({access_token:"new-access",refresh_token:"fresh",expires_in:3600});
    if(mode==="redirect-error")return new Response("denied",{status:403});
    return Response.json(file);
  }
  if(mode==="bom"&&path!=="/oauth2/token"){
    calls.push([path,req.method,auth,await req.json()]);
    return new Response("\ufeff"+JSON.stringify(file));
  }
  if(path==="/oauth2/token"){
    calls.push([path,req.method,auth,Object.fromEntries(new URLSearchParams(await req.text()))]);
    if(mode==="bom")return new Response("\ufeff"+JSON.stringify({access_token:"new-access",refresh_token:"fresh",expires_in:3600}));
    if(Number(mode))return new Response("denied",{status:Number(mode)});
    if(mode==="deep-grant")return Response.json({access_token:"new-access",refresh_token:"fresh",expires_in:3600,extra:JSON.parse("[".repeat(200)+"0"+"]".repeat(200))});
    if(mode==="raw:null")return Response.json(null);
    if(mode==="invalid")return new Response("not JSON");
    return Response.json({access_token:"new-access",refresh_token:mode==="missing"?undefined:"fresh",expires_in:mode==="short"?30.5:mode==="string"?"7200":mode==="omitted"?undefined:mode==="null"?null:mode==="bad-life"?"oops":14400,account_id:"replacement"});
  }
  if(path.startsWith("/content/")){
    const bytes=await req.arrayBuffer();
    calls.push([path,req.method,auth,JSON.parse(req.headers.get("Dropbox-API-Arg")!),bytes.byteLength,Bun.hash(bytes).toString()]);
    if(mode==="session-move"&&path.endsWith("append_v2")&&calls.length===2)
      return new Response(null,{status:307,headers:{location:"/content/replayed/append_v2"}});
    if(mode==="deflate"||mode==="zstd") {
      const wire=mode==="zstd"?Bun.zstdCompressSync(payload):deflateSync(payload);
      return new Response(wire,{headers:{"content-encoding":mode}});
    }
    if(mode==="download-error")return new Response("missing",{status:404});
    if(path.includes("/download"))return new Response(new Uint8Array([0,10,255,194,0]));
    if(mode==="extra"){
      if(path.endsWith("/start"))return metadataResponse({session_id:"session",extra:"@extra@"});
      if(path.endsWith("/append_v2"))return metadataResponse({extra:"@extra@"});
      return metadataResponse({...file,extra:"@extra@"});
    }
    if(mode.startsWith("raw:"))return new Response(mode.slice(4));
    if(path.endsWith("/start"))return Response.json({session_id:"session"});
    if(path.endsWith("/append_v2"))return new Response("");
    return Response.json(mode==="minimal"?{}:file);
  }
  calls.push([path,req.method,auth,await req.json()]);
  if(mode==="extra-error")return metadataResponse({error_summary:"path/not_found/...",extra:"@extra@"},409);
  if(mode==="extra"||mode==="extra-existing"){
    const extra="@extra@",metadata={...file,extra};
    switch(path.split("/").pop()){
      case "get_current_account":return metadataResponse({name:{display_name:"Test User",extra},account_id:"owner",email:credentials.email,email_verified:true,country:"BE",account_type:{".tag":"basic",extra}});
      case "get_metadata":return metadataResponse(metadata);
      case "list_folder":return metadataResponse({entries:[metadata],has_more:true,cursor:"more"});
      case "continue":return metadataResponse({entries:[folder],extra});
      case "search_v2":return metadataResponse({matches:[{metadata:{metadata,extra}},{metadata:{}},{metadata:{metadata:folder}}]});
      case "get_temporary_link":return metadataResponse({link:"https://example.org/temp",metadata});
      case "create_shared_link_with_settings":return mode==="extra-existing"
        ?metadataResponse({error_summary:"shared_link_already_exists/...",extra},409)
        :metadataResponse({url:"https://example.org/link",extra});
      case "list_shared_links":return metadataResponse({links:[{url:"https://example.org/old",extra}]});
      default:return metadataResponse({metadata});
    }
  }
  if(mode==="error-bom")return new Response("\ufeff"+JSON.stringify({error_summary:"\ufeffpath/not_found/...\ufeff"}),{status:409});
  if(mode==="sizes")return Response.json({entries:[0,1280,2304,1048576,1342177280,1099511627776].map(size=>({...file,size,server_modified:"today"}))});
  if(mode==="missing-cursor")return Response.json({entries:[file],has_more:path.endsWith("list_folder")});
  if(mode.startsWith("raw:"))return new Response(mode.slice(4));
  if(mode.startsWith("existing:")&&path.endsWith("list_shared_links"))return new Response(mode.slice(9));
  if(mode==="bad-page")return Response.json(path.endsWith("continue")?{entries:[null]}:{entries:[file],has_more:true,cursor:"next"});
  if(mode==="echo")return new Response('{"error_summary":"denied fixture-\\u0062earer"}',{status:403});
  if(mode==="sparse")return Response.json({});
  if(Number(mode))return new Response("  denied  ",{status:Number(mode)});
  if(mode.startsWith("err-"))return Response.json({error_summary:mode.slice(4)+"/..."},{status:409});
  const metadata=mode==="folder"?folder:file;
  switch(path.split("/").pop()){
    case "get_current_account":return Response.json({name:{display_name:"Test User"},account_id:"owner",email:credentials.email,email_verified:true,country:"BE",account_type:{".tag":"basic"}});
    case "get_metadata":return Response.json(metadata);
    case "list_folder":return Response.json({entries:[file,deleted],cursor:"next",has_more:true});
    case "continue":return Response.json({entries:[folder,{name:"other"}],has_more:mode==="repeat",cursor:"next"});
    case "search_v2":return Response.json({matches:[{metadata:{metadata:file}},{metadata:{}},{metadata:{metadata:folder}}]});
    case "get_temporary_link":return Response.json({link:"https://example.org/temp",metadata});
    case "create_shared_link_with_settings":
      if(mode)return Response.json({error_summary:"shared_link_already_exists/..."},{status:409});
      return Response.json({url:"https://example.org/link"});
    case "list_shared_links":return Response.json({links:mode==="empty"?[]:[{url:"https://example.org/old"}]});
    default:return Response.json({metadata});
  }
}});
const broken=await interruptedProvider(async req=>{
  const path=new URL(req.url).pathname;
  calls.push([path,req.method,req.headers.get("authorization")!==null]);
  if(mode.startsWith("cut-download:")){
    if(path.endsWith("get_metadata"))return {status:200,data:mode.includes("folder")?folder:file,complete:true};
    return {status:200,data:new Response(payload),chunked:mode.endsWith(":chunked")};
  }
  const status=Number(mode.split(":")[1]);
  return {status,data:status===200?{id:"fixture",access_token:"new",refresh_token:"rotated",expires_in:3600}:{error:"invalid_grant"},chunked:mode.endsWith(":chunked")};
});
const origin=()=>mode.startsWith("cut:")||mode.startsWith("cut-download:")?broken.origin:server.url.origin;
const originalFetch=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  const u=new URL(String(input));
  assert(["content.dropboxapi.com","api.dropboxapi.com"].includes(u.hostname));
  const prefix=u.hostname==="content.dropboxapi.com"?"/content":u.pathname==="/oauth2/token"?"":"/rpc";
  return originalFetch(origin()+prefix+u.pathname,init);
}) as typeof fetch;
let count=0, failures=0;
function download(path?:string){
  if(!path||!existsSync(path))return;
  const bytes=readFileSync(path);
  unlinkSync(path);
  return bytes;
}
async function rust(args:readonly string[],ro=false,hub=false,input=""){
  const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","dropbox::comparison::fixture","--ignored","--nocapture"],{
    env:{...process.env,DROPBOX_ARGS:JSON.stringify(args),DROPBOX_FIXTURE:origin(),...(ro?{DROPBOX_READ_ONLY:"1"}:{}),...(hub?{DROPBOX_REMOTE:"1"}:{})},
    stdout:"pipe",stderr:"pipe",stdin:input?Buffer.from(input):"ignore"
  });
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  return {code,out,err};
}
async function check(argv:string[],scenario="",input="",ro=false,hub=false,output?:string){
  mode=scenario; stdin=input; readOnly=ro; remote=hub; diagnostics="";
  const seed=()=>{
    if(!output||!(scenario.startsWith("cut-download:")||scenario==="replace"||scenario==="named-replace"))return;
    writeFileSync(output,"original",{mode:0o640});
    if(scenario!=="named-replace")linkSync(output,output+".link");
  };
  const existing=()=>{
    if(!output||!existsSync(output))return;
    return {mode:statSync(output).mode&0o777,linked:download(output+".link")};
  };
  seed();
  const start=Date.now();
  const token=["initial","refresh"].includes(argv[0]);
  const args=token||argv[0]==="authorize"?argv:["dropbox",...argv];
  const program=new Command();
  registerDropboxCommands(program);
  const log=console.log,error=console.error;
  let expected="";
  console.log=(...values)=>{expected+=values.map(String).join(" ")+"\n"};
  console.error=(s="")=>{diagnostics+=s+"\n"};
  try{
    if(argv[0]==="authorize")expected=oauth.buildAuthorizeUrl("demo key","challenge")+"\n";
    else if(argv[0]==="initial"){
      const {expiresIn,...data}=await oauth.exchangeCodeForTokens("fixture-code","demo","fixture-verifier");
      expected=JSON.stringify({...data,appKey:"demo",expiryDate:Date.now()+expiresIn*1000});
    }else if(argv[0]==="refresh"){
      const stored=argv[1]?JSON.parse(argv[1]):credentials;
      const {accessToken,expiresIn}=await oauth.refreshDropboxToken(stored.appKey,stored.refreshToken);
      expected=JSON.stringify({...stored,accessToken,expiryDate:Date.now()+expiresIn*1000});
    }else await program.parseAsync(args,{from:"user"});
  }catch(e){if(!e.code&&!((scenario.startsWith("raw:")||scenario.startsWith("existing:")||scenario==="bad-page")&&(e instanceof TypeError||e instanceof SyntaxError)))throw e;diagnostics+=(e instanceof errors.CliError?e.code:"UNKNOWN_ERROR")+": "+e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")+"\n"}
  finally{console.log=log;console.error=error}
  const reference=calls.splice(0),before=existing(),bytes=download(output);
  seed();
  const {code,out,err}=await rust(args,ro,hub,input);
  const actual=out.split("BEGIN OUTPUT\n")[1]?.split("END OUTPUT")[0];
  const requests=calls.splice(0),after=existing(),received=download(output);
  try{
    assert.equal(code,0,err);
    assert.deepEqual(requests,reference);
    if(argv[0]==="delete"&&!argv.includes("--force")&&scenario.startsWith("raw:")){
      assert.equal(requests.length,1);
      assert(requests[0][0].endsWith("/get_metadata"));
      assert.equal(diagnostics,"UNKNOWN_ERROR: No default value\n");
    }
    assert.deepEqual(after,before);
    if(scenario.startsWith("cut-download:")){
      assert.equal(requests.length,2);
      assert.match(diagnostics,/ECONNRESET/);
      if(output)assert.equal(bytes?.toString(),"original");
    }
    if(scenario.startsWith("cut:")){
      assert.equal(requests.length,1);
      assert.match(diagnostics,/ECONNRESET/);
    }
    if(scenario==="redirect-cross"){
      assert.deepEqual(requests[1],["external","GET",null,null,0]);
      assert.equal(requests[2][2],null);
    }
    if(scenario==="redirect-loop")assert.equal(requests.length,127);
    if(scenario==="session-move"){
      assert.equal(requests[2][0],"/content/replayed/append_v2");
      assert.deepEqual(requests[1].slice(1),requests[2].slice(1));
    }
    if(scenario==="deflate"||scenario==="zstd")assert.deepEqual(bytes,payload);
    assert.deepEqual(received,bytes);
    assert.equal(err,diagnostics);
    if(token&&expected){
      const result=JSON.parse(actual!),target=JSON.parse(expected);
      if(target.expiryDate!==null){
        assert(Math.abs(result.expiryDate-target.expiryDate)<=Date.now()-start+10);
        result.expiryDate=target.expiryDate;
      }
      assert.deepEqual(result,target);
    }
    // Match the UTF-8 conversion of console output, including a split surrogate.
    else assert.equal(actual,Buffer.from(expected).toString());
  }catch(e){
    failures++;
    console.error("FAILED",args.join(" "),scenario,e.message.slice(0,480));
  }
  count++;
}
const dir=mkdtempSync("/tmp/dbx-"),local=dir+"/input",dest=dir+"/out";
writeFileSync(local,new Uint8Array([0,1,255,16]));
// Compare the entire request sequence too. Decoding a receipt must never
// cause the command to replay an already accepted mutation.
for(const args of [["get","file"],["put",local],["account"],["list"],["search","--query","test"],
  ["move","from","to"],["copy","from","to"],["delete","path","--force"],["mkdir","path"],
  ["link","file"],["link","file","--temporary"]])await check(args,"extra");
await check(["get","file"],"extra-error");
await check(["link","file"],"extra-existing");
await check(["download","file","--output",dest],"extra","",false,false,dest);
// A receipt uses the local upload size only when the server omits it or
// returns null. A listing distinguishes a missing size from a present value.
const metadata=[
  {size:"1280",id:12,rev:3,path_display:"/upload",name:"file"},
  {size:2048.5,name:17,path_lower:["/lower"],server_modified:"2026-03-01T10:00:00Z"},
  {size:null,rev:false,content_hash:42},{size:"0"},{size:0},{size:"invalid"},
  {size:-1},{size:0.5},{size:true},{size:[],path_display:12},
  {size:1024**4},{size:1280.0},{size:1.25},{size:1.15},
  {name:"name",path_display:false,path_lower:"/fallback"},[],false,"ok"
];
for(const entry of metadata){
  const scenario="raw:"+JSON.stringify(entry);
  await check(["put",local,"--path","folder/"],scenario);
  await check(["get","file"],scenario);
}
// Check conversion at the line that uses each field. Unused metadata and
// a broken fallback path must not interfere with an otherwise valid receipt.
for(const bad of [{toString:null},["nested",{toString:false}]]){
  for(const field of [{path_display:bad},{path_display:"",path_lower:bad},{path_lower:bad},
    {name:bad},{size:bad},{id:bad},{rev:bad},{content_hash:bad},{server_modified:bad},
    {server_modified:[...Array(10).fill("a"),bad]}]){
    const entry={...file,...field};
    const raw="raw:"+JSON.stringify(entry);
    await check(["get","file"],raw);
    await check(["put",local],raw);
    await check(["list"],"raw:"+JSON.stringify({entries:[file,entry,file]}));
    await check(["search","--query","test"],"raw:"+JSON.stringify({
      matches:[file,entry,file].map(metadata=>({metadata:{metadata}}))
    }));
  }
  for(const entry of [{path_display:bad},{path_lower:bad,path_display:""}]){
    const raw="raw:"+JSON.stringify(entry);
    // Even an affirmative response must never reach delete_v2 if the
    // confirmation prompt cannot be constructed.
    await check(["delete","path"],raw,"yes\n");
    await check(["download","file","--output",dest],raw,"",false,false,dest);
    const receipt="raw:"+JSON.stringify({metadata:entry,link:"https://example.test/temporary"});
    for(const args of [["move","from","to"],["copy","from","to"],["mkdir","path"],
      ["delete","path","--force"],["link","path","--temporary"]])await check(args,receipt);
  }
}
for(const entries of [metadata,[{server_modified:42}],[{server_modified:["a","b"]}],[{server_modified:"123456789💡"}]]){
  await check(["list"],"raw:"+JSON.stringify({entries}));
  await check(["search","--query","test"],"raw:"+JSON.stringify({matches:entries.map(metadata=>({metadata:{metadata}}))}));
}
for(const args of [["move","from","to"],["copy","from","to"],["delete","path","--force"],["mkdir","path"]]){
  for(const raw of ["","null","{}",'{"metadata":null}','{"metadata":{"path_lower":"/path"}}'])await check(args,"raw:"+raw);
}
await check(["download","file","--output",dest],"replace","",false,false,dest);
for(const scenario of ["cut-download:file","cut-download:folder","cut-download:file:chunked","cut-download:folder:chunked"]){
  await check(["download","file","--output",dest],scenario,"",false,false,dest);
  await check(["download","file","--output",dir+"/absent/file"],scenario);
}
for(const mode of ["cut:200","cut:409","cut:200:chunked"]){
  for(const args of [["get","file"],["put",local,"--path","file"],["initial"],["refresh"]])await check(args,mode);
}
for(const status of [301,302,303,307,308]){
  await check(["get","file"],"redirect-"+status);
  await check(["put",local,"--path","café/🌲"],"redirect-"+status);
  await check(["download","file","--output",dest],"redirect-download-"+status,"",false,false,dest);
  for(const operation of ["initial","refresh"])await check([operation],"redirect-token-"+status);
}
for(const mode of ["redirect-cross","redirect-error","redirect-loop","bom","error-bom"])await check(["get","file"],mode);
for(const operation of ["initial","refresh"])await check([operation],"bom");
for(const args of [["list"],["get","file"],["account"],["search","--query","test"]]){
  for(const raw of ["","null","not JSON","{","<html>"])await check(args,"raw:"+raw);
}
for(const body of [{},{entries:null,matches:null},{entries:3,matches:3},{entries:[null],matches:[null]}]){
  for(const args of [["list"],["search","--query","test"]])await check(args,"raw:"+JSON.stringify(body));
}
await check(["list"],"bad-page");
await check(["list"],"sizes");
await check(["list"],"missing-cursor");
await check(["account"],"sparse");
for(const bad of [{toString:null},["reader",{toString:false}]]){
  for(const field of [{name:{display_name:bad}},{email:bad},{account_type:{".tag":bad}},{country:bad},{account_id:bad}]){
    await check(["account"],"raw:"+JSON.stringify({name:{display_name:"Reader"},email:"user@example.org",...field}));
  }
}
for(const value of [false,null,0,42,["a","b"],{label:"demo"}]){
  await check(["account"],"raw:"+JSON.stringify({name:{display_name:value},country:value,account_type:{".tag":value},email:value,email_verified:value}));
}
await check(["put",local,"--path","folder/\ufeff"]);
await check(["authorize"]);
await check(["account"]);
for(const path of ["/","."," x/y/ ","id:x/","ns:123/","rev:x/","café/🌲","\ufeffroot/\ufeff","\u0085root\u0085"])await check(["get",path]);
await check(["get","Folder"],"folder");
await check(["list"]);
await check(["list","x","--recursive","--folders","--limit","1"]);
await check(["list","--limit","3000"],"repeat");
await check(["search","--query","test","--path","folder","--filename-only","--limit","1200"]);
for(const n of ["0","-1","no","1foo","1.2","\ufeff2","\u00852","9".repeat(80)]){
  await check(["list","--limit",n]);
  await check(["search","--query","test","--limit",n]);
}
await check(["download","/"]);
// A slash after an existing file must not turn it into a replacement target.
for(const output of [dir,local+"/",local+"/child",dir+"/absent/",dir+"/absent/file",dir+"/absent/../input"]){
  await check(["download","file","--output",output]);
  assert.deepEqual([...readFileSync(local)],[0,1,255,16]);
  assert(!existsSync(dir+"/absent"));
}
await check(["download","file"],"","",false,false,"fixture.bin");
await check(["download","file"],"named-replace","",false,false,"fixture.bin");
await check(["download","folder"],"folder","",false,false,"Folder.zip");
for(const scenario of ["","folder","deflate","zstd","download-error","sparse",'raw:{".tag":"folder"}'])await check(["download","café/🌲","--output",dest],scenario,"",false,false,dest);
await check(["put",local]);
await check(["put",local,"--path","folder/","--overwrite"],"minimal");
await check(["put",local,"--path","café/🌲"]);
for(const path of [dir,".","..",dir+"/.",dir+"/..",dir+"/missing/.."])await check(["put",path]);
for(const raw of ["","null","not JSON"])await check(["put",local],"raw:"+raw);
await check(["put",dir+"/missing"]);
for(const mb of [8,150]){
  truncateSync(local,mb*1024*1024+1);
  await check(["put",local,"--path","large","--overwrite"]);
  if(mb===150){
    await check(["put",local,"--path","large","--overwrite"],"extra");
    await check(["put",local,"--path","large","--overwrite"],"session-move");
    truncateSync(local,4);
  }
}
for(const args of [["move","from","to"],["copy","from","to"],["mkdir","path"],["delete","path","--force"],["link","path"],["put",local]]){
  await check(args);
  await check(args,"","",true);
  await check(args,"","",true,true);
}
for(const answer of ["yes\n","n\n"])for(const kind of ["folder",""])await check(["delete","path"],kind,answer);
await check(["link","file","--temporary"],"","",true);
for(const raw of ["","null","{}",'{"metadata":null}','{"metadata":{}}','{"link":"temp","metadata":{"path_display":12}}','{"url":null}']){
  await check(["link","file","--temporary"],"raw:"+raw);
  await check(["link","file"],"raw:"+raw);
}
for(const raw of ["","null","{}",'{"links":null}','{"links":[null]}','{"links":[{}]}','{"links":[{"url":"old"},{"url":"second"}]}']){
  await check(["link","file"],"existing:"+raw);
}
for(const scenario of ["existing","empty"])await check(["link","path"],scenario);
for(const scenario of ["400","401","403","404","429","500","err-path/not_found","err-malformed_path","err-conflict","err-no_write_permission","err-insufficient_space"])await check(["get","file"],scenario);
for(const appKey of [undefined,null,42," key ",["key"]]){
  await check(["refresh",JSON.stringify({...credentials,appKey,refreshToken:123})]);
}
for(const op of ["initial","refresh"])for(const scenario of ["","deep-grant","short","string","omitted","null","bad-life","missing","raw:null","invalid","400","401","403","429","500"])await check([op],scenario);
// A provider-supplied filename must not redirect a write to another file.
for(const link of [linkSync,symlinkSync]){
  mode="";
  const original=readFileSync(local);
  link(local,file.name);
  try{
    const {code,err}=await rust(["dropbox","download","file"]);
    assert.equal(code,0);
    assert.equal(err,"");
    assert.equal(calls.splice(0).length,2);
    assert.deepEqual(readFileSync(local),original);
    assert.deepEqual([...readFileSync(file.name)],[0,10,255,194,0]);
  }finally{unlinkSync(file.name)}
}
// Rust additionally protects file paths on redirected reads and refuses
// to forward file or OAuth bodies to a different origin.
for(const [scenario,args] of [
  ["redirect-cross-307",["dropbox","put",local]],
  ["redirect-cross-308",["refresh"]],
  ["redirect-cross-302",["dropbox","put",local]],
  ["echo",["dropbox","get","file"]]
] as const){
  mode=scenario;
  const {code,out,err}=await rust(args);
  assert.equal(code,0);
  assert.doesNotMatch(out+err,/fixture-bearer|fixture-refresh/);
  const trace=calls.splice(0);
  if(mode==="echo"){
    assert.match(err,/denied \[redacted\]/);
  }else if(mode==="redirect-cross-302"){
    assert.equal(err,"");
    assert.deepEqual(trace[1],["external","GET",null,null,0]);
    assert.deepEqual(trace[2].slice(1,4),["GET",null,null]);
  }else{
    assert.match(err,/NETWORK_ERROR/);
    assert.equal(trace.length,1);
  }
}
console.log("Dropbox foreign redirect, body replay and decoded token redaction guards passed");
broken.stop();server.stop(true);other.stop(true);
assert.equal(failures,0);
console.log("Matched "+count+" Dropbox operations, transfers and OAuth exchanges");
