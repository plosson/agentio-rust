import {nestedJson} from "./nested-json";
import {strict as assert} from "node:assert";
import {mock} from "bun:test";
import {mkdtempSync} from "node:fs";
import {drive} from "@googleapis/drive";
import {docs} from "@googleapis/docs";
import {checkDestinations,checkMedia,mediaFailure,redirect,compareGoogle,serviceError,serviceErrorIds,editorListReply,editorBatchReply,editorBatches} from "./google";

const driveApi=drive({version:"v3"}),docsApi=docs({version:"v1"});
const calls:unknown[]=[];
const sample="# Café — 日本語 🚀\n\n> « citation »\n";
const tab={tabProperties:{tabId:"main",title:"Work"},documentTab:{body:{content:[]}}};
const complex={tabs:[{...tab,childTabs:[{
  tabProperties:{tabId:"child",title:"More"},
  documentTab:{body:{content:[{suggestedInsertionIds:["x"]},{suggestedDeletionIds:["x"]},{suggestedTextStyleChanges:{y:{}}}]}}
}]}]};
let inspections=0,barrier=false;
function race(){
  return {started:0,ready:Promise.withResolvers<void>(),release:Promise.withResolvers<void>(),timedOut:false};
}
let round=race();
function verifyFailure(task:string){
  round.release.resolve();
  // Only the comments read returns 429. Its three retries must finish
  // before the blocked checks are released, without starting an upload.
  assert.equal(round.started,task==="comments"?6:3);
  assert(!round.timedOut,"failed update waited for the other checks");
  assert(!calls.some((r:any)=>r.path.startsWith("/upload/")),"unexpected media upload");
  round=race();
}
const brokenMedia=await mediaFailure(calls);
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=u.pathname;
  const text=await req.text();
  const type=req.headers.get("content-type")||"";
  let body:unknown;
  if(type.startsWith("multipart/related")){
    const boundary=type.split("boundary=")[1];
    const parts=text.split("--"+boundary).slice(1,3).map(p=>p.slice(p.indexOf("\r\n\r\n")+4,-2));
    body={meta:JSON.parse(parts[0]),markdown:parts[1]};
  }else if(type.startsWith("text/markdown")) body={markdown:text};
  else body=text?JSON.parse(text):null;
  calls.push({path,method:req.method,query:Object.fromEntries(u.searchParams),body,auth:req.headers.get("authorization")});
  const batchReply=editorBatchReply(path);
  if(batchReply)return batchReply;
  const failure=serviceError(path);
  if(failure)return failure;
  const racing=path.match(/\/race-(access|document|comments)(?:\/comments)?$/);
  if(racing && !path.startsWith("/upload/")){
    const current=round;
    const task=req.method==="PATCH"?"access":path.endsWith("/comments")?"comments":"document";
    if(++current.started===3)current.ready.resolve();
    const timeout=()=>Bun.sleep(racing[1]==="comments"?5000:1500).then(()=>false);
    if(!await Promise.race([current.ready.promise.then(()=>true),timeout()]))current.timedOut=true;
    if(task===racing[1]){
      const status=task==="document"?404:task==="comments"?429:403;
      return Response.json({error:{message:"First error"}},{status});
    }
    if(!await Promise.race([current.release.promise.then(()=>true),timeout()]))current.timedOut=true;
    return Response.json({error:{message:"Delayed failure"}},{status:400});
  }
  // Ensure the other checks have reached the server before returning an
  // error. The CLI may exit as soon as the first response fails.
  if((barrier||path.includes("/parallel")) && !path.startsWith("/upload/") && !u.searchParams.has("pageToken")){
    const group=Math.floor(inspections++/3);
    const deadline=Date.now()+2000;
    while(inspections<3*(group+1) && Date.now()<deadline)await Bun.sleep(5);
    if(inspections<3*(group+1))return new Response("Sequential inspection",{status:500});
    if(path.endsWith("/parallel-denied/comments"))return Response.json({error:{message:"Cannot inspect comments"}},{status:403});
  }
  if(path.endsWith("/missing"))return Response.json({error:{message:"not found"}},{status:404});
  if(path.endsWith("/nested-denial"))return new Response(
    '{"error":{"message":"denied","errors":[{"reason":"insufficientFilePermissions","extra":'+nestedJson+'}]}}',
    {status:403,headers:{"content-type":"application/json"}});
  if(path.endsWith("/old")||path.endsWith("/viewer")){
    const reason=path.endsWith("/old")?"appNotAuthorizedToFile":"insufficientFilePermissions";
    return Response.json({error:{message:"denied",errors:[{reason}]}},{status:403});
  }
  if(path.startsWith("/upload/")){
    const uploadError=serviceError(body.markdown);
    if(uploadError)return uploadError;
    if(body.markdown==="Typed")return Response.json({id:42,name:["New","Title"],webViewLink:123});
    if(body.markdown==="Fallback")return Response.json({id:7,name:0});
    if(body.markdown==="Null")return Response.json(null);
    if(body.markdown==="No ID")return Response.json({name:"Missing"});
    if(path.endsWith("/limited"))return Response.json({error:{message:"rate"}},{status:429});
    return Response.json({id:"work"});
  }
  if(path.endsWith("/failed/export"))return Response.json({error:{message:"Export failed"}},{status:500});
  if(/\/(cut|chunked|resume)\/export$/.test(path))return brokenMedia.redirect(path.split("/").at(-2)!);
  if(path.endsWith("/forward/export"))return new Response(null,{status:302,headers:{location:"/drive/v3/files/work/export"+u.search}});
  if(path.endsWith("/binary-md/export"))return new Response(sample,{headers:{"content-type":"application/octet-stream"}});
  if(path.endsWith("/object-md/export"))return Response.json({message:"unexpected response",info:{codes:[1,2]}});
  if(path.endsWith("/large-md/export"))return new Response(new Uint8Array(262144),{headers:{"content-type":"application/octet-stream"}});
  if(path.endsWith("/string-md/export"))return Response.json(sample);
  if(path.endsWith("/encoded/export"))return new Response(new Uint8Array([239,187,191,65,255,66,10]),{headers:{"content-type":"text/markdown"}});
  if(path.endsWith("/export") && u.searchParams.get("mimeType")?.includes("wordprocessingml"))return new Response(Uint8Array.from([80,75,3,4,0,255,1,13]));
  if(path.endsWith("/export"))return new Response(sample, {headers:{"content-type":"text/markdown"}});
  if(path.endsWith("/files")){
    const reply=editorListReply(u.searchParams.get("pageSize"));
    if(reply)return reply;
  }
  if(path.endsWith("/files") && u.searchParams.get("pageSize")==="13")return Response.json({files:[{id:"first"},{id:null}]});
  if(path.endsWith("/files"))return Response.json({files:[{id:"work",owners:[{emailAddress:"a@example.org"}]},{id:"two",name:"Sample",webViewLink:"https://fixture.invalid/docs",modifiedTime:"2026-03-26"}]});
  const deep="[".repeat(540)+'{"suggestedInsertionIds":["x","z"]}'+"]".repeat(540);
  const json=(raw:string)=>new Response(raw,{headers:{"content-type":"application/json"}});
  if(path.endsWith("/comments")){
    if(path.endsWith("/deepcomments/comments"))return json('{"metadata":'+deep+',"comments":[{"resolved":false}]}');
    if(path.endsWith("/widepage/comments"))return u.searchParams.has("pageToken")?
      Response.json({comments:[{}]}):json('{"size":1e400,"comments":[{"resolved":true}],"nextPageToken":"continue"}');
    if(path.endsWith("/rowmeta/comments"))return json('{"comments":[{"context":'+deep+',"resolved":true},{"resolved":false}]}');
    if(path.endsWith("/badflag/comments"))return json('{"comments":[{"resolved":'+deep+'}]}');
    if(path.endsWith("/cutpage/comments"))return json('{"comments":[');
    if(path.endsWith("/advancing/comments")){
      const index=calls.filter((r:any)=>r.path===path).length;
      return Response.json({comments:index===2?[]:[{resolved:index<3}],nextPageToken:index<3?"same +/=":null});
    }
    if(path.endsWith("/paged/comments"))return Response.json(u.searchParams.has("pageToken")?
      {comments:[{resolved:false}]}:{comments:[{resolved:true}],nextPageToken:42});
    if(path.endsWith("/lateerror/comments"))return Response.json(u.searchParams.has("pageToken")?
      {comments:{}}:{comments:[null],nextPageToken:"more"});
    if(path.endsWith("/textcomments/comments"))return Response.json({comments:"a😀"});
    if(path.endsWith("/nocomments/comments"))return Response.json(null);
    if(path.endsWith("/badcomments/comments"))return Response.json({comments:{}});
    if(path.endsWith("/nullcomment/comments"))return Response.json({comments:[null]});
    if(path.endsWith("/badpage/comments"))return Response.json(u.searchParams.has("pageToken")?
      {comments:{}}:{comments:[{resolved:true}],nextPageToken:"second"});
    if(path.endsWith("/closed/comments"))return Response.json({comments:[{resolved:1}]});
    if(path.includes("/complex/"))return Response.json(u.searchParams.has("pageToken")?{comments:[{}]}:{comments:[{resolved:true},{resolved:false}],nextPageToken:"more"});
    return Response.json({comments:[{resolved:true}]});
  }
  if(path.endsWith("/splitreply:batchUpdate"))return Response.json({replies:[{insertText:{text:"test\ud800",nul:"\0d800"}}]});
  if(path.endsWith("/nullreply:batchUpdate"))return Response.json(null);
  if(path.endsWith(":batchUpdate"))return Response.json({replies:[{}, {insertText:{}}]});
  if(path.endsWith("/wide"))return json('{"size":1e400,"tabs":'+JSON.stringify(complex.tabs)+'}');
  if(path.endsWith("/deepbody"))return json('{"tabs":[{"documentTab":{"content":'+deep+'},"childTabs":[{}]}]}');
  if(path.endsWith("/deepdoc"))return json('{"tabs":'+JSON.stringify(complex.tabs)+',"headers":'+deep+'}');
  if(path.endsWith("/deepselected"))return json('{"tabs":[{"tabProperties":{"tabId":"selected"},"documentTab":{"content":'+deep+',"10":false,"2":1e400,"note":"🌿"}}]}');
  if(path.endsWith("/typedtabs"))return Response.json({tabs:[
    {tabProperties:{tabId:12,title:["One","Two"]},childTabs:[{tabProperties:{tabId:false,title:0}}]},
    {tabProperties:{tabId:"missing",title:null}},{tabProperties:{tabId:"empty"},documentTab:null}
  ]});
  if(path.endsWith("/quoted"))return Response.json(JSON.stringify(complex));
  if(path.endsWith("/tree"))return json('{"tabs":['+'{"childTabs":['.repeat(300)+JSON.stringify(tab)+']}'.repeat(300)+']}');
  if(path.endsWith("/stringtabs"))return Response.json({tabs:"not an array"});
  if(path.endsWith("/plaintext"))return new Response(JSON.stringify(complex),{headers:{"content-type":"text/plain"}});
  if(path.endsWith("/deepclean"))return json('{"tabs":[],"headers":'+deep.replace("suggestedInsertionIds","content")+'}');
  if(path.endsWith("/cutdoc"))return json('{"tabs":[');
  if(path.endsWith("/textdoc"))return new Response("not a document");
  if(path.endsWith("/numbers"))return new Response('{"tabs":[{"tabProperties":{"tabId":"id"},"documentTab":{"width":1.0,"scale":1e-6,"offset":1e-7,"map":{"22":"a","3":"b"}}}]}',{headers:{"content-type":"application/json"}});
  if(path.endsWith("/early"))return Response.json({tabs:[tab,null]});
  if(path.endsWith("/nodoc"))return Response.json(null);
  if(path.endsWith("/badtabs"))return Response.json({tabs:{}});
  if(path.endsWith("/badchild"))return Response.json({tabs:[{...tab,childTabs:{}}]});
  if(path.endsWith("/nulltab"))return Response.json({tabs:[null]});
  if(path.endsWith("/complex"))return Response.json(complex);
  if(path.endsWith("/empty"))return Response.json({});
  return Response.json({tabs:[tab],suggestionsViewMode:"SUGGESTIONS_INLINE",suggestedDeletionIds:[]});
}});
const url=server.url.origin;
redirect(url,[driveApi.files,driveApi.comments,docsApi.documents]);
mock.module("@googleapis/drive",()=>({drive:()=>driveApi}));
mock.module("@googleapis/docs",()=>({docs:()=>docsApi}));
const {registerGDocsCommands}=await import("../../src/plugins/google/gdocs/commands");
let count=0;
async function check(args:string[],options={}){
  await compareGoogle(registerGDocsCommands,["gdocs",...args],url+"/v1/documents",calls,options);
  count++;
}
try{
  for(const id of ["deepdoc","wide","deepbody","typedtabs","quoted","cutdoc","textdoc","plaintext","stringtabs","tree"]){
    await check(["tabs",id]);
    await check(["structure",id,"--all-tabs"]);
    await check(["structure",id,"--tab","unknown"]);
  }
  for(const [id,key] of [["deepdoc","child"],["wide","child"],["deepselected","selected"],
      ["typedtabs","missing"],["typedtabs","empty"],["typedtabs","12"],["tree","main"]]){
    await check(["structure",id,"--tab",key]);
  }
  for(const id of ["wide","deepcomments","widepage","rowmeta","deepdoc","deepbody","deepclean"]){
    await check(["update",id,"--content","New"]);
    assert.equal(calls.some((r:any)=>r.path.startsWith("/upload/")),id==="deepclean");
    await check(["update",id,"--content","New","--force"]);
    assert(calls.some((r:any)=>r.path.startsWith("/upload/")));
  }
  // A malformed inspection must not authorize the media upload. The
  // metadata-only access probe can complete before the failed read.
  for(const id of ["cutpage","cutdoc","textdoc","badflag"]){
    calls.length=0;
    barrier=true;
    const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","google::comparison::fixture","--ignored","--nocapture"],{
      env:{...process.env,GOOGLE_CASE:JSON.stringify(["gdocs","update",id,"--content","New"]),GOOGLE_FIXTURE:url+"/v1/documents"},
      stdout:"pipe",stderr:"pipe",stdin:"ignore"
    });
    const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
    barrier=false;
    assert.equal(code,0,err);
    assert.match(out,/API_ERROR: Failed to inspect document before update: Could not decode/);
    assert.equal(calls.length,3);
    assert(!calls.some((r:any)=>r.path.startsWith("/upload/")));
    await check(["update",id,"--content","New","--force"]);
  }
  await checkDestinations(check,["get","work"]);
  for(const format of ["markdown","docx"])await checkMedia(check,calls,id=>["get",id,"--format",format]);
  const md=mkdtempSync("/tmp/markdown-")+"/report.md";
  for(const id of ["string-md","binary-md","object-md","large-md"]) {
    await check(["get",id,"--output",md]);
    await check(["get",id]);
  }
  for(const markdown of ["Typed","Fallback","Null",...serviceErrorIds]){
    await check(["create","--title","New","--content",markdown]);
    await check(["update","work","--content",markdown,"--force"]);
  }
  for(const id of ["advancing","paged","lateerror","textcomments"]){
    barrier=true;
    await check(["update",id,"--content","New"]);
    barrier=false;
    assert(!calls.some((r:any)=>r.path.startsWith("/upload/")));
  }
  await check(["batch","work","--requests-json",'[{"insertText":{"text":"a\\ud800b\\udfff\\u0000d800🌱"}}]']);
  for(const id of Object.keys(editorBatches))await check(["batch",id,"--requests-json","[{}]"]);
  for(const size of ["14","15","16","17","18"])await check(["list","--limit",size]);
  for(const id of ["extrabatch","deepreplies","splitreply"])await check(["batch",id,"--requests-json","[{}]"]);
  for(const id of serviceErrorIds)await check(["tabs",id]);
  for(const task of ["access","document","comments"]){
    await check(["update","race-"+task,"--content","New"],{resetFiles:()=>verifyFailure(task)});
    verifyFailure(task);
  }
  for(const file of ["badcomments","badpage","nullcomment","badtabs","badchild","nulltab","nodoc","nocomments"]){
    barrier=true;
    await check(["update",file,"--content","New"]);
    barrier=false;
    assert(!calls.some((r:any)=>r.path.startsWith("/upload/")));
    if(["badtabs","badchild","nulltab"].includes(file)){
      await check(["tabs",file]);
      await check(["structure",file,"--tab","missing"]);
    }
  }
  await check(["update","closed","--content","New"]);
  const dir=mkdtempSync("/tmp/google-docs-");
  await Bun.write(dir+"/body.md",sample);
  for(const id of ["https://docs.google.com/document/d/work/edit","https://docs.google.com/spreadsheets/d/work/edit","https://drive.google.com/open?id=work","opaque:doc"]){
    await check(["tabs",id]);
    await check(["batch",id,"--requests-json","[{}]"]);
    await check(["update",id,"--content","New","--force"]);
  }
  await check(["create","--title","New","--content","Body","--folder","https://drive.google.com/drive/folders/folder"]);
  await Bun.write(dir+"/requests.json","[{}]");
  await Bun.write(dir+"/empty.md","");
  await Bun.write(dir+"/bad.md",new Uint8Array([65,255,66]));
  for(const args of [
    ["get","forward"],["get","failed"],["get","failed","--format","docx","--output",dir+"/failed.docx"],
    ["get","encoded","--output",dir+"/encoded.md"],["get","encoded"],
    ["get","work","--output",dir],["get","work","--format","docx","--output",dir+"/absent/file"],
    ["get","work","--format","DOCX","--output",dir+"/document.docx"],
    ["get","work","--output",dir+"/document.md"],
    ["update","work","--file",dir+"/body.md"],
    ["update","work","--file",dir+"/bad.md"],
    ["update","parallel","--content","New"],
    ["update","parallel-denied","--content","New"],
    ["update","work","--file",dir+"/empty.md","--force"],
    ["batch","nullreply","--requests-json","[{}]"],
    ["batch","work","--file",dir+"/requests.json"],
    ["list","--query","name contains 'office'","--limit","101"],
    ["tabs","complex"],["tabs","empty"],["get","work"],
    ["structure","numbers","--all-tabs"],["structure","numbers","--tab","id"],
    ["structure","early","--tab","main"],["structure","early","--all-tabs"],
    ["structure","work"],["structure","complex","--all-tabs"],
    ["structure","complex","--tab","child"],["structure","complex","--tab","missing"],["structure","empty","--tab","missing"],
    ["batch","work","--requests-json",'[{"insertText":{"text":"Hello"}}]'],
    ["create","--title","Demo","--content","No ID"],["list","--limit","13"],
    ["update","work","--content","No ID","--force"],
    ["create","--title","New","--content",sample,"--folder","parent"],
    ["update","complex","--content","New"],
    ["update","complex","--content","New","--force"],
    ["update","work","--content",sample,"--title","Renamed"],
    ["update","https://docs.google.com/document/d/work/edit?tab=t.0","--content",sample],
    ["update","work","--content","","--force"],
    ["update","work","--content","☕","--title",""],
    ...["viewer","old","nested-denial","missing","limited"].map(id=>["update",id,"--content","New","--force"]),
  ])await check(args);
  for(const args of [
    ["update","work","--content","\ufeff "],
    ["update","work","--file",dir+"/absent.md"],
    ["batch","work","--file",dir+"/absent.json"],
    ["create","--title","Empty"],["update","work","--force"],["update","work","--content","   "],
    ["update","work","--content","new","--file","not-read"],["get","work","--format","docx"],
    ["get","work","--format","pdf"],["structure","work","--tab","main","--all-tabs"],
    ["batch","work"],["batch","work","--requests-json","[]"],["batch","work","--requests-json","{}"]
  ])await check(args,{invalid:true});
  await check(["update","work"],{stdin:"\ufeff "+sample});
  await check(["update","work"],{stdin:sample});
  await check(["update","work","--content","New","--force"],{readOnly:true});
  await check(["create","--title","Test","--content","Test"],{readOnly:true});
  await check(["batch","work","--requests-json","[{}]"],{readOnly:true});
  console.log("Matched "+count+" Google Docs cases against Bun");
} finally {brokenMedia.stop();server.stop(true);}
