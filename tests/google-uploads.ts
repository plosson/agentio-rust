import {strict as assert} from "node:assert";
import {mkdtempSync,rmSync,writeFileSync} from "node:fs";
import {mock} from "bun:test";
import {drive} from "@googleapis/drive";
import {chat} from "@googleapis/chat";
import {metadataResponse} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {redirect,compareGoogle} from "./google";

const home=mkdtempSync("/tmp/google-uploads-");
process.env.AGENTIO_HOME=home;
const file=home+"/sample.txt";
writeFileSync(file,"test file body");
const receipt={id:"doc",attachmentDataRef:{attachmentUploadToken:"fixture"}};
const calls:{path:string,method:string,auth:boolean,file:boolean}[]=[];
let mode="";
function record(req:Request,body=""){
  const path=new URL(req.url).pathname;
  calls.push({path,method:req.method,auth:req.headers.has("authorization"),file:body.includes("test file body")});
  return path;
}
// Both the success and error replies contain a plausible receipt. The client
// must wait for the full body before acting on either one.
const broken=await interruptedProvider(async req=>{
  const path=record(req);
  if(path==="/drive/v3/files/doc"&&!mode.startsWith("probe"))return {status:200,data:{id:"doc"},complete:true};
  if(path==="/v1/spaces/team")return {status:200,data:{name:"spaces/team"},complete:true};
  return {status:mode.startsWith("fail")?403:200,data:receipt,chunked:mode.endsWith("chunked")};
});
const other=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  record(req,await req.text());
  return Response.json(receipt);
}});
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=record(req,await req.text());
  if(path==="/drive/v3/files/doc")return Response.json({id:"doc"});
  if(path==="/v1/spaces/team")return Response.json({name:"spaces/team"});
  if(path.startsWith("/upload/")){
    if(mode==="metadata")return metadataResponse({...receipt,name:"Budget",mimeType:"text/plain",webViewLink:"https://example.org/doc",extra:"@extra@"});
    if(mode==="missing")return metadataResponse({extra:"@extra@"});
    if(mode==="cross")return Response.redirect(other.url.origin+"/receipt",303);
    return Response.redirect(server.url.origin+"/receipt",Number(mode));
  }
  if(path==="/receipt")return Response.json(receipt);
  if(path.endsWith("/permissions"))return Response.json({id:"perm",type:"anyone",role:"reader"});
  if(path.endsWith("/messages"))return Response.json({name:"spaces/team/messages/m1",text:"sent"});
  return new Response(null,{status:404});
}});
const makeDrive=drive,makeChat=chat;
let origin="";
mock.module("@googleapis/drive",()=>({drive:()=>{
  const api=makeDrive({version:"v3"});
  redirect(origin,[api.files,api.permissions]);
  return api;
}}));
mock.module("@googleapis/chat",()=>({chat:()=>{
  const api=makeChat({version:"v1"});
  redirect(origin,[api.media,api.spaces,api.spaces.messages]);
  return api;
}}));
const {registerGDriveCommands}=await import("../../src/plugins/google/gdrive/commands");
const {registerGDocsCommands}=await import("../../src/plugins/google/gdocs/commands");
const {registerGChatCommands}=await import("../../src/plugins/google/gchat/commands");
let count=0;
try{
  for(mode of ["301","302","303","307","308","cross","cut","cut-chunked","fail","fail-chunked"]){
    origin=/^(cut|fail)/.test(mode)?broken.origin:server.url.origin;
    for(const args of [
      ["create","--title","New"],
      ["update","doc","--force"],
      ["update","doc","--force","--title","Revised"]
    ]){
      const update=args[0]==="update";
      await compareGoogle(registerGDocsCommands,["gdocs",...args,"--content","test file body"],origin+"/v1/documents",calls);
      if(update)assert.deepEqual(calls.shift(),{path:"/drive/v3/files/doc",method:"PATCH",auth:true,file:false});
      const success=mode==="303"||mode==="cross";
      assert.equal(calls.length,success?2:1,mode);
      assert.equal(calls[0].method,update?"PATCH":"POST");
      assert.equal(calls[0].path,update?"/upload/drive/v3/files/doc":"/upload/drive/v3/files");
      if(success){
        assert(calls[0].file);
        assert.deepEqual(calls[1],{path:"/receipt",method:"GET",auth:mode!=="cross",file:false});
      }
      count++;
    }
    for(const drive of [true,false]){
      const args=drive?["gdrive","put",file,"--public"]:["gchat","send","--space","team","--attachment",file];
      await compareGoogle(drive?registerGDriveCommands:registerGChatCommands,args,origin+(drive?"/drive/v3":"/v1"),calls);
      if(!drive)assert.equal(calls.shift()?.path,"/v1/spaces/team");
      const success=mode==="303"||mode==="cross";
      assert.equal(calls.length,success?3:1,mode);
      assert.equal(calls[0].method,"POST");
      assert(calls[0].path.startsWith("/upload/"));
      if(success){
        assert(calls[0].file);
        assert.deepEqual(calls[1],{path:"/receipt",method:"GET",auth:mode!=="cross",file:false});
        assert(calls[2].path.endsWith(drive?"/permissions":"/messages"));
      }
      count++;
    }
  }
  // Only a complete receipt containing the operation's required fields
  // may trigger a permission change or a Chat message.
  origin=server.url.origin;
  for(mode of ["metadata","missing"]){
    for(const args of [["create","--title","New"],["update","doc","--force"],["update","doc","--force","--title","Changed"]]){
      await compareGoogle(registerGDocsCommands,["gdocs",...args,"--content","test file body"],origin+"/v1/documents",calls);
      assert.equal(calls.length,args[0]==="update"?2:1);
      count++;
    }
    await compareGoogle(registerGDriveCommands,["gdrive","put",file,"--public"],origin+"/drive/v3",calls);
    assert.equal(calls.some(c=>c.path.endsWith("/permissions")),mode==="metadata");
    await compareGoogle(registerGChatCommands,["gchat","send","--space","team","--attachment",file],origin+"/v1",calls);
    assert.equal(calls.some(c=>c.path.endsWith("/messages")),mode==="metadata");
    count+=2;
  }
  // Force bypasses document-loss checks but never the write access probe.
  origin=broken.origin;
  for(mode of ["probe","probe-chunked"]){
    await compareGoogle(registerGDocsCommands,["gdocs","update","doc","--force","--content","replacement"],origin+"/v1/documents",calls);
    assert.deepEqual(calls,[{path:"/drive/v3/files/doc",method:"PATCH",auth:true,file:false}]);
    count++;
  }
  // Bun's directory read error is emitted asynchronously by its stream.
  // Verify Rust fails locally without starting an upload or permission change.
  calls.length=0;
  const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","google::comparison::fixture","--ignored","--nocapture"],{
    env:{...process.env,GOOGLE_CASE:JSON.stringify(["gdrive","put",home,"--public"]),
      GOOGLE_FIXTURE:server.url.origin+"/drive/v3",GOOGLE_ACCESS:"full"},
    stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:5000
  });
  const result=await new Response(child.stdout).text();
  assert.equal(await child.exited,0);
  assert.match(result,/Failed to upload file: EISDIR: illegal operation on a directory, read/);
  assert.equal(calls.length,0);
  console.log("Matched",count,"Docs, Drive and Chat upload redirects and interrupted replies");
}finally{
  server.stop(true);other.stop(true);broken.stop();rmSync(home,{recursive:true,force:true});
}
