import {metadataResponse} from "./nested-json";
import {mock} from "bun:test";
import {tasks} from "@googleapis/tasks";
import {redirect,compareGoogle} from "./google";

const sdk=tasks({version:"v1"});
const calls:unknown[]=[];
const date="2026-03-26T14:30:00+01:00";
const task={
  id:"abc",title:"Book room",status:"completed",updated:date,due:date,completed:date,
  notes:"Things to check\n"+"📝".repeat(34),parent:"parent",webViewLink:"https://fixture.invalid/task"
};
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=u.pathname;
  const text=await req.text();
  const body=text?JSON.parse(text):null;
  calls.push({path,method:req.method,query:Object.fromEntries(u.searchParams),text,
    accept:req.headers.get("accept"),contentType:req.headers.get("content-type"),auth:req.headers.get("authorization")});
  const forward=path.match(/\/via(301|302|303|307|308)(?:\/|$)/);
  if(forward)return new Response(null,{status:Number(forward[1]),headers:{location:"/tasks/v1/lists/work/tasks/abc"}});
  if(path.includes("/unicode/tasks")){
    const row={...task,title:"Keep 📝 "+String.fromCharCode(0xd800)+" and "+String.fromCharCode(0xdc00),
      notes:"a".repeat(58)+String.fromCharCode(0xdc00)+"📫after\\ud800\0",links:"@extra@"};
    return metadataResponse(req.method==="GET"&&path.endsWith("/tasks")?{items:[row],nextPageToken:"continue"}:row);
  }
  if(path.includes("/grouped/tasks/"))return Response.json({...task,notes:[
    {summary:"One",steps:[1,{detail:"note"}]}, {summary:"Two",steps:[["a"],{}]}
  ]});
  if(path.includes("/textnotes/tasks/"))return Response.json({...task,notes:["a","b","c","d","e","f","g","h"]});
  if(path.includes("/scores/tasks/"))return Response.json({...task,notes:Array.from({length:16},(_,i)=>100+i)});
  if(path.includes("/manynotes/tasks/"))return Response.json({...task,notes:Array.from({length:11},(_,i)=>i)});
  if(path.includes("/structured/tasks/"))return Response.json({...task,notes:{summary:"Text",steps:["First","Next"],"note key":true}});
  if(path.includes("/steps/tasks/"))return Response.json({...task,notes:["one","two",null,42]});
  if(path.endsWith("/bulky/tasks"))return Response.json({items:Array.from({length:100},(_,i)=>({
    id:"task"+i,title:"Row "+i,notes:"\n"+"📝".repeat(80),links:Array(200).fill({type:"email",link:"https://example.org",description:"Extra"})
  }))});
  if(path.includes("/metadata/tasks")){
    const row={...task,...body,links:"@extra@"};
    if(req.method==="GET" && path.endsWith("/tasks"))return metadataResponse({items:[row,{id:"blank"}],nextPageToken:"more"});
    return metadataResponse(row);
  }
  if(path.endsWith("/badmeta/tasks"))return metadataResponse({items:[task,{extra:"@extra@"}]});
  if(path.endsWith("/@me/lists")){
    const unicode={id:"work",title:"Work\udfff",updated:date};
    if(u.searchParams.get("maxResults")==="18")return Response.json({items:[unicode]});
    if(body?.title==="Unicode")return Response.json(unicode);
    if(body?.title==="Metadata")return metadataResponse({id:"created",title:body.title,extra:"@extra@"});
    if(u.searchParams.get("maxResults")==="17")return metadataResponse({items:[{id:"work",title:"Work",updated:date,extra:"@extra@"}],nextPageToken:"more"});
  }
  const variants:Record<string,unknown>={
    arraynotes:{items:[{id:"a",notes:["x".repeat(65),"end"]},{id:"b",notes:Array.from({length:61},(_,i)=>i)}]},
    objectnotes:{items:[{id:"a",notes:{length:65}},{id:"b"}]},
    broken:{items:{}},nullrow:{items:[task,null]},nullbody:null,
    mixed:{items:[{id:2,title:17,status:true,notes:23}],nextPageToken:1},
    invaliddue:{items:[task,{id:"second",due:42}]},
    scalar:{id:5,title:17,status:true,updated:123,parent:9,due:123,completed:true,webViewLink:45,notes:99},
    preview:{items:[{id:"id",notes:"a".repeat(59)+"📝",status:""}]},
  };
  if(body?.title==="Null response")return Response.json(null);
  const key=path.split("/").find(k=>Object.hasOwn(variants,k));
  if(key)return Response.json(variants[key]);
  if(path.endsWith("/@me/lists")){
    const limit=u.searchParams.get("maxResults");
    if(limit==="14")return Response.json({items:[task,null]});
    if(limit==="15")return Response.json({items:{}});
    if(limit==="16")return Response.json({items:[{id:42,title:33,updated:true}],nextPageToken:1});
  }
  // Use the SDK defaults. The status on the wire controls automatic retries.
  const transient=path.match(/\/recover(408|429|503|403)(?:\/|$)/);
  if(transient && calls.length===1)return Response.json({error:{code:400,message:"temporary"}},{status:Number(transient[1])});
  for(const [id,code] of Object.entries({zero:0,grpc:5,large:700,stringcode:"404",nullcode:null,wrong:400})){
    if(path.endsWith("/"+id))return Response.json({error:{code,message:"Unknown task"}},{status:404});
  }
  if(path.includes("/gateway"))return new Response("Try later",{status:503});
  if(path.includes("/failure"))return Response.json({error:{errors:[{message:"first"},{message:"second"}]}},{status:400});
  if(path.endsWith("/noid/move")||body?.title==="No ID")return Response.json({id:null});
  if(path.endsWith("/@me/lists")&&u.searchParams.get("maxResults")==="13")return Response.json({items:[{id:"valid"},{}]});
  if(path.includes("/sparse/tasks"))return Response.json({items:[{title:"No ID",notes:"a".repeat(59)+"📝",status:""}]});
  if(path.endsWith("/noid"))return Response.json({title:"No ID"});
  if(path.includes("/missing"))return Response.json({error:{message:"not found"}},{status:404});
  if(path.includes("/blocked"))return Response.json({error:{message:"Tasks inaccessible"}},{status:403});
  if(req.method==="DELETE" || path.endsWith("/clear"))return new Response(null,{status:204});
  if(path.endsWith("/@me/lists")){
    if(body)return Response.json({id:"created",title:body.title});
    return Response.json({items:[{id:"work",title:"Work",updated:date},{id:"home",title:"Home"}],nextPageToken:"more"});
  }
  if(path.endsWith("/empty/tasks"))return Response.json({});
  if(path.endsWith("/tasks") && req.method==="GET")return Response.json({items:[task,{id:"blank",due:""}],nextPageToken:"more"});
  if(path.endsWith("/blank"))return Response.json({id:"blank"});
  return Response.json({...task,...body,parent:u.searchParams.get("parent")||task.parent});
}});
const url=server.url.origin;
redirect(url,[sdk.tasklists,sdk.tasks]);
mock.module("@googleapis/tasks",()=>({tasks:()=>sdk}));
const {registerGTasksCommands}=await import("../../src/plugins/google/gtasks/commands");
let count=0;
async function check(args:string[],options={}){
  await compareGoogle(registerGTasksCommands,["gtasks",...args],url+"/tasks/v1",calls,options);
  count++;
}
try{
  for(const args of [
    ["list","unicode"],["lists","--limit","18"],["lists","create","Unicode"],
    ["get","unicode","abc"],["update","unicode","abc","--notes","Changed"],["add","unicode","--title","New"],
    ["move","unicode","abc","--parent","parent"],["done","unicode","abc"],["undo","unicode","abc"],
    ["get","structured","abc"],["update","structured","abc","--title","Steps"],["get","steps","abc"],
    ["get","textnotes","abc"],["get","scores","abc"],
    ["get","grouped","abc"],["get","manynotes","abc"],["list","bulky","--limit","100"],
    ["list","metadata"],["list","badmeta"],["lists","--limit","17"],["lists","create","Metadata"],
    ["get","metadata","abc"],["add","metadata","--title","New"],["update","metadata","abc","--notes","","--due",""],
    ["move","metadata","abc","--previous","other"],["done","metadata","abc"],["undo","metadata","abc"],
  ])await check(args);
  for(const args of [["list","arraynotes"],["list","objectnotes"]])await check(args);
  for(const [list,id] of [["@default","abc"],["","abc"],["work",""],["work /?#%","task+雪/1"],["a%2Fb","a!*'()~"],["x:y"," x "]]){
    for(const args of [
      ["lists","delete",list],["list",list],["clear",list],["get",list,id],
      ["add",list,"--title","Nested","--parent",id,"--previous","a+b ?#&"],
      ["move",list,id,"--parent","parent /+","--previous","prev&?%"],
      ["update",list,id,"--title","Changed","--due","","--notes",""],
      ["done",list,id],["undo",list,id],["delete",list,id],
    ])await check(args);
  }
  for(const args of [
    ...["broken","nullrow","nullbody","mixed","invaliddue","preview"].map(id=>["list",id]),
    ...["14","15","16"].map(n=>["lists","--limit",n]),
    ...["get","done","undo"].flatMap(op=>["nullbody","scalar"].map(id=>[op,"work",id])),
    ["lists","create","Null response"],["update","work","nullbody","--status","completed"],
    ["add","nullbody","--title","test"],["move","work","nullbody","--parent","abc"],
    ...["a/b","a!*'()~","😅 @+#?","%2F"].map(id=>["get",id,id]),
  ])await check(args);
  for(const args of [
    ["lists","--limit","100000000000000000000"],["lists","--limit","\ufeff2items"],["lists"],["lists","--limit","3"],["lists","list","--limit","105"],
    ["lists","--limit","13"],["list","work"],["list","empty"],["list","@default","--show-hidden","--no-show-completed","--due-min",date,"--due-max",date],
    ["list","work","--limit","7x","--no-show-completed","--show-completed"],
    ["get","work","abc"],["get","work","blank"],
    ["get","work","missing"],["get","work","blocked"],["list","missing"],["list","blocked"],
  ])await check(args);
  for(const args of [
    ["lists","create","No ID"],["add","work","--title","No ID"],
    ["move","work","noid","--parent","team"],["update","work","noid","--title","New"],
    ["lists","create","New work"],["lists","delete","work"],
    ["add","work","--title","New","--due","2026-03-26","--notes","line","--parent","parent","--previous","a/b"],
    ["update","work","abc","--title","New","--status","needsAction","--notes","","--due",""],
    ["move","work","abc","--parent","team","--previous","before"],
    ["done","work","abc"],["undo","work","abc"],["clear","work"],["delete","work","abc"]
  ]){
    await check(args);
    await check(args,{readOnly:true});
  }
  for(const id of ["missing","blocked"]){
    for(const args of [
      ["lists","delete",id],["add",id,"--title","Test"],["clear",id],
      ["move","work",id,"--previous","before"],["delete","work",id],
      ["update","work",id,"--title","New"],["done","work",id],["undo","work",id]
    ])await check(args);
  }
  for(const id of ["zero","grpc","large","stringcode","nullcode","wrong"])await check(["get","work",id]);
  for(const status of [408,429,503,403]){
    const id="recover"+status;
    await check(["get","work",id]);
    await check(["delete","work",id]);
    await check(["add",id,"--title","Retry"]);
    await check(["update","work",id,"--title","Retry"]);
  }
  for(const status of [301,302,303,307,308]){
    const id="via"+status;
    await check(["get","work",id]);
    await check(["add",id,"--title","New 📝","--notes","line\nnext"]);
    await check(["update","work",id,"--due","","--status","completed"]);
    await check(["delete","work",id]);
  }
  await check(["move","work","abc","--previous","prev","--parent",""]);
  await check(["move","work","abc"],{invalid:true});
  await check(["update","work","abc","--status","started"],{invalid:true});
  const stdin="  notes from stdin\nline two\n";
  await check(["add","work","--title","Title","--due",date,"--notes",""],{stdin});
  await check(["update","work","abc"],{stdin});
  await check(["update","work","abc","--notes",""],{stdin});
  for(const args of [
    ["list","work","--limit","invalid"],["list","work","--limit","0"],
    ["list","work","--show-completed","--no-show-completed","--due-min","","--due-max",""],
    ["list","sparse"],["get","work","noid"],["lists","--limit","-5"],
    ["get","work/one","abc /?&%"],["list","list + ñ"],["get","work","gateway"],
    ["add","work","--title","Empty","--notes","","--due",""],
    ["add","work","--title","Child","--parent","parent 1","--previous","A+B","--due",date],
    ["update","work","abc","--status","","--title","","--due","2026-03-26"],
    ["update","work","abc","--due",date,"--status","completed"],
    ["update","work","abc","--due","","--title","Move"],["update","work","abc"],
    ["done","work","failure"],["delete","work","gateway"],
    ["complete","work","abc"],["uncomplete","work","abc"],
    ["move","work","abc","--parent","new/parent"],["move","work","abc","--previous","a b"],
  ])await check(args);
  for(const stdin of ["\ufeff  hello\nthere \ufeff","\u0085keep\u0085","  \n",new Uint8Array([32,97,255,98,32])]){
    await check(["add","work","--title","New"],{stdin});
    await check(["update","work","abc"],{stdin});
  }
  await check(["update","work","abc","--notes","explicit"],{stdin:"ignored"});
  await check(["move","work","abc","--parent","","--previous",""],{invalid:true});
  await check(["update","work","abc","--status","Completed"],{stdin:"body",invalid:true});
  console.log("Matched "+count+" Google Tasks cases against Bun");
} finally {server.stop(true);}
