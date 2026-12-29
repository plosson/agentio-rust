import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, rmSync, readFileSync, writeFileSync } from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/kite-service-");
const secret="kite-private-fixture";
const calls:[string,string,...unknown[]][]=[];
let mode="",cases=0,failures=0;
const comment={id:"co_1",author:{email:"reader@example.test"},body:"Hello",createdAt:"now",mentions:["someone"]};
const thread={id:"thr_1",comments:[comment],anchor:null,status:"open",mentions:comment.mentions};
const sharing={artifactId:"art_a",people:[{email:"a@example.test",pending:false}],domains:[{domain:"docs.test"}],isPublic:false};
const workspace={id:"ws_1",name:"Team",description:"Shared notes",count:2};
const document={id:"art_a",type:"markdown",version:2,title:"Title",url:"https://example.test/a/key",updatedAt:"today",content:"hello"};
let library:((path:string)=>Promise<Response>)|undefined;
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
  if(library)return library(pathname);
  if(mode.startsWith("social-")){
    const key=mode.slice("social-".length);
    if(key==="missing")return Response.json({});
    if(key==="threads")return Response.json({threads:42});
    if(key==="comment")return Response.json({threads:[{...thread,comments:[null]}]});
    if(key==="comments")return Response.json({threads:[{...thread,comments:{}}]});
    if(key==="empty")return Response.json({threads:[{id:"thread"}]});
    if(key==="deleted")return Response.json({threads:[{...thread,anchor:{snippet:"one\ufeff  two"},comments:[{...comment,author:null}]}]});
    if(key==="recent")return Response.json({viewers:[],totals:{},recent:{}});
    if(key==="viewer")return Response.json({viewers:[{}],totals:{}});
    if(key==="person")return Response.json({...sharing,people:[null]});
    if(key==="domain")return Response.json({...sharing,domains:[null]});
    return Response.json({...sharing,[key]:false});
  }
  if(mode.startsWith("history-")){
    const counts={views:2,uniqueViewers:1,agentFetches:3};
    const totals={documents:1,opened:1,neverOpened:0,notOpenedSinceLatestVersion:0,views:2};
    const row={...document,artifactId:"art_a",...counts,lastViewedAt:"today",openedSinceLatestVersion:true};
    const entry={version:1,kind:"published",title:"Old",type:"canvas",bytes:85,createdAt:"yesterday",isCurrent:false,views:{views:1,ownerViews:1,otherViews:0}};
    const viewer={kind:"user",email:"reader@example.test"};
    if(mode==="history-old")return Response.json({type:"canvas",version:2});
    if(mode==="history-absent")return new Response(null,{status:405});
    if(mode==="history-missing")return Response.json({error:{message:"Artifact not found"}},{status:404});
    if(pathname==="/api/views")return Response.json({retentionDays:30,totals,artifacts:[row]});
    if(pathname.endsWith("/views"))return Response.json({...row,retentionDays:30,lastViewedVersion:2,totals:mode==="history-bad"?null:counts,
      viewers:[{viewer,isOwner:true,access:"owner",views:2,lastViewedAt:"today",lastVersion:2}],
      recent:[{viewer:{kind:"anonymous",id:"reader"},access:"public",viewedAt:"today",client:"web",version:2}]});
    if(pathname.endsWith("/versions"))return Response.json({artifactId:document.id,url:document.url,currentVersion:2,retentionDays:30,
      versions:[mode==="history-bad"?{...entry,views:null}:entry]});
    if(pathname.endsWith("/versions/1"))return Response.json({...document,version:1,type:"canvas",isCurrent:false,currentVersion:2,
      content:mode==="history-edges"?'{"edges":[{"id":"e1"}]}':mode==="history-bad"?"{":mode==="history-invalid"?'{"nodes":false}':'{"nodes":[],"edges":[]}'});
    if(req.method==="PUT"&&mode==="history-conflict")return Response.json({error:{code:"version_conflict"}},{status:409});
    return Response.json({...document,type:"canvas",version:3});
  }
  if(mode==="no-name")return Response.json({workspaces:[{id:"ws_1"}]});
  if(mode==="no-id")return Response.json({workspaces:[{name:"Team"}]});
  if(mode==="null-id")return Response.json({workspaces:[{id:null,name:"Team"}]});
  if(mode==="numeric-name")return Response.json({workspaces:[{id:"ws_1",name:9}]});
  if(mode==="partial")return Response.json({workspaces:[{id:"ws_1",name:"Team"},{id:"ws_2",name:null,count:null}],artifacts:[{id:"art_a",type:"markdown"}]});
  if(mode==="null-workspace")return Response.json({workspaces:[null]});
  if(mode==="bad-workspaces")return Response.json({workspaces:{}});
  if(mode==="bad-documents")return Response.json({artifacts:"oops"});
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
    // Hold each request until its sibling arrives. A failing request
    // must also terminate the command without waiting for the other.
    const both=Promise.withResolvers<void>(),release=Promise.withResolvers<void>();
    const file=args.includes("--out")?args[args.indexOf("--out")+1]:undefined;
    if(file)writeFileSync(file,"original");
    let timedOut=false,timer:ReturnType<typeof setTimeout>|undefined;
    const libraryMode=mode.startsWith("library-");
    if(libraryMode)library=async path=>{
      if(calls.length===1)timer=setTimeout(()=>{timedOut=true;both.resolve();release.resolve()},2500);
      if(calls.length===2)both.resolve();
      await both.promise;
      const docs=path==="/api/artifacts";
      const first=mode.endsWith("docs")===docs;
      if(mode.includes("fail")&&first)return Response.json({error:{message:"Artifact "+secret+" refused"}},{status:403});
      if(!first){
        if(mode.includes("fail"))await release.promise;
        else await Bun.sleep(70);
      }
      if(mode==="library-invalid")return Response.json(docs?{artifacts:{}}:{workspaces:[]});
      if(mode==="library-partial")return Response.json(docs?{artifacts:[
        {id:"art_a",workspaceId:"ws_1",version:2},
        {...document,workspaceId:"unknown"},
        {...document,workspaceId:"ws_2",description:"",summary:"",summaryVersion:2},
      ]}:{workspaces:[workspace,{...workspace,name:"Renamed"},{id:"ws_2",name:null}]});
      return Response.json(docs?{artifacts:[
        {...document,workspaceId:"ws_1",summary:"Line one\nLine two",summaryVersion:1},
        {...document,id:"art_b",workspaceId:null},
        {...document,id:"art_c",workspaceId:"unlisted",summaryVersion:2,summary:"Current"}
      ]}:{workspaces:[workspace]});
    };
    const p=Bun.spawn([...cmd,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
    const [code,out,err]=await Promise.all([p.exited,new Response(p.stdout).text(),new Response(p.stderr).text()]);
    clearTimeout(timer);
    release.resolve();
    library=undefined;
    if(libraryMode){
      calls.sort((a,b)=>a[1].localeCompare(b[1]));
      assert.deepEqual(calls.map(c=>c[1]),["/api/artifacts","/api/workspaces"]);
    }
    assert(code!==null&&!out.includes(secret)&&!err.includes(secret));
    if(mode==="cross")assert.deepEqual(calls.at(-1),["redirect","GET",false,0]);
    const saved=file?readFileSync(file,"utf8"):null;
    if(file&&code!==0)assert.equal(saved,"original");
    if(mode==="history-old")assert(calls.every(c=>c[0]==="GET"));
    return {code,out,err,calls:calls.slice(),timedOut,saved};
  }
  const expected=await run(["bun","../src/index.ts"]),actual=await run(["./target/release/agentio"]);
  if(args[1]==="delete" || (args[1]==="versions" && args[2]==="list" && scenario==="history-ok") ||
    (args[1]==="canvas" && args[2]==="versions" && args[3]!=="get")){
    assert.equal(expected.code,0,expected.err);
    const operation=args[1]==="delete"
      ? ["DELETE","/api/artifacts/art_a?confirm=true"]
      : ["GET","/api/artifacts/art_a/versions"];
    assert.deepEqual(expected.calls.map(c=>c.slice(0,2)),[operation]);
  }
  if(scenario.startsWith("library-"))assert.equal(expected.timedOut,false,scenario);
  if(scenario==="no-id"||scenario==="null-id"){
    assert.equal(expected.code,0,expected.err);
    assert.equal(expected.calls[1][4],scenario==="no-id"?"{}":'{"workspaceId":null}');
  }
  cases++;
  try{assert.deepEqual(actual,expected)}
  catch(e){failures++;console.error(args.join(" "),mode,e.message.slice(0,600))}
}
try{
  for(const flags of [[],["--json"]]){
    for(const mode of ["no-id","null-id"])await compare(["kite","move","art_a","team",...flags],mode);
    await compare(["kite","move","art_a","ws_1",...flags],"no-name");
    await compare(["kite","delete","art_a","--confirm",...flags]);
    await compare(["kite","canvas","versions","art_a",...flags],"history-ok");
    await compare(["kite","canvas","versions","list","art_a",...flags],"history-ok");
    for(const scenario of ["history-edges","history-old","history-bad","history-invalid"]){
      await compare(["kite","canvas","versions","get","art_a","1","--out",home+"/old.canvas",...flags],scenario);
    }
    for(const scenario of ["history-ok","history-old"]){
      await compare(["kite","versions","get","art_a","1","--out",home+"/old.txt",...flags],scenario);
    }
    for(const slug of ["views","versions","canvas"])await compare(["kite","get",slug,...flags],"history-absent");
    for(const shape of ["missing","people","domains","person","domain"])await compare(["kite","share","show","art_a",...flags],"social-"+shape);
    for(const shape of ["threads","comment","comments","empty","deleted"])await compare(["kite","comments","list","art_a",...flags],"social-"+shape);
    for(const shape of ["viewer","recent"])await compare(["kite","views","art_a",...flags],"social-"+shape);
    for(const args of [["versions","art_a"],["versions","list","art_a"],["versions","get","art_a","1"],["views"],["views","art_a"],["canvas","versions","get","art_a","1"],["canvas","restore","art_a","1"]]){
      for(const scenario of ["history-ok","history-old","history-absent","history-missing"])await compare(["kite",...args,...flags],scenario);
    }
    for(const args of [["views","art_a"],["versions","art_a"],["canvas","versions","get","art_a","1"]])await compare(["kite",...args,...flags],"history-bad");
    await compare(["kite","canvas","versions","get","art_a","1",...flags],"history-invalid");
    await compare(["kite","canvas","restore","art_a","1","--base-version","7",...flags],"history-conflict");
    for(const mode of ["library-docs","library-ws","library-fail-docs","library-fail-ws","library-invalid","library-partial"])await compare(["kite","organize",...flags],mode);
    for(const mode of ["no-name","numeric-name"])await compare(["kite","move","art_a","other",...flags],mode);
    for(const args of [["list"],["workspaces","list"],["move","art_a","other"]])await compare(["kite",...args,...flags],"partial");
    await compare(["kite","workspaces","create","Name","--description","notes",...flags],"html");
    for(const mode of ["null-workspace","bad-workspaces"])await compare(["kite","workspaces","list",...flags],mode);
    await compare(["kite","list",...flags],"bad-documents");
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
  console.log("Matched",cases,"Kite library, history, sharing, comments and transport cases");
}finally{hub.stop(true);other.stop(true);rmSync(home,{recursive:true,force:true})}
