import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
import {createHash} from "node:crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/mcp-management-");
let mode="",calls:unknown[]=[],count=0,failed=0,listed=false;
const digest=(v:unknown)=>createHash("sha256").update(JSON.stringify(v)).digest("hex");
const tool={name:"getNote",inputSchema:{type:"object"},annotations:{readOnlyHint:true}};
function entry(updated=false){
 if(mode.startsWith("existing-result:"))updated=true;
 const definition={v:1,url:endpoint,displayName:updated?"Changed":"Existing",
   catalog:{fetchedAt:"now",fromProfile:"one",hash:"fixture",tools:updated?[{...tool,slug:"get-note",access:"read"}]:[]}};
 return {kind:"mcp",hash:digest(definition),definition};
}
const hub=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const path=new URL(req.url).pathname;
 if(path==="/mcp"){
   const {method,id}=await req.json();
   calls.push(method);
   if(method==="tools/call"&&mode.startsWith("existing-result:"))
     return Response.json({jsonrpc:"2.0",id,result:JSON.parse(mode.slice("existing-result:".length))});
   if(method==="tools/list")listed=true;
   const result=method==="server/discover"?{serverInfo:{name:"Example"}}:{tools:[tool]};
   return Response.json({jsonrpc:"2.0",id,result});
 }
 calls.push(req.method+" "+path);
 const existing=mode.startsWith("existing");
 if(path==="/v1/profiles")return Response.json({
   profiles:existing?[{service:"custom",name:"one",hasCredentials:true}]:[],
   canManageProfiles:mode!=="denied",services:existing?[{kind:"mcp",id:"custom",hash:entry().hash}]:[]});
 if(path==="/v1/services/custom"){
   if(req.method==="GET"){
     if(mode==="existing-down"||mode==="lookup-error")return Response.json({error:"unavailable"},{status:503});
     if((mode==="existing-moved"&&listed)||(mode==="existing-token"&&calls.some(c=>String(c).endsWith("/credentials")))){
       const moved=entry(true);
       moved.definition.url=url+"/different";
       moved.hash=digest(moved.definition);
       return Response.json(moved);
     }
     if(mode==="existing-lookup-error"&&listed)return Response.json({error:"unavailable"},{status:503});
     if(existing)return Response.json(entry(listed&&mode==="existing-change"));
     return Response.json({code:"NOT_FOUND",error:"No service definition"},{status:404});
   }
   if(req.method==="DELETE"){
     if(mode==="existing-busy")return Response.json({code:"INVALID_PARAMS",error:"custom still has profiles",suggestion:"Remove them first: agentio custom profile remove --profile <name>"},{status:400});
     if(mode==="legacy")return Response.json({error:"Not found"},{status:404});
     if(mode==="missing")return Response.json({error:'No service definition "custom"'},{status:404});
     return new Response(null,{status:204});
   }
   if(req.method==="PUT"){
     const body=await req.json();
     const hash=digest(body.definition);
     delete body.definition.era.checkedAt;
     delete body.definition.catalog.fetchedAt;
     calls.push(body);
     if(mode==="conflict")return Response.json({code:"INVALID_PARAMS",error:"custom changed on the hub since it was read",suggestion:"Run the command again"},{status:400});
     return Response.json({kind:"mcp",hash});
   }
 }
 if(path.endsWith("/credentials")&&mode==="existing-token")return Response.json({credentials:{v:1,auth:"bearer",bearerToken:"sample",headers:{}},readOnly:false});
 if(path.endsWith("/credentials"))return Response.json({credentials:{v:1,auth:"none",headers:{}},readOnly:false});
 if(path.startsWith("/v1/profiles/custom/")&&req.method==="PUT"){
   calls.push(await req.json());
   return Response.json({ok:true});
 }
 return Response.json({error:"Not found"},{status:404});
}});
const url=hub.url.origin,endpoint=url+"/mcp";
const token="agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo";
async function run(args:string[],client:string){
 calls=[];listed=false;
 const command=client==="bun"?["bun","../src/index.ts"]:["./target/release/agentio"];
 const env={...process.env,HOME:home,AGENTIO_HOME:home+"/"+client+count,AGENTIO_TOKEN:token,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
 const proc=Bun.spawn([...command,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
 const [status,out,err]=await Promise.all([proc.exited,new Response(proc.stdout).text(),new Response(proc.stderr).text()]);
 assert(status!==null);
 return {status,out,err,calls};
}
async function check(...args:string[]){
 const expected=await run(args,"bun"),actual=await run(args,"rust");
 count++;
 if(mode==="existing-change"&&args[1]==="refresh"){
   assert.equal(expected.status,0);
   assert.deepEqual(JSON.parse(expected.out),{tools:1,added:[],removed:[],changed:[],held:[]});
 }
 if(mode==="lookup-error"||mode==="existing-lookup-error"){
   assert.equal(expected.status,5);
   assert(!actual.calls.includes("PUT /v1/services/custom"));
 }
 try{assert.deepEqual(actual,expected)}
 catch(e){failed++;console.error(mode,args.join(" "),String(e).slice(0,680))}
}
try{
 // A remote tool call rechecks the definition before connecting. Even if
 // rendering fails, the tool must run only once and no profile may change.
 for(const result of [
   {content:[{type:"text",text:"first"},null],structuredContent:{answer:1}},
   {content:[{type:"resource_link",uri:{toString:null}}],isError:true},
   {content:[{type:"resource",resource:{text:"test"}},{type:"text",text:"last"}]},
 ]){
   mode="existing-result:"+JSON.stringify(result);
   for(const flags of [[],["--json"],["--raw"]]){
     const args=["custom","get-note",...flags];
     const {calls:expectedCalls,...expected}=await run(args,"bun");
     const {calls:actualCalls,...actual}=await run(args,"rust");
     assert.deepEqual(actual,expected);
     const prefix=["GET /v1/profiles","GET /v1/services/custom","POST /v1/profiles/custom/one/credentials"];
     const rpc=["server/discover","tools/call"];
     assert.deepEqual(expectedCalls,[...prefix,...rpc]);
     assert.deepEqual(actualCalls,[...prefix,"GET /v1/services/custom",...rpc]);
     count++;
   }
 }
 for(mode of ["existing-busy","existing-gone","existing-down","missing","legacy","denied","ok"]){
   await check("mcp","remove","custom");
 }
 for(mode of ["ok","lookup-error","conflict","denied","existing","existing-down"]){
   await check("mcp","add","custom",endpoint,"--profile","one","--bearer","fixture","--read-only");
 }
 for(mode of ["existing","existing-change","existing-lookup-error"]){
   await check("custom","profile","add","--profile","second","--bearer","fixture");
   await check("custom","refresh","--json");
   await check("custom","profile","add","--profile","dev_~!()+é","--bearer","fixture");
 }
 mode="ok";
 await check("mcp","add","custom","bad-url","--header","bad");
 await check("mcp","add","custom","http://example.test/mcp","--header","bad");
 mode="existing-token";
 const changedBeforeConnect=await run(["custom","refresh","--json"],"rust");
 assert.notEqual(changedBeforeConnect.status,0);
 assert(!changedBeforeConnect.calls.includes("server/discover"));
 mode="existing-moved";
 const moved=await run(["custom","refresh","--json"],"rust");
 assert.notEqual(moved.status,0);
 assert(!moved.calls.includes("PUT /v1/services/custom"));
 assert.equal(failed,0);
 console.log(count+" remote MCP management comparisons passed");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
