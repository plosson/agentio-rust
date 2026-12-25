import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/kite-service-");
const secret="kite-private-fixture";
const calls:unknown[]=[];
let mode="",cases=0,failures=0;
const comment={id:"co_1",author:{email:"reader@example.test"},body:"Hello",createdAt:"now",mentions:["someone"]};
const thread={id:"thr_1",comments:[comment],anchor:null,status:"open",mentions:comment.mentions};
const sharing={artifactId:"art_a",people:[{email:"a@example.test",pending:false}],domains:[{domain:"docs.test"}],isPublic:false};
const workspace={id:"ws_1",name:"Team",description:"Shared notes",count:2};
const document={id:"art_a",type:"markdown",version:2,title:"Title",url:"https://example.test/a/key",updatedAt:"today",content:"hello"};
const other=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  calls.push(["redirect",req.method,req.headers.has("authorization"),(await req.text()).length]);
  return Response.json({email:"reader@example.test"});
}});
const hub=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const {origin,pathname,search}=new URL(req.url);
  if(pathname==="/v1/profiles")return Response.json({profiles:[{service:"kite",name:"demo",hasCredentials:true,readOnly:false}]});
  if(pathname==="/v1/profiles/kite/demo/credentials")return Response.json({credentials:{baseUrl:origin,token:secret},readOnly:false});
  assert.equal(req.headers.get("authorization"),"Bearer "+secret);
  const raw=await req.text();
  calls.push([req.method,pathname+search,req.headers.get("accept"),req.headers.get("content-type"),raw]);
  if(mode==="cross")return new Response(null,{status:307,headers:{location:other.url.origin.replace("127.0.0.1","localhost")+"/other"}});
  if(mode==="moved"&&pathname!=="/redirected")return new Response(null,{status:307,headers:{location:"/redirected"}});
  if(mode==="redirect"&&pathname!=="/redirected")return new Response(null,{status:307,headers:{location:"/redirected"}});
  if(mode==="html")return new Response("<html>sign in</html>");
  if(mode==="bad-code")return Response.json({error:{code:"unauthenticated"}},{status:400});
  if(mode==="conflict")return Response.json({error:{details:{baseVersion:"2",currentVersion:"3"}}},{status:409});
  if(mode==="accepted")return Response.json(sharing,{status:202});
  if(mode==="denied")return Response.json({error:{message:"\ufeffArtifact "+secret+" refused\ufeff"}},{status:403});
  if(mode==="bom-error")return new Response("\ufeff"+JSON.stringify({error:{message:"Artifact missing"}}),{status:404});
  if(mode==="expired")return new Response(null,{status:401});
  if(mode==="moved")return Response.json(sharing);
  if(pathname==="/api/workspaces")return Response.json(req.method==="POST"?workspace:{workspaces:mode==="empty"?[]:[workspace,{...workspace,id:"Team",name:"Other"}]});
  if(pathname.startsWith("/api/artifacts/by-slug/")||pathname==="/api/artifacts/art_a"||pathname==="/api/artifacts/art_")return Response.json(document);
  const result=pathname==="/api/auth/me"||pathname==="/redirected"?{email:"reader@example.test"}:
    pathname.endsWith("/replies")?comment:pathname.endsWith("/status")?thread:
    pathname.endsWith("/comments")?(req.method==="GET"?{threads:[thread]}:thread):
    pathname.includes("/sharing")?sharing:{artifacts:[]};
  const status=pathname.endsWith("/people")&&req.method==="POST"?201:200;
  return new Response((mode==="bom"?"\ufeff":"")+JSON.stringify(result),{status,headers:{"content-type":"application/json"}});
}});
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"agio1."+Buffer.from(JSON.stringify({v:1,url:hub.url.origin,kid:"fixture"})).toString("base64url")+".demo",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
async function compare(args:string[],scenario=""){
  mode=scenario;
  async function run(cmd:string[]){
    calls.length=0;
    const p=Bun.spawn([...cmd,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
    const [code,out,err]=await Promise.all([p.exited,new Response(p.stdout).text(),new Response(p.stderr).text()]);
    assert(code!==null&&!out.includes(secret)&&!err.includes(secret));
    if(mode==="cross")assert.deepEqual(calls.at(-1),["redirect","GET",false,0]);
    return {code,out,err,calls:calls.slice()};
  }
  const expected=await run(["bun","../src/index.ts"]),actual=await run(["./target/release/agentio"]);
  cases++;
  try{assert.deepEqual(actual,expected)}
  catch(e){failures++;console.error(args.join(" "),mode,e.message.slice(0,600))}
}
try{
  for(const flags of [[],["--json"]]){
    for(const mode of ["","expired","bad-code","denied","bom","redirect","cross","html"])await compare(["status",...flags],mode);
    for(const mode of ["html","bom-error","denied","conflict"])await compare(["kite","list",...flags],mode);
    await compare(["kite","share","add","art_a","user@example.test",...flags],"moved");
    await compare(["kite","move","art_a","absent",...flags],"empty");
    for(const args of [["get","art_a"],["describe","art_a","--title","test"],["share","show","art_a"],["comments","add","art_a","--body","hi"]])
      await compare(["kite",...args,...flags],"html");
    for(const args of [
      ["workspaces","list"],["workspaces","create","Team","--description","Shared notes"],
      ["move","art_a"," Team "],["move","art_a","team"],["move","art_a"," "],["move","art_a"," Missing "],
      ["describe","bad"],["describe","bad","--title"," "],["describe","art_a","--title","Title"],
      ["get","art_"],["get","  wrong/link  "],["get","https://example.test/a/X'!()~?ref=123"],

      ["share","add","art_a","a@example.test"],["share","add","art_a","@docs.test"],
      ["share","remove","art_a","o'reilly@example.test"],["share","remove","art_a","@"],
      ["share","add","bad","  "],["share","add","art_a","@a@b"],
      ["share","expiry","art_a","12\ufeffhours"],["share","public","art_a"],["share","private","art_a"],
      ["comments","list","art_a","--since"," 2024-01-02 "],["comments","list","art_a","--since","2024-01-02T03:04"],
      ["comments","list","art_a","--since","Mon, 01 Jan 2024 00:00:00 GMT"],["comments","list","bad","--status","bad"],
      ["comments","add","art_a","--body","Hello","--element-id","block","--heading","intro","--snippet","some text"],
      ["comments","add","art_a","--body","\ufeff"],["comments","reply","thr_1","--body","Hello"],
      ["comments","resolve","thr_1"],["comments","reopen","thr_1"],["comments","resolve"," bad id "],
      ["share","show"," bad "],["share","show","\ufeffart_a\ufeff"]
    ])await compare(["kite",...args,...flags]);
    await compare(["kite","share","add","art_a","someone@example.test",...flags],"accepted");
  }
  mode="cross";
  calls.length=0;
  const blocked=Bun.spawn(["./target/release/agentio","kite","comments","add","art_a","--body","private"],{env,stderr:"pipe",timeout:10000});
  assert.equal(await blocked.exited,4);
  assert.equal(calls.length,1,"cross-origin writes must not be replayed");
  assert.equal(failures,0);
  console.log("Matched",cases,"Kite validation, transport, sharing and comment cases");
}finally{hub.stop(true);other.stop(true);rmSync(home,{recursive:true,force:true})}
