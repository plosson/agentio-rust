import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {existsSync} from "node:fs";
import {HttpMcpTransport,listAllTools,McpAuthRequired} from "../../src/plugins/mcp/transport";
assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
const requests:any[]=[];
let scenario="", sessions=0, pages=0, count=0, failures=0;
let foreignCalls=0;
const foreign=Bun.serve({hostname:"127.0.0.1",port:0,fetch(){
  foreignCalls++;
  return new Response(null,{status:204});
}});
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const raw=await req.text(),{id,method,params}=raw?JSON.parse(raw):{method:"close"};
  const url=new URL(req.url);
  const headers=["accept","content-type","authorization","mcp-method","mcp-name","mcp-session-id","mcp-protocol-version","x-fixture"].map(k=>req.headers.get(k));
  requests.push([req.method,url.pathname+url.search,method,headers,raw]);
  const reply=(result:any,headers={})=>Response.json({jsonrpc:"2.0",id,result},{headers});
  const error=(code:any,message:any,status=200,data?:any)=>Response.json({jsonrpc:"2.0",id,error:{code,message,data}},{status});
  const [stage,action]=scenario.split("/");
  if(method==="close"&&stage==="foreign")return new Response(null,{status:Number(action),headers:{location:foreign.url.origin}});
  if(stage==="close"&&url.pathname==="/other")return new Response(null,{status:204});
  if(stage===method.replace("/","-")||stage==="retry"&&method==="initialize"&&sessions===1){
    if(action?.startsWith("sse-")){
      const headers={"content-type":"text/event-stream; charset=utf-8",...(method==="initialize"?{"mcp-session-id":"stream-session"}:{})};
      const progress='data: {"method":"notifications/progress","params":{"step":1}}\r\n\r\n';
      const valid='data: {"id":'+id+',\r\ndata: "result":{"value":"ok"}}';
      const payload:Record<string,string>={
        "sse-null":"data: null\n\n"+valid,
        "sse-no-reply":'data: {"id":'+id+'}\n\n',
        "sse-error":'data: {"id":'+id+',"error":{"code":-32602,"message":"invalid"}}\n\n',
        "sse-other":'data: {"id":"'+id+'","result":false}\n\ndata: []\n\ndata: invalid\n\n'+valid,
        "sse-done":valid+"\n\n"+progress,
        "sse-progress":'data: {"method":"notifications/progress"}\n\n'+valid,
      };
      // Keep-alive comments can exceed the size of one JSON-RPC response.
      if(action==="sse-long"){
        const comment=":"+"x".repeat(8192)+"\n\n";
        return new Response(comment.repeat(2050)+progress+valid,{headers});
      }
      return new Response("\ufeff"+progress+payload[action],{headers});
    }
    if(action==="invalid")return new Response("<html>");
    if(action==="reject")return error(-32602,"rejected",400);
    if(action==="rpc")return error(-32601,"missing");
    if(action==="blank")return new Response(null,{status:204});
    if(action==="null-envelope")return Response.json(null);
    if(action==="null")return Response.json({jsonrpc:"2.0",id,result:null});
    if(action==="both")return Response.json({jsonrpc:"2.0",id,result:{},error:{code:-32602,message:"invalid"}});
    if(action==="empty")return Response.json({jsonrpc:"2.0",id});
    if(action==="no-location")return new Response(null,{status:302});
    if(Number(action))return new Response(null,{status:Number(action),headers:{location:"/other"}});
  }
  if(method==="close")return new Response(null,{status:204});
  if(method==="server/discover"){
    if(scenario==="fallback")return error(-32601,"legacy",400);
    if(scenario.startsWith("negotiate")&&id===1)return error(Number(scenario.slice(9)),"change",400,{supported:["2026-03-01"]});
    if(scenario==="fallback-plain")return new Response("no",{status:404});
    if(scenario==="empty-versions")return reply({supportedVersions:[]});
    return reply({supportedVersions:["2026-07-28","2026-03-01"]});
  }
  if(method==="initialize"){
    sessions++;
    const session=scenario==="missing-session"?{}:{"mcp-session-id":scenario==="empty-session"?"":"session-"+sessions};
    return reply({protocolVersion:"2025-03-26"},session);
  }
  if(method==="notifications/initialized")return new Response(null,{status:202});
  if(method==="tools/list"){
    pages++;
    if(scenario==="wrong-tools")return reply({tools:{}});
    if(scenario==="stale-list"&&pages===2)return new Response(null,{status:404});
    const nextCursor=pages===1?(scenario==="numeric-cursor"?42:"next"):undefined;
    return reply({tools:[{name:"page-"+pages}],nextCursor,...pages===1?{ttlMs:42}:{}});
  }
  if(["empty-session","missing-session","expired"].includes(scenario)&&sessions===1||stage==="retry")return new Response(null,{status:404});
  if(scenario==="false-error")return Response.json({id,result:{},error:false});
  if(scenario==="decimal-code")return new Response('{"error":{"code":-32000.0,"message":"invalid"}}');
  if(scenario==="numeric-code")return new Response('{"error":{"code":-32602.0,"message":"invalid"}}');
  if(scenario==="string-code")return error("-32602","wrong type");
  if(scenario==="missing-error")return error(undefined,undefined);
  if(scenario==="object-error")return error(-32602,{details:"not text"});
  return reply({content:[{type:"text",text:"success"}]});
}});
// A syntactically valid reply can arrive before the HTTP body is complete.
const broken=await interruptedProvider(async req=>{
  const raw=await req.text();
  const {id,method}=JSON.parse(raw);
  requests.push([method,raw]);
  const [stage,format,framing]=scenario.split("/");
  const complete=stage!==method.replace("/","-");
  const reply=JSON.stringify({jsonrpc:"2.0",id,result:{value:"done"}});
  const data=format==="stream"
    ? new Response('data: {"method":"notifications/progress","params":{"step":1}}\n\ndata: '+reply+'\n\n',{headers:{"content-type":"text/event-stream"}})
    : new Response(reply,{headers:{"content-type":"application/json"}});
  return {status:200,data,complete,chunked:!complete&&framing==="chunked"};
});
const reset=Bun.listen({hostname:"127.0.0.1",port:0,socket:{data(socket){socket.end()}}});
const refused=Bun.serve({hostname:"127.0.0.1",port:0,fetch(){return new Response(null)}});
const closed=refused.url.origin;
refused.stop(true);
async function reference(test:any){
  const {era,credentials:c}=test;
  const t=new HttpMcpTransport({url:test.url,era:era.kind,protocolVersion:era.protocolVersion,
    headers:c.headers,token:()=>c.accessToken});
  try{
    await t.connect();
    let result;
    if(test.list){
      const {tools,ttlMs}=await listAllTools(t);
      result={tools,ttl:ttlMs??null};
    }else result=await t.request("tools/call",{name:"example",arguments:{q:"value"}},"example");
    return {result:result??null,version:t.protocolVersion,modern:t.era==="modern"};
  }catch(e){
    const code=e.code==="ECONNRESET"?"UNKNOWN_ERROR":e instanceof McpAuthRequired?(e.status===403?"PERMISSION_DENIED":"AUTH_EXPIRED"):e.code??"UNKNOWN_ERROR";
    return {code,message:e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")};
  }finally{await t.close()}
}
async function check(mode:string,kind="modern",headers={},list=false,path="/mcp"){
  // For a cross-origin redirect Rust should emit only the ordinary close
  // request. Compare against the reference's non-redirected trace.
  scenario=mode.startsWith("foreign/")?"success":mode;sessions=pages=0;
  const origin=mode.endsWith("/cut")||mode.endsWith("/chunked")?broken.origin:mode==="refused"?closed:mode==="reset"?"http://127.0.0.1:"+reset.port:server.url.origin;
  const test={url:origin+path,list,era:{kind,protocolVersion:kind==="legacy"?"2025-11-25":"2026-03-01"},
    credentials:{auth:"oauth",accessToken:"fixture-token",headers:{"X-Fixture":"demo",...headers}}};
  const log=console.error;
  let progress="",expected;
  try{
    console.error=(...args)=>{progress+=args.map(String).join(" ")+"\n"};
    expected=await reference(test);
  }finally{console.error=log}
  const trace=requests.splice(0);
  scenario=mode;
  sessions=pages=0;
  const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","mcp::transport::fixture","--ignored","--nocapture"],{
    env:{...process.env,MCP_TEST_CASE:JSON.stringify(test)},stdout:"pipe",stderr:"pipe",timeout:10000});
  const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert.equal(status,0,err);
  const result=JSON.parse(out.split("OUTPUT ")[1].split("\n")[0]);
  const actual=requests.splice(0);
  assert(!JSON.stringify(result).includes("fixture-token"));
  try{
    assert.equal(err,progress);
    assert.deepEqual(result,expected);
    assert.deepEqual(actual,trace);
  }catch(e){
    failures++;
    console.error(kind,mode,JSON.stringify(headers),e.message.slice(0,420));
  }
  count++;
}
try{
  for(const stage of ["server-discover","tools-call"])
    for(const format of ["json","stream"])
      for(const framing of ["cut","chunked"])await check([stage,format,framing].join("/"));
  for(const kind of ["modern","legacy"]){
    for(const stage of ["tools-call","tools-list",kind==="modern"?"server-discover":"initialize"]){
      for(const action of ["null","no-reply","error","other","done","progress"])
        await check(stage+"/sse-"+action,kind,{},stage==="tools-list");
    }
    await check("tools-call/sse-long",kind);
    for(const mode of ["success","refused","reset","tools-call/empty","tools-call/null-envelope","tools-call/invalid","tools-call/blank","tools-call/reject","tools-call/rpc","tools-call/no-location","numeric-code","decimal-code","false-error","string-code","object-error","missing-error"])await check(mode,kind);
    for(const status of [301,302,303,307,308,400,401,403,404,429,503])await check("tools-call/"+status,kind);
    for(const stage of kind==="modern"?["server-discover"]:["initialize","notifications-initialized"]){
      for(const action of ["empty","both","null","null-envelope","301","307","401","403","404","503","reject","rpc","blank","invalid"])await check(stage+"/"+action,kind);
    }
    for(const h of [{"Accept":"application/json"},{"Content-Type":"application/custom"},{"Authorization":"previous"},{"Mcp-Method":"custom","Mcp-Name":"custom","MCP-Protocol-Version":"old"},{"Mcp-Session-Id":"custom"}])await check("headers",kind,h);
    for(const mode of ["list","numeric-cursor","stale-list","tools-list/null","tools-list/empty","tools-list/null-envelope","wrong-tools"])await check(mode,kind,{},true);
    for(const path of ["/path?q=1#fragment","/test space/é","/path/../mcp"])await check("path",kind,{},false,path);
  }
  for(const status of [301,302,303,307,308])await check("close/"+status,"legacy");
  for(const status of [303,307])await check("close/"+status,"legacy",{"Content-Type":"application/custom"});
  for(const status of [303,307])await check("foreign/"+status,"legacy");
  assert.equal(foreignCalls,0);
  for(const mode of ["expired","empty-session","missing-session","retry/403","retry/rpc","retry/invalid"])await check(mode,"legacy");
  for(const mode of ["negotiate-32020","negotiate-32021","negotiate-32022","empty-versions","fallback","fallback-plain"])await check(mode);
  assert.equal(failures,0);
  console.log("Matched",count,"MCP transport cases including headers, redirects, failures, retries and cleanup");
}finally{broken.stop();foreign.stop(true);server.stop(true);reset.stop(true)}
