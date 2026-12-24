import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {mkdtempSync,readFileSync,readdirSync,unlinkSync} from "node:fs";
import {gmail} from "@googleapis/gmail";
import {redirect,compareGoogle} from "./google";

const api=gmail({version:"v1"}).users;
const calls:unknown[]=[];
const encoded=(s:string)=>Buffer.from(s).toString("base64url");
const headers=Object.entries({From:"Ada",To:"one@example.org,two@example.org",Cc:"Bob,   Pat",Subject:"First",Date:"Today"}).map(([name,value])=>({name,value}));
headers.push({name:"SUBJECT",value:"Revised"},{name:"subject",value:""});
const part=(mimeType:string,data:string)=>({mimeType,body:{data:encoded(data)}});
const file=(filename:string,attachmentId:string,size=2048)=>({filename,body:{attachmentId,size}});
const files=[file("../Résumé.pdf","a"),file("_RÉSUMÉ.PDF","b",1234567),file("...","c",1),file("ab\t  c\\d.txt","d"),file("z".repeat(130)+".html","e"),file("skip",""),file("none","no-data")];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=decodeURIComponent(u.pathname);
  const raw=await req.text(),body=raw?JSON.parse(raw):null;
  calls.push({path,method:req.method,query:[...u.searchParams].sort(),body,auth:req.headers.get("authorization")});
  if(path.includes("/missing")||path.includes("/locked")||u.searchParams.get("q")==="bad")
    return Response.json({error:{message:"Fixture failure"}},{status:path.includes("/missing")?404:403});
  if(path.endsWith("/messages")){
    if(u.searchParams.get("q")==="empty")return Response.json({});
    if(u.searchParams.has("pageToken"))return Response.json({messages:[{id:"empty",threadId:"second"}]});
    return Response.json({resultSizeEstimate:15,messages:[{id:"ignored"},{id:"one",threadId:"first",snippet:"omit"}],nextPageToken:"next"});
  }
  if(path.includes("/attachments/")){
    if(path.endsWith("/no-data"))return Response.json({});
    return Response.json({data:Buffer.from([0,255,1,path.charCodeAt(path.length-1)]).toString("base64url")});
  }
  if(req.method==="DELETE")return new Response(null,{status:204});
  if(path.endsWith("/labels") && req.method==="GET")return Response.json({labels:[
    {id:"L1",name:"Urgent",type:"user"},{id:"INBOX",name:"INBOX",type:"system"},{id:"L2",name:"Projects"}
  ]});
  if(path.includes("/labels"))return Response.json({id:"L1",...body});
  if(path.includes("/settings/filters")){
    const f={id:"rule",criteria:{from:"ada",to:"bob",subject:"hi",query:"has:star",negatedQuery:"spam",hasAttachment:true,excludeChats:true,sizeComparison:"smaller",size:0},action:{addLabelIds:["L1","unknown"],removeLabelIds:["INBOX"],forward:"a@example.org"}};
    return Response.json(body?{id:"new",...body}:path.endsWith("/filters")?{filter:[f,{id:"x"}]}:f);
  }
  if(path.includes("/threads/"))return Response.json({messages:path.endsWith("/single")?[{id:"one"},{}]:[{id:"one"},{id:"two"}]});
  if(path.endsWith("/batchModify") && body.ids.includes("retry") && calls.length===1)
    return Response.json({error:{message:"Busy"}},{status:429});
  if(path.endsWith("/batchModify"))return body.ids.includes("bad")?Response.json({error:{message:"Rejected"}},{status:400}):new Response(null,{status:204});
  if(req.method==="POST")return Response.json({});
  const id=path.split("/").pop();
  if(id==="empty")return Response.json({id,threadId:"second"});
  if(u.searchParams.get("format")==="raw")return Response.json({id,threadId:"first",raw:encoded("From: Ada\r\n\r\nBody\r\n")});
  const parts=id==="fail"?[file("first","a"),file("second","missing")]:id==="blank"?[file("unused","no-data")]:id==="html"?[part("text/html","<p>HTML</p>")]:
    [part("text/plain",""),{parts:[part("text/html","<p>Hello</p>"),part("text/plain","Hello\n"),...files]}];
  return Response.json({id,threadId:"first",labelIds:["INBOX","UNREAD"],snippet:"Preview",payload:{headers,parts}});
}});
const url=server.url.origin;
redirect(url,[api.messages,api.messages.attachments,api.labels,api.threads,api.settings.filters,api.drafts]);
mock.module("@googleapis/gmail",()=>({gmail:()=>({users:api})}));
const {registerGmailCommands}=await import("../../src/plugins/google/gmail/commands");
let count=0;
async function check(args:string[],options={}){
  await compareGoogle(registerGmailCommands,["gmail",...args],url+"/gmail/v1/users/me",calls,options);
  count++;
}
try{
  for(const args of [
    ["list"],["list","--limit","1x","--label","INBOX","--label","UNREAD","--query"," is:starred "],
    ["list","--limit","101"],["list","--limit","11000"],["list","--query","empty"],
    ["search","--query","from:ada"],["search","--query","bad"],["search","--query","unread","--ids-only"],
    ["search","--query","has:attachment","--ids-only","--limit","500"],
    ["get","one"],["get","one","--format","html"],["get","one","--body-only"],["get","one","--format","raw"],
    ["get","empty"],["get","html"],["get","missing"],["get","locked"],
    ["mark","one","two","--read"],["mark","one","--unread"],["mark","missing","--read"],["mark","locked","--unread"],
    ["mark","one","missing","--read"],["export","one"]
  ])await check(args);
  for(const args of [["list","--limit","0"],["list","--limit","bad"],["mark","one"],["mark","one","--read","--unread"]])await check(args,{invalid:true});
  for(const args of [
    ["mark","one","--read"],["send","--to","a@b.org","--subject","Hi","--body","Body"],
    ["draft","--to","a@b.org","--subject","Hi","--body","Body"],["draft","d","--to","a@b.org","--subject","Hi","--body","Body"],
    ["draft","delete","d"],["archive","one"],["label","one","--apply","urgent"],["labels","create","demo"],
    ["labels","delete","demo"],["labels","rename","demo","new"],["filters","delete","id"]
  ])await check(args,{readOnly:true});
  for(const args of [
    ["labels","list"],["labels","create","demo"],["labels","delete","urgent"],["labels","rename","L1","done"],
    ["labels","delete","inbox"],["labels","rename","INBOX","other"],["labels","delete","absent"],
    ["filters","list"],["filters","get","rule"],["filters","get","missing"],["filters","get","locked"],
    ["filters","create","--size","12kb","--size-comparison","larger","--apply","urgent","--remove","inbox"],
    ["filters","create","--from","Ada","--forward","b@example.org"],["filters","create","--query","demo","--apply","absent"],
    ["filters","delete","first","last"],["filters","delete","missing","locked","last"],["draft","delete","first","locked","last"],
    ["label","one","--apply","Urgent"],["label","one","--remove","INBOX"],["label","missing","--remove","INBOX"],
    ["label","one","--apply","L1","--remove","inbox"],["label","one","--apply","absent"],
    ["label","one","two","--apply","Urgent","--chunk-size","1"],["label","single","--thread","--apply","Urgent"],
    ["label","pair","--thread","--remove","INBOX"],["label","missing","--thread","--apply","Urgent"],
    ["archive","retry","two","--max-retries","1"],["archive","retry","two","--max-retries","0"],
    ["label","locked","--thread","--apply","L1"],["archive","one"],["archive","missing"],["archive","one","two"],["archive","bad","two","--chunk-size","1"]
  ])await check(args);
  await check(["archive"],{stdin:"one\ntwo\n"});
  await check(["label","--remove","INBOX"],{stdin:"one\ntwo\n"});
  for(const args of [
    ["filters","create"],["filters","create","--subject","Hi"],["filters","create","--size","1"],
    ["filters","create","--size","x","--size-comparison","larger"],["filters","create","--size","1","--size-comparison","invalid"],
    ["archive"],["label"],["label","--apply","urgent"],["archive","one","--dry-run"],
    ["label","one","two","--apply","Urgent","--thread","--dry-run"]
  ])await check(args,{invalid:true});
  for(const args of [["one"],["one","--name","../Résumé.pdf"],["one","--name","unknown"],["empty"],["blank"],["fail"],["missing"]]){
    const dir=mkdtempSync("/tmp/mail-");
    const snapshot=()=>readdirSync(dir).sort().map(name=>[name,readFileSync(dir+"/"+name).toString("hex")]);
    let expected:string[][]=[];
    await check(["attachment",...args,"--output",dir],{resetFiles(){
      expected=snapshot();
      for(const [name] of expected)unlinkSync(dir+"/"+name);
    }});
    assert.deepEqual(snapshot(),expected);
  }
  console.log("Matched "+count+" Gmail cases against Bun");
} finally{server.stop(true);}
