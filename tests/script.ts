import {nestedMetadata} from "./nested-json";
import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {statSync,chmodSync,mkdtempSync,writeFileSync,readFileSync,mkdirSync,unlinkSync,symlinkSync,existsSync} from "node:fs";
import {drive} from "@googleapis/drive";
import {script} from "@googleapis/script";
import {redirect,compareGoogle,serviceError,serviceErrorIds} from "./google";

const driveApi=drive({version:"v3"}),api=script({version:"v1"});
const calls:unknown[]=[];
const files=[{name:"Code",type:"SERVER_JS",source:"function main() {}\n"},{name:"View",type:"HTML",source:"<b>ok</b>"},{name:"appsscript",type:"JSON",source:"{}"}];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=decodeURIComponent(u.pathname);
  const raw=await req.text(),body=raw?JSON.parse(raw):null;
  calls.push({path,encodedPath:u.pathname,method:req.method,query:Object.fromEntries(u.searchParams),raw,auth:req.headers.get("authorization")});
  const failure=serviceError(path);
  if(failure)return failure;
  for(const [id,status] of [["missing",404],["locked",403],["expired",401],["limited",429],["failed",500]] as const){
    if(path.includes("/"+id))return Response.json({error:{message:"Fixture failure"}},{status});
  }
  if(req.method==="DELETE")return new Response(null,{status:204});
  const malformed:Record<string,unknown>={nullbody:null,badfiles:{files:{}},nullrow:{files:[files[0],null]}};
  if(path.endsWith("/files")){
    const id=Object.keys(malformed).find(id=>u.searchParams.get("q")?.includes("'"+id+"'"));
    if(id)return Response.json(id==="nullrow"?{files:[{id:"first"},null]}:malformed[id]);
  }
  for(const [id,payload] of Object.entries(malformed)){
    if(path.endsWith("/"+id+"/content")||path.endsWith("/write-"+id+"/content")&&body)return Response.json(payload);
  }
  if(path.endsWith("/typed")||body?.title==="Typed")return Response.json({scriptId:42,title:["Script",7],parentId:123,createTime:true,updateTime:1234,creator:{email:123},lastModifyUser:{email:["editor"]}});
  if(path.endsWith("/untitled")||body?.title==="Untitled")return Response.json({scriptId:"fallback",name:"Unexpected",title:null});
  if(path.endsWith("/files")&&u.searchParams.get("q")?.includes("'typed'"))return Response.json({files:[
    {id:42,name:["Project","A"],parents:[123],modifiedTime:7},{id:"two",title:"Unexpected",parents:"folder"},{id:3,name:true,parents:{"0":"sheet"}}
  ]});
  if(path.endsWith("/retry/content")&&req.method==="PUT"&&calls.filter((c:any)=>c.method==="PUT").length===1)return Response.json({error:{message:"Busy"}},{status:503});
  if(path.endsWith("/nullbody")||body?.title==="Null project")return Response.json(null);
  if(path.endsWith("/unusual/content"))return Response.json(body??{files:[{name:23,type:true,source:7},{name:"Code",type:"SERVER_JS",source:"old"}]});
  if(path.endsWith("/falsey/content"))return Response.json(body??{files:[{name:"Code",type:"",source:false}]});
  if(path.endsWith("/badsource/content"))return Response.json({files:[{name:"Code",source:123}]});
  if(path.endsWith("/extra/content"))return Response.json(body??{files:[{...files[0],lastModifyUser:{email:"person@example.org"}},{name:"Unknown",type:"OTHER",source:"keep"}]});
  if(path.endsWith("/files") && u.searchParams.get("pageSize")==="13")return Response.json({files:[{id:"first"},{id:null}]});
  if(path.endsWith("/files"))return Response.json({files:[{id:"work",parents:["sheet"],modifiedTime:"2025"},{id:"two",name:"Sample"}]});
  if(path.endsWith("/nested/content"))return Response.json({files:[{name:"lib/Utils",type:"SERVER_JS",source:"// helper"}]});
  if(path.endsWith("/duplicates/content"))return Response.json(body??{files:[files[0],{...files[0],type:"HTML"}]});
  if(path.endsWith("/defaults/content"))return Response.json({files:[{name:"Code"},{}]});
  if(path.endsWith("/content"))return Response.json(body??{files:path.includes("/empty/")?[]:path.includes("/unsafe/")?[{name:"../outside",type:"SERVER_JS",source:""}]:files});
  if(path.endsWith("/noid")||body?.title==="No ID")return Response.json({title:"Missing"});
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
  await check(["list","--parent","typed"]);
  for(const id of ["typed","untitled"]){
    await check(["metadata",id]);
    await check(["delete",id]);
    await check(["create","--title",id==="typed"?"Typed":"Untitled"]);
  }
  for(const file of ["Code.gs/.","src/Code.gs/","View.html/.","View.html/..","Code.gs//","Code.gs/./","Code.gs.","Code.GS","Code.other","Code","src/.gs",".gs",".html","..html","...","pkg/Code.gs","lib/X.HTML","appsscript.json/.","src/appsscript.json","Code.json"]){
    await check(["get","work",file]);
    await check(["put","work",file,"--source","changed"]);
  }
  for(const id of ["a+b/c%2F#?","script:demo","https://script.google.com/d/work/edit","é雪","A!*'()~"]){
    await check(["put",id,"Code","--source","replacement"]);
    await check(["delete",id,"--force"]);
  }
  await check(["put","retry","Code","--source","same snapshot"]);
  for(const id of serviceErrorIds)await check(["metadata",id]);
  const dir=mkdtempSync("/tmp/script-"),clasp=dir+"/.clasp.json";
  writeFileSync(clasp,"null");
  await check(["pull","work",dir],{invalid:true});
  await check(["push",dir],{invalid:true});
  assert.equal(readFileSync(clasp,"utf8"),"null");
  unlinkSync(clasp);
  await check(["get","badsource","Code"]);
  await check(["get","falsey","Code"]);
  await check(["put","falsey","New","--source","extra"]);
  const badsource=mkdtempSync("/tmp/script-source-");
  await check(["pull","badsource",badsource]);
  assert(!existsSync(badsource+"/Code.gs")&&!existsSync(badsource+"/.clasp.json"));
  for(const id of ["nullbody","badfiles","nullrow"]){
    await check(["list","--parent",id]);
    await check(["get",id,"Code"]);
    await check(["put",id,"Code","--source","new"]);
    await check(["put","write-"+id,"Code","--source","new"]);
    const dest=mkdtempSync("/tmp/script-pull-");
    writeFileSync(dest+"/Code.gs","original");
    writeFileSync(dest+"/.clasp.json",JSON.stringify({scriptId:"old"}));
    const unchanged=()=>{
      assert.equal(readFileSync(dest+"/Code.gs","utf8"),"original");
      assert.deepEqual(JSON.parse(readFileSync(dest+"/.clasp.json","utf8")),{scriptId:"old"});
    };
    await check(["pull",id,dest,"--force"],{resetFiles:unchanged});
    unchanged();
  }
  for(const args of [
    ["list","--parent","book:1"],["list","--parent","https://docs.google.com/spreadsheets/d/book/edit"],
    ["metadata","nullbody"],["delete","nullbody"],["create","--title","Null project"],
    ["put","extra","Code","--source","new"],["put","unusual","Code","--source","new"],["get","unusual","Other"],
    ["list","--limit","100000000000000000000"],["list","--limit","\ufeff2items"],["list"],["list","--limit","200","--parent","sheet"],["create","--title","Demo"],["create","--title","Demo","--parent","sheet"],
    ["list","--parent",""],["list","--limit","-3"],
    ["list","--limit","13"],["metadata","noid"],["delete","noid"],["create","--title","No ID"],
    ["metadata","script:demo"],["metadata","https://script.google.com/d/work/edit"],
    ["delete","work"],["delete","work","--force"],["delete","locked","--force"],
    ["get","work","Code.gs"],["get","work","View"],["get","work","Other"],["get","empty","Other"],
    ["get","work","src/Code"],["get","work","src/Code.gs"],["get","defaults","Code"],
    ["put","duplicates","Code","--source","same"],["put","defaults","View","--source","new"],
    ["put","work","src/Feature","--source","hello"],["put","work","Page.HTML","--source","html"],
    ["put","work","View.gs","--source",""],["put","work","Other.html","--source","Hello"],["put","work","bad.json","--source","{}"]
  ])await check(args);
  for(const id of ["work","empty","locked","missing","failed","expired","limited"])await check(["metadata",id]);
  await check(["put","work","Extra"],{stdin:"  test\n"});
  for(const args of [["put","work","Code"],["put","work","Code","--source","x","--from","missing"],["push",dir],["push",dir,"--id","work"]])await check(args,{invalid:true});
  await check(["put","work","Extra"],{stdin:"\ufeff  hello \ufeff"});
  writeFileSync(dir+"/invalid.txt",new Uint8Array([0x61,0xff,0x62]));
  await check(["put","work","Extra","--from",dir+"/invalid.txt"]);
  for(const args of [
    ["put","work","Extra","--from",dir+"/missing"],["put","work","Extra","--from",dir],
    ["push",dir+"/missing","--id","work"],["push",dir+"/invalid.txt","--id","work"],
    ["pull","work",dir+"/invalid.txt"]
  ])await check(args,{invalid:true});
  writeFileSync(clasp,"{");
  await check(["push",dir],{invalid:true});
  await check(["pull","work",dir],{invalid:true});
  writeFileSync(clasp,"{}");
  await check(["push",dir],{invalid:true});
  writeFileSync(clasp,JSON.stringify({scriptId:"other"}));
  await check(["pull","work",dir],{invalid:true});
  await check(["pull","unsafe",dir,"--force"]);
  const projectFiles=["Code.gs","View.html","appsscript.json",".clasp.json"];
  const projectModes=()=>projectFiles.map(name=>statSync(dir+"/"+name).mode&0o777);
  const seedProject=()=>{
    writeFileSync(clasp,JSON.stringify({scriptId:"other"}));
    chmodSync(clasp,0o600);
    writeFileSync(dir+"/Code.gs","previous");
    chmodSync(dir+"/Code.gs",0o640);
  };
  seedProject();
  let expectedModes:number[]=[];
  await check(["pull","work",dir,"--force"],{resetFiles(){
    expectedModes=projectModes();
    for(const name of projectFiles)unlinkSync(dir+"/"+name);
    seedProject();
  }});
  assert.deepEqual(projectModes(),expectedModes);
  assert.equal(readFileSync(clasp,"utf8"),JSON.stringify({scriptId:"work",rootDir:"."},null,2)+"\n");
  for(const [i,name] of ["Code.gs","View.html","appsscript.json"].entries())assert.equal(readFileSync(dir+"/"+name,"utf8"),files[i].source);
  await check(["pull","work",dir+"/unused/.."]);
  assert(!existsSync(dir+"/unused"));
  await check(["pull","work",dir]);
  const nested=mkdtempSync("/tmp/nested-");
  await check(["pull","nested",nested]);
  assert(!existsSync(nested+"/.clasp.json"));
  mkdirSync(nested+"/lib");
  await check(["pull","nested",nested],{resetFiles(){
    unlinkSync(nested+"/lib/Utils.gs");unlinkSync(nested+"/.clasp.json");
  }});
  assert.equal(readFileSync(nested+"/lib/Utils.gs","utf8"),"// helper");
  writeFileSync(dir+"/.ignored.gs","private");
  writeFileSync(dir+"/ignored.txt","notes");
  mkdirSync(dir+"/subdir.gs");
  writeFileSync(clasp,JSON.stringify({scriptId:"work",rootDir:".",extra:nestedMetadata}));
  await check(["push",dir]);
  await check(["pull","work",dir],{resetFiles(){
    writeFileSync(clasp,JSON.stringify({scriptId:"work",rootDir:".",extra:nestedMetadata}));
  }});
  for(const id of ["write-nullbody","write-badfiles","write-nullrow"])await check(["push",dir,"--id",id]);
  writeFileSync(dir+"/Extra.GS",new Uint8Array([0x41,0xff,0x42]));
  writeFileSync(dir+"/Page.Html","html");
  symlinkSync("Code.gs",dir+"/Alias.gs");
  await check(["push",dir,"--id","another"]);
  symlinkSync("missing",dir+"/Missing.gs");
  await check(["push",dir],{invalid:true});
  unlinkSync(dir+"/Missing.gs");
  await check(["put","work","Code","--from",dir+"/Code.gs"]);
  for(const args of [["push",dir],["delete","work"],["create","--title","Demo"],["put","work","Code","--source","x"]])await check(args,{readOnly:true});
  console.log("Matched "+count+" Apps Script cases against Bun");
} finally{server.stop(true);}
