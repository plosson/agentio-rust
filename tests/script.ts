import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {mkdtempSync,writeFileSync,readFileSync,mkdirSync,unlinkSync} from "node:fs";
import {drive} from "@googleapis/drive";
import {script} from "@googleapis/script";
import {redirect,compareGoogle} from "./google";

const driveApi=drive({version:"v3"}),api=script({version:"v1"});
const calls:unknown[]=[];
const files=[{name:"Code",type:"SERVER_JS",source:"function main() {}\n"},{name:"View",type:"HTML",source:"<b>ok</b>"},{name:"appsscript",type:"JSON",source:"{}"}];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=decodeURIComponent(u.pathname);
  const raw=await req.text(),body=raw?JSON.parse(raw):null;
  calls.push({path,method:req.method,query:Object.fromEntries(u.searchParams),body,auth:req.headers.get("authorization")});
  for(const [id,status] of [["missing",404],["locked",403],["expired",401],["limited",429],["failed",500]] as const){
    if(path.includes("/"+id))return Response.json({error:{message:"Fixture failure"}},{status});
  }
  if(req.method==="DELETE")return new Response(null,{status:204});
  if(path.endsWith("/files"))return Response.json({files:[{id:"work",parents:["sheet"],modifiedTime:"2025"},{id:"two",name:"Sample"}]});
  if(path.endsWith("/content"))return Response.json(body??{files:path.includes("/empty/")?[]:path.includes("/unsafe/")?[{name:"../outside",type:"SERVER_JS",source:""}]:files});
  if(path.endsWith("/empty"))return Response.json({scriptId:"empty"});
  return Response.json({scriptId:"work",title:"Utility",parentId:"sheet",createTime:"2025",updateTime:"2026",creator:{email:"fixture@example.org"},lastModifyUser:{email:"editor@example.org"}});
}});
const url=server.url.origin;
redirect(url,[driveApi.files,api.projects]);
mock.module("@googleapis/drive",()=>({drive:()=>driveApi}));
mock.module("@googleapis/script",()=>({script:()=>api}));
const {registerGScriptCommands}=await import("../../src/plugins/google/gscript/commands");
let count=0;
async function check(args:string[],options={}){
  await compareGoogle(registerGScriptCommands,["gscript",...args],url+"/v1/projects",calls,options);
  count++;
}
try{
  const dir=mkdtempSync("/tmp/script-"),clasp=dir+"/.clasp.json";
  for(const args of [
    ["list","--limit","100000000000000000000"],["list","--limit","\ufeff2items"],["list"],["list","--limit","200","--parent","sheet"],["create","--title","Demo"],["create","--title","Demo","--parent","sheet"],
    ["delete","work"],["delete","work","--force"],["delete","locked","--force"],
    ["get","work","Code.gs"],["get","work","View"],["get","work","Other"],["get","empty","Other"],
    ["put","work","View.gs","--source",""],["put","work","Other.html","--source","Hello"],["put","work","bad.json","--source","{}"]
  ])await check(args);
  for(const id of ["work","empty","locked","missing","failed","expired","limited"])await check(["metadata",id]);
  await check(["put","work","Extra"],{stdin:"  test\n"});
  for(const args of [["put","work","Code"],["put","work","Code","--source","x","--from","missing"],["push",dir],["push",dir,"--id","work"]])await check(args,{invalid:true});
  writeFileSync(clasp,"{}");
  await check(["push",dir],{invalid:true});
  writeFileSync(clasp,JSON.stringify({scriptId:"other"}));
  await check(["pull","work",dir],{invalid:true});
  await check(["pull","unsafe",dir,"--force"]);
  await check(["pull","work",dir,"--force"],{resetFiles(){
    for(const name of ["Code.gs","View.html","appsscript.json"])unlinkSync(dir+"/"+name);
    writeFileSync(clasp,JSON.stringify({scriptId:"other"}));
  }});
  assert.equal(readFileSync(clasp,"utf8"),JSON.stringify({scriptId:"work",rootDir:"."},null,2)+"\n");
  for(const [i,name] of ["Code.gs","View.html","appsscript.json"].entries())assert.equal(readFileSync(dir+"/"+name,"utf8"),files[i].source);
  await check(["pull","work",dir]);
  writeFileSync(dir+"/.ignored.gs","private");
  writeFileSync(dir+"/ignored.txt","notes");
  mkdirSync(dir+"/subdir.gs");
  await check(["push",dir]);
  await check(["push",dir,"--id","another"]);
  await check(["put","work","Code","--from",dir+"/Code.gs"]);
  for(const args of [["push",dir],["delete","work"],["create","--title","Demo"],["put","work","Code","--source","x"]])await check(args,{readOnly:true});
  console.log("Matched "+count+" Apps Script cases against Bun");
} finally{server.stop(true);}
