import {metadataResponse as withMetadata,nestedJson,nestedMetadata} from "./nested-json";
import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {statSync,existsSync,mkdirSync,mkdtempSync,readFileSync,readdirSync,unlinkSync,writeFileSync} from "node:fs";
import {gmail} from "@googleapis/gmail";
import {redirect,compareGoogle} from "./google";

const api=gmail({version:"v1"}).users;
const calls:unknown[]=[];
let labelResponse:unknown,filterResponse:unknown;
let active=0, peak=0, arrived=0;
const invalidPages:Record<string,unknown>={
  nullbody:null, badmessages:{messages:{}},
  objectpage:{messages:{id:"hi"}},numberpage:{messages:42},stringpage:{messages:"ab"},
  nullmessage:{messages:[{id:"one",threadId:"first"},null,{id:"two",threadId:"second"}]},
  mixedids:{messages:[{id:7,threadId:8},{id:"two",threadId:"second"},{id:0,threadId:"skip"}]},
};
// A failed filter can reject Promise.all before the independent labels
// request arrives. Hold the first response until both requests are logged.
const heldReads=new Set<()=>void>();
let expiredReads=0;
function holdRead(){
  return new Promise<void>(resolve=>{
    const finish=()=>{clearTimeout(timer);heldReads.delete(finish);resolve()};
    const timer=setTimeout(()=>{expiredReads++;finish()},5000);
    heldReads.add(finish);
  });
}
let slowRead:"filter"|"labels"|"second"|undefined;
let paired=false, pairs=0, release:(()=>void)|undefined;
async function pairReads(){
  if(!paired||calls.length>2)return;
  if(calls.length===1){
    await new Promise<void>(resolve=>{
      const timer=setTimeout(()=>{release=undefined;resolve()},2000);
      release=()=>{clearTimeout(timer);resolve()};
    });
  }else if(release){
    pairs++;
    release();
    release=undefined;
  }
}
const encoded=(s:string)=>Buffer.from(s).toString("base64url");
// Simulate provider metadata outside serde_json's number range at any depth.
let extraProfile=false;
let senderReply:Response|undefined;
let composeReceipt:unknown;
const headers=Object.entries({From:"Ada",To:"one@example.org,two@example.org",Cc:"Bob,   Pat",Subject:"First",Date:"Today"}).map(([name,value])=>({name,value}));
headers.push({name:"SUBJECT",value:"Revised"},{name:"subject",value:""});
const part=(mimeType:string,data:string)=>({mimeType,body:{data:encoded(data)}});
const file=(filename:string,attachmentId:string,size=2048)=>({filename,body:{attachmentId,size}});
const files=[file("../Résumé.pdf","a"),file("_RÉSUMÉ.PDF","b",1234567),file("...","c",1),file("ab\t  c\\d.txt","d"),file("z".repeat(130)+".html","e"),file("team\ufeffnotes.txt","f"),file("TEAM notes.txt","g"),file("one\u0085two.txt","h"),file("skip",""),file("none","no-data")];
const encodings=["/w","_x"," / w = =","ab-+","YQ==!","YQ!","abcde","Y Q\r\n","!?","TQ=z"];
// Invalid parts after a valid file must not cause a partial download.
const first=file("first.txt","first");
const payloads:Record<string,unknown>={
  collisions:{parts:["File.txt","file (2).TXT","file.txt","FILE.TXT","file (2).txt","file (3).txt"]
    .map((name,i)=>file(name,"collision-"+i))},
  typedHeaders:{headers:[{name:"Subject",value:123},{name:"From",value:["A","B"]},{name:"Date",value:true},{name:"To",value:"\ufeffa@example.org, b@example.org"}]},
  mixedLabels:{},invalidLabels:{},
  nestedNull:{parts:[first,{parts:[null]}]},
  invalidParts:{parts:[first,{parts:{}}]},
  numericId:{parts:[first,{filename:"other.txt",body:{attachmentId:27,size:"1024"}}]},
  invalidName:{parts:[first,{filename:["name"],body:{attachmentId:"bad-name"}}]},
  invalidData:{parts:[first,file("second.txt","invalid-data")]},
  nullAttachment:{parts:[first,file("second.txt","null-response")]},
  byteArray:{parts:[file("bytes.bin","array-data"),{mimeType:"text/plain",body:{data:[72,105]}}]},
  sizes:{parts:[0,1280,2**40,-1,1.5,"zero","0","2048",true].map((size,i)=>({filename:"file"+i,body:{size,attachmentId:"ref"+i}}))},
  invalidText:{mimeType:"text/plain",body:{data:42}},
  invalidHeaders:{headers:[null],parts:[first]},
  invalidAddress:{headers:[{name:"To",value:12}],parts:[first]},
  invalidHeaderName:{headers:[{name:5,value:"abc"}],parts:[first]},
  headerList:{headers:{},parts:[first]},
};
const replyThreads:Record<string,unknown>={
  "10000000000000000":{messages:[{payload:{headers:[{name:"From",value:"reply@example.org"}]}}]},
  a10:{messages:[{payload:{headers:[{name:"From",value:"from@example.org"},{name:"Message-ID",value:"<last>"},{name:"References",value:"  <first>  "}]}}]},
  a11:{messages:[{payload:{headers:[
    {name:"From",value:"original@example.org"},{name:"Reply-To",value:"support@example.org"},
    {name:"Subject",value:"Re: Status"},{name:"Message-ID",value:"<last>"},
    {name:"References",value:"<old>\r\n <older>\r\n\t<prior>"}
  ]}},{labelIds:["DRAFT"]}]},
  a12:{messages:[{payload:{headers:[{name:"Subject",value:"No sender"}]}}]},
  a13:{messages:[{payload:{headers:[
    {name:"From",value:"team@example.org"},{name:"Message-ID",value:123},
    {name:"References",value:["one","two"]}
  ]}}]},
  a01:null,a02:{messages:{}},a03:{messages:[null,{}]},a04:{messages:[{labelIds:{}}]},
  a05:{messages:[{labelIds:"DRAFT"}]},a06:{messages:[{payload:payloads.invalidHeaders}]},
  a07:{messages:[{payload:payloads.invalidHeaderName}]},
  a09:{messages:[{labelIds:["INBOX"]},null]},
  a08:{messages:[{payload:{headers:[{name:"Subject",value:12}]}}]},
};
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=decodeURIComponent(u.pathname);
  const raw=await req.text(),body=raw?JSON.parse(raw):null;
  // Compare decoded MIME byte-for-byte except the randomly generated boundaries.
  const message=body?.message??body;
  if(message?.raw){
    let mime=Buffer.from(message.raw,"base64url").toString("utf8");
    const boundaries=[...mime.matchAll(/multipart\/(related|mixed); boundary="([^"]+)"/g)];
    for(const [,kind,token] of boundaries)mime=mime.replaceAll(token,"boundary-"+kind);
    message.raw=mime;
  }
  calls.push({path,method:req.method,query:[...u.searchParams].sort(),body,auth:req.headers.get("authorization")});
  const delay=slowRead,position=calls.length;
  await pairReads();
  if(delay){
    const labels=path.endsWith("/labels");
    const slow=delay==="second"?position===2:delay==="labels"?labels:!labels;
    if(slow)await holdRead();
    return Response.json({error:{message:slow?"Delayed failure":"First failure"}},{status:403});
  }
  if(path.endsWith("/drafts/numeric-thread")&&req.method==="GET")return Response.json({message:{threadId:42}});
  if(path.endsWith("/drafts/null-draft")&&req.method==="GET")return Response.json(null);
  if(composeReceipt!==undefined&&message?.raw)return Response.json(composeReceipt);
  if(path.endsWith("/gone-filter"))return withMetadata({error:{code:404,message:"Rule gone",details:"@extra@"}},400);
  if(path.endsWith("/denied-filter"))return withMetadata({error:{message:"Filter is managed",details:"@extra@"}},403);
  if(path.includes("/missing")||path.includes("/locked")||u.searchParams.get("q")==="bad")
    return Response.json({error:{message:"Fixture failure"}},{status:path.includes("/missing")?404:403});
  if(path.endsWith("/noid"))return Response.json({threadId:"first"});
  if(path.endsWith("/nothread"))return Response.json({id:"one",threadId:null});
  if(body?.name==="No ID"||body?.criteria?.from==="No ID")return Response.json({});
  if(body?.name==="No name")return Response.json({id:"label"});
  if(message?.raw?.includes("Subject: No ID"))return Response.json({});
  if(message?.raw?.includes("Subject: No thread"))return Response.json({id:"sent"});
  if(path.endsWith("/messages")){
    if(u.searchParams.get("q")==="noid")return Response.json({messages:[{id:"noid",threadId:"first"}]});
    const q=u.searchParams.get("q"),page=u.searchParams.get("pageToken");
    if(q==="structured-ids")return Response.json({messages:[
      {id:["first","second"],threadId:"first"},{id:{value:"abc"},threadId:"second"}
    ]});
    if(q==="metadata")return withMetadata(page?{messages:[{id:"empty",threadId:"second"}]}:{
      resultSizeEstimate:2,nextPageToken:"continue",messages:[{id:"metadata",threadId:"first",extra:"@extra@"}]});
    if(q && Object.hasOwn(payloads,q))return Response.json({messages:[{id:q,threadId:"first"},{id:"two",threadId:"next"}]});
    if(q && Object.hasOwn(invalidPages,q))return Response.json(invalidPages[q]);
    if(q==="empty-pages"&&calls.length<=2)return Response.json({messages:[],nextPageToken:"stay"});
    if(q==="empty-pages"||q==="advancing"||q==="advancing-error"){
      if(calls.length===4 && q==="advancing-error")return Response.json({error:{message:"Last page denied"}},{status:403});
      return Response.json({messages:[{id:"mail"+calls.length,threadId:"first"}],nextPageToken:calls.length<4?"same +/=":null});
    }
    if(q==="samepage")return Response.json({messages:[{id:"one",threadId:"first"}],nextPageToken:u.searchParams.get("maxResults")==="1"?undefined:"same"});
    if(q==="paged"||q==="late"||q==="vanished"){
      if(!page)return Response.json({resultSizeEstimate:0,messages:[],nextPageToken:"empty /+?"});
      if(page==="empty /+?")return Response.json({messages:[{id:"bad"},{id:"one",threadId:"first"}],resultSizeEstimate:2,nextPageToken:"last"});
      if(q==="late")return Response.json({error:{message:"Failed on final page"}},{status:403});
      return Response.json({messages:[{id:q==="vanished"?"missing":"empty",threadId:"second"}]});
    }
    if(u.searchParams.get("q")==="empty")return Response.json({});
    if(u.searchParams.has("pageToken"))return Response.json({messages:[{id:"empty",threadId:"second"}]});
    return Response.json({resultSizeEstimate:15,messages:[{id:"ignored"},{id:"one",threadId:"first",snippet:"omit"}],nextPageToken:"next"});
  }
  if(path.includes("/attachments/")){
    if(path.endsWith("/large-body"))return new Response('{"data":"'+"YWFh".repeat(8*1024*1024)+'"}',{headers:{"content-type":"application/json"}});
    if(path.endsWith("/overflow-meta"))return new Response('{"extra":1e400,"data":"b2s"}',{headers:{"content-type":"application/json"}});
    if(path.endsWith("/null-response"))return Response.json(null);
    if(path.endsWith("/invalid-data"))return Response.json({data:42});
    if(path.endsWith("/array-data"))return Response.json({data:[0,255,1,128]});
    if(path.includes("/encoded/"))return Response.json({data:encodings[Number(path.split("/").pop())]});
    if(path.endsWith("/no-data"))return Response.json({});
    return Response.json({data:Buffer.from([0,255,1,path.charCodeAt(path.length-1)]).toString("base64url")});
  }
  if(path.endsWith("/profile"))return senderReply?.clone()??withMetadata({emailAddress:"demo+agent@example.org",extra:extraProfile?"@extra@":undefined});
  if(message?.raw?.includes("Subject: Receipt")){
    const receipt={id:"sent",threadId:"abcd",extra:"@extra@"};
    return withMetadata(path.endsWith("/messages/send")?receipt:{id:"r-demo",message:receipt});
  }
  if(path.endsWith("/messages/send"))return Response.json({id:"sent",threadId:"abcd"});
  if(path.endsWith("/drafts")||path.includes("/drafts/")&&req.method!=="DELETE"){
    if(req.method==="GET" && path.endsWith("/broken"))return Response.json({message:{payload:payloads.invalidHeaders}});
    if(req.method==="GET" && path.endsWith("/metadata-bad-ref"))return withMetadata({message:{
      threadId:"feed",payload:{headers:[{name:"References",value:123,extra:"@extra@"}]}
    }});
    if(req.method==="GET" && path.endsWith("/bad-ref"))return Response.json({message:{payload:{headers:[{name:"References",value:123}]}}});
    const key=path.split("/").pop()!;
    if(req.method==="GET" && Object.hasOwn(replyThreads,key))return Response.json({message:{threadId:key}});
    if(req.method==="GET" && key==="folded")return Response.json({message:{threadId:"feed",payload:{headers:[
      {name:"In-Reply-To",value:"\ufeff<last>\ufeff"},
      {name:"References",value:"<old>\r\n <older>\r\n\t<prior>"}
    ]}}});
    const current={id:"old",threadId:"feed",payload:{headers:[{name:"References",value:"<first>\r\n<second>"},{name:"In-Reply-To",value:"<second>"}]}};
    if(key==="metadata" && req.method==="GET")return withMetadata({message:{...current,payload:{
      headers:current.payload.headers.map(h=>({...h,extra:"@extra@"})),parts:"@extra@"}}});
    return Response.json({id:"r-demo",message:req.method==="GET"?current:{id:"saved",threadId:body.message.threadId??"beef"}});
  }
  if(path.includes("/threads/")){
    const id=path.split("/").pop()!;
    if(id==="abcd01")return withMetadata({messages:[{id:"one",payload:{headers:[...headers,{name:"Message-ID",value:"<one>",extra:"@extra@"}],parts:"@extra@"}},{id:"two",labelIds:["DRAFT"]}]});
    if(Object.hasOwn(replyThreads,id))return Response.json(replyThreads[id]);
    if(id.startsWith("parallelFail")||id==="parallelHeld"){
      if(id==="parallelHeld"){
        await holdRead();
        return Response.json({messages:[{id:"not-to-be-modified"}]});
      }
      // Fail only after both requests are in flight, independent of dispatch order.
      const deadline=Date.now()+2000;
      while(calls.length<3 && Date.now()<deadline)await Bun.sleep(2);
      if(id==="parallelFailPage")return Response.json({messages:[{id:"skip"},null]});
      return Response.json({error:{message:"Thread unavailable"}},{status:403});
    }
    if(id.startsWith("parallel")){
      // Hold the first wave open to measure the worker limit. The first
      // request returns last so the write must follow completion order.
      arrived++;
      peak=Math.max(peak,++active);
      const deadline=Date.now()+2000;
      while((peak<8 || (id==="parallel0" && arrived<10)) && Date.now()<deadline)await Bun.sleep(3);
      await Bun.sleep(id==="parallel0"?120:15);
      active--;
      return Response.json({messages:id==="parallel0"?[{id:"last"}]:id==="parallel9"?[{id:"first"},{id:"second"}]:[]});
    }
    if(Object.hasOwn(invalidPages,id))return Response.json(invalidPages[id]);
    if(id==="ratethread" && calls.length===2)return Response.json({error:{message:"Try again"}},{status:503});
  }
  if(path.endsWith("/threads/feed"))return withMetadata({messages:[{labelIds:["INBOX"],extra:"@extra@"}]});
  if(path.endsWith("/threads/abcd")||path.endsWith("/threads/dad")){
    const original={payload:{headers:[...headers,{name:"Reply-To",value:"ada@example.org"},{name:"Message-ID",value:"<reply>"},{name:"References",value:"<prior>"}]}};
    return Response.json({messages:[...(path.endsWith("dad")?[]:[original]),{labelIds:["DRAFT"]}]});
  }
  if(path.endsWith("/threads/eee"))return Response.json({});
  if(req.method==="DELETE")return new Response(null,{status:204});
  if(path.endsWith("/labels") && req.method==="GET" && labelResponse!==undefined)return withMetadata(labelResponse);
  if(path.endsWith("/labels") && req.method==="GET")return Response.json({labels:[
    {id:"L1",name:"Urgent",type:"user"},{id:"INBOX",name:"INBOX",type:"system"},{id:"L2",name:"Projects"},
    {id:"L3",name:"Équipe",type:"user"},{id:"L4",name:"École",type:"user"},{id:"L5",name:"école",type:"user"}
  ]});
  if(path.includes("/labels") && body?.name==="Metadata")return withMetadata({id:"L1",...body,extra:"@extra@"});
  if(path.includes("/labels"))return Response.json({id:"L1",...body});
  if(path.includes("/settings/filters")){
    if(filterResponse!==undefined)return withMetadata(filterResponse);
    const f={id:"rule",criteria:{from:"ada",to:"bob",subject:"hi",query:"has:star",negatedQuery:"spam",hasAttachment:true,excludeChats:true,sizeComparison:"smaller",size:0},action:{addLabelIds:["L1","unknown"],removeLabelIds:["INBOX"],forward:"a@example.org"}};
    return Response.json(body?{id:"new",...body}:path.endsWith("/filters")?{filter:[f,{id:"x"}]}:f);
  }
  if(path.includes("/threads/"))return Response.json({messages:path.endsWith("/single")?[{id:"one"},{}]:[{id:"one"},{id:"two"}]});
  if(path.endsWith("/batchModify") && calls.length===1){
    if(body.ids.includes("meta-retry"))return withMetadata({error:{message:"Busy",code:429,details:"@extra@"}},400);
    for(const [id,code] of Object.entries({grpc:5,zero:0,unusual:600,astext:"403"})){
      if(body.ids.includes(id))return Response.json({error:{code,message:"Temporary failure"}},{status:503});
    }
    if(body.ids.includes("plaincode"))return new Response(JSON.stringify({error:{message:"Busy",code:429}}),{status:400});
    if(body.ids.includes("plainretry"))return new Response(JSON.stringify({error:{message:"Refused",code:400}}),{status:503});
    if(body.ids.includes("servicecode"))return Response.json({error:{message:"Busy",code:429}},{status:400});
    if(body.ids.includes("statuscode"))return Response.json({error:{message:"Refused",code:400}},{status:503});
  }
  if(path.endsWith("/batchModify") && body.ids.includes("retry") && calls.length===1)
    return Response.json({error:{message:"Busy"}},{status:429});
  if(path.endsWith("/batchModify"))return body.ids.includes("bad")?Response.json({error:{message:"Rejected"}},{status:400}):new Response(null,{status:204});
  if(req.method==="POST")return Response.json({});
  const id=path.split("/").pop();
  if(id==="largeMessage")return Response.json({id,threadId:"first",payload:{headers,parts:[
    {mimeType:"application/octet-stream",body:{data:"YWFh".repeat(8*1024*1024)}},part("text/plain","After large part")
  ]}});
  if(id==="metadata")return withMetadata({id,threadId:"first",labelIds:["INBOX"],snippet:"Preview",raw:encoded("Raw body"),
    payload:{headers:headers.map(h=>({...h,extra:"@extra@"})),parts:[
      {mimeType:"text/plain",body:{data:encoded("Plain body"),extra:"@extra@"}},
      {parts:[part("text/html","<p>HTML</p>"),{...first,extra:"@extra@"}]}
    ]}});
  if(id==="large")return Response.json({payload:{parts:[first,file("large.bin","large-body"),file("last.txt","last")]}});
  if(id==="overflowBody")return Response.json({payload:file("ok.txt","overflow-meta")});
  if(id==="nestedPart")return new Response('{"payload":{"parts":[{"filename":"first.txt","headers":'+nestedJson+',"body":{"attachmentId":"first","size":1e400}}]}}',{headers:{"content-type":"application/json"}});
  if(id==="overflowMessage")return new Response('{"extra":1e400,"payload":'+JSON.stringify(first)+'}',{headers:{"content-type":"application/json"}});
  if(id==="mixedLabels"||id==="invalidLabels")return Response.json({id,threadId:"first",snippet:42,labelIds:id==="mixedLabels"?[1,null,true,"test"]:"INBOX"});
  if(id && Object.hasOwn(payloads,id))return Response.json({id,threadId:"first",payload:payloads[id]});
  if(id==="encoded")return Response.json({id,threadId:"first",raw:"S GVs\r\nbG8=",
    payload:{parts:[...encodings.map((_,i)=>file("part-"+i,String(i))),{mimeType:"text/plain",body:{data:"!?"}},part("text/html","Fallback")]}});
  if(id==="empty")return Response.json({id,threadId:"second"});
  if(u.searchParams.get("format")==="raw")return Response.json({id,threadId:"first",raw:encoded("From: Ada\r\n\r\nBody\r\n")});
  const parts=id==="fail"?[file("first","a"),file("second","missing")]:id==="blank"?[file("unused","no-data")]:id==="html"?[part("text/html","<p>HTML</p>")]:
    [part("text/plain",""),{parts:[part("text/html","<p>Hello</p>"),part("text/plain","Hello\n"),...files]}];
  return Response.json({id,threadId:"first",labelIds:["INBOX","UNREAD"],snippet:"Preview",payload:{headers,parts}});
}});
const url=server.url.origin;
redirect(url,[api,api.messages,api.messages.attachments,api.labels,api.threads,api.settings.filters,api.drafts]);
mock.module("@googleapis/gmail",()=>({gmail:()=>({users:api})}));
const {registerGmailCommands}=await import("../../src/plugins/google/gmail/commands");
let count=0;
async function check(args:string[],options:Parameters<typeof compareGoogle>[4]={}){
  paired=(args[0]==="filters"&&["get","list"].includes(args[1]))||
    (["label","filters"].includes(args[0])&&args.includes("--apply")&&args.includes("--remove")&&!args.includes("--dry-run")&&!options.invalid&&!options.readOnly);
  pairs=0;
  await compareGoogle(registerGmailCommands,["gmail",...args],url+"/gmail/v1/users/me",calls,options);
  if(paired)assert.equal(pairs,2,"Bun and Rust must both dispatch concurrent reads for "+args.join(" "));
  count++;
}
try{
  labelResponse={labels:[
    {id:"INBOX",type:"system",name:"INBOX"},{id:"L1",type:"user",name:"Urgent",color:"@extra@"}
  ]};
  for(const args of [
    ["labels","list"],["labels","rename","urgent","Metadata"],["labels","delete","urgent"],
    ["labels","delete","inbox"],["label","one","two","--apply","urgent","--remove","inbox"]
  ])await check(args);
  const rule={id:"rule",criteria:{query:"is:starred",size:0,sizeComparison:"smaller",extra:"@extra@"},
    action:{addLabelIds:["L1","unknown"],removeLabelIds:["INBOX"],forward:"a@example.org",extra:"@extra@"}};
  filterResponse={filter:[rule,{id:"second"}]};
  await check(["filters","list"]);
  filterResponse=rule;
  await check(["filters","get","rule"]);
  await check(["filters","create","--query","is:starred","--apply","urgent","--remove","inbox"]);
  labelResponse={labels:[{id:"L1",name:"Urgent",extra:"@extra@"},{name:"No ID"}]};
  await check(["label","one","--apply","urgent"]);
  labelResponse=filterResponse=undefined;
  await check(["labels","create","Metadata"]);
  await check(["filters","get","gone-filter"]);
  await check(["filters","delete","gone-filter","denied-filter","last"]);
  await check(["archive","meta-retry","two","--max-retries","1"]);
  await check(["draft","metadata","--to","ada@example.org","--subject","Update","--body","Here"]);
  for(const op of ["send","draft"])await check([op,"--reply-to","abcd01","--body","Reply"]);
  await check(["label","abcd01","--thread","--apply","urgent"]);
  for(const reply of [
    Response.json(null),Response.json({error:{code:403,message:"Profile denied"}},{status:403}),
    Response.json({error:{code:404,message:"Missing mailbox"}},{status:404}),
    Response.json({emailAddress:{toString:"unusable"}}),Response.json({emailAddress:["user@example.org"]}),
    Response.json({emailAddress:42}),Response.json({emailAddress:false}),
  ]){
    senderReply=reply;
    for(const args of [["send"],["draft"],["draft","r-demo"]]){
      await check([...args,"--to","ada@example.org","--subject","Receipt","--body","Here"]);
    }
  }
  senderReply=undefined;
  const composeFields=["--to","ada@example.org","--subject","Hello","--body","Here"];
  // A failed read of the existing draft or the requested reply thread
  // must never fall through to a send, creation or replacement.
  for(const args of [
    ["draft","null-draft"],["draft","null-draft","--reply-to","feed"],
    ...["locked","missing"].flatMap(id=>[["send"],["draft"],["draft","r-demo"]].map(cmd=>[...cmd,"--reply-to",id])),
  ]){
    await check([...args,...composeFields]);
    assert(calls.every((c:any)=>c.method==="GET"),args.join(" "));
  }
  await check(["draft","numeric-thread",...composeFields]);
  for(const receipt of [
    {id:"ok",threadId:"abc",message:{id:"saved",threadId:{toString:"bad"}}},
    {id:"ok",threadId:"abc",message:{id:"saved",threadId:["fe","ed"]}},
    null,{id:"ok",threadId:"abc",message:{id:"saved",threadId:"invalid-id"}},
    {id:21,threadId:42,message:{id:123,threadId:"feed"}},
    {id:["a",2],threadId:["b",3],message:{id:["c",4],threadId:42}},
    {id:{toString:"bad"},threadId:"abc",message:{id:"saved",threadId:"feed"}},
    {id:"ok",threadId:{toString:"bad"},message:{id:{toString:"bad"},threadId:"feed"}},
    {id:"ok",threadId:false,message:{id:false,threadId:null}},
    {id:"ok",threadId:"feed",message:{id:"saved",threadId:"locked"}},
    {id:"ok",threadId:"feed",message:{id:"saved",threadId:"missing"}},
  ]){
    composeReceipt=receipt;
    for(const args of [["send"],["draft"],["draft","r-demo"]]){
      await check([...args,...composeFields]);
      assert.equal(calls.filter((c:any)=>c.method!=="GET").length,1);
    }
  }
  composeReceipt=undefined;
  extraProfile=true;
  for(const args of [["send"],["draft"],["draft","r-demo"]])
    await check([...args,"--to","ada@example.org","--subject","Receipt","--body","Here"]);
  extraProfile=false;
  await check(["get","largeMessage"]);
  for(const format of ["text","html","raw"])await check(["get","metadata","--format",format]);
  await check(["list","--query","metadata"]);
  await check(["search","--query","structured-ids","--limit","101","--ids-only"]);
  await check(["search","--query","metadata","--limit","101","--ids-only"]);
  for(const id of ["large","overflowBody","overflowMessage","nestedPart"]){
    const dir=mkdtempSync("/tmp/gmail-batch-");
    function verifyFiles(){
      const expected:Record<string,Buffer>=id==="overflowBody"?{"ok.txt":Buffer.from("ok")}:{"first.txt":Buffer.from([0,255,1,116])};
      if(id==="large"){
        expected["large.bin"]=Buffer.alloc(24*1024*1024,97);
        expected["last.txt"]=Buffer.from([0,255,1,116]);
      }
      assert.deepEqual(readdirSync(dir).sort(),Object.keys(expected).sort(),id);
      for(const [name,data] of Object.entries(expected)){
        assert.ok(readFileSync(dir+"/"+name).equals(data),name);
        unlinkSync(dir+"/"+name);
      }
    }
    await check(["attachment",id,"--output",dir],{resetFiles:verifyFiles});
    verifyFiles();
  }
  await check(["label",...Array.from({length:10},(_,i)=>"parallel"+i),"--thread","--apply","urgent"],{
    resetFiles(){
      assert.equal(peak,8,"Bun expansion concurrency");
      peak=arrived=0;
    }
  });
  assert.equal(peak,8,"Rust expansion concurrency");
  for(const id of ["parallelFailHttp","parallelFailPage"]){
    try{
      await check(["label","parallelHeld",id,"--thread","--apply","urgent"]);
      assert.equal(calls.length,3,"only directory and two thread reads");
      assert.equal(expiredReads,0,"thread expansion waited for a stalled read");
      assert.equal(heldReads.size,2,"Bun and Rust returned with a thread read pending");
    }finally{
      for(const finish of heldReads)finish();
    }
  }
  for(const id of Object.keys(invalidPages)){
    await check(["label",id,"--thread","--apply","urgent"]);
    await check(["search","--query",id,"--ids-only"]);
    await check(["list","--query",id,"--limit","101"]);
  }
  for(const args of [
    ["list","--query","nullmessage","--limit","1"],
    ["label","ratethread","--thread","--apply","urgent","--max-retries","1"],
    ...["grpc","zero","unusual","astext"].map(id=>["archive",id,"two","--max-retries","1"]),
    ["archive","servicecode","two","--max-retries","1"],["archive","statuscode","two","--max-retries","1"],
    ["archive","one","two","--chunk-size","-123456789012345678901"],
    ["archive","bad","two","three","four","five","six"],
    ["archive","bad","two","three","four","five","six","--chunk-size","2"]
  ])await check(args);
  for(const response of [null,{labels:{}},{labels:[{id:"L1",name:"Urgent"},null]}]){
    labelResponse=response;
    await check(["labels","list"]);
    await check(["label","one","two","--apply","Urgent"]);
  }
  labelResponse={labels:[{id:"first",name:"Same"},{id:"second",name:"Same"},{id:"Same",name:"Other"}]};
  for(const args of [
    ["label","one","two","--apply","same"],["label","one","--apply","Same"],
    ["label","one","--apply","SAME","--remove","Other"],
    ["labels","delete","same"],["labels","rename","same","New"],
    ["filters","create","--subject","example","--apply","SAME"]
  ])await check(args);
  // A numeric ID is distinct from a string ID in label maps. Only URL
  // construction converts the selected ID to text.
  labelResponse={labels:[{id:42,name:"Number"},{id:"42",name:"String"},{id:"L",name:"Alpha"},{id:"L",name:"Zulu"}]};
  for(const args of [
    ["labels","list"],["labels","rename","Number","Other"],["labels","delete","Number"],
    ["label","one","--apply","Number"],["label","one","two","--apply","42"],
    ["filters","create","--subject","demo","--apply","Number","--remove","42"]
  ])await check(args);
  const typedLabels=labelResponse;
  for(const id of [0,false,""]){
    labelResponse={labels:[{id,name:"Example"}]};
    await check(["labels","delete","Example"]);
    await check(["labels","rename","Example","New"]);
  }
  labelResponse=typedLabels;
  // Both reads are dispatched. A rejected read should neither wait for
  // the other provider timeout nor allow a dependent write.
  for(const [delay,args] of [
    ["filter",["filters","get","demo"]],["labels",["filters","list"]],
    ["second",["label","one","--apply","Number","--remove","String"]],
    ["second",["filters","create","--from","Ada","--apply","Number","--remove","String"]]
  ] as const){
    slowRead=delay;
    try{
      await check([...args]);
      assert.equal(calls.length,2);
      assert.equal(expiredReads,0,"waited for the second Gmail read");
      assert.equal(heldReads.size,2,"Bun and Rust both returned before the slower response");
    }finally{
      for(const finish of heldReads)finish();
    }
  }
  slowRead=undefined;
  const rich={id:"📬",criteria:{from:["a","b"],to:false,subject:7,query:{},hasAttachment:0,excludeChats:1,size:1e-7,sizeComparison:"larger"},
    action:{addLabelIds:[42,"42","L",null],removeLabelIds:["unknown",123],forward:["a","b"]}};
  const create=["filters","create","--subject","demo","--forward","demo@example.org"];
  for(const row of [rich,null,{}, {id:123}, {id:"bad",criteria:{from:"Ada"},action:{addLabelIds:"L"}}, {id:"bad",action:{removeLabelIds:{length:1}}}]){
    filterResponse={filter:[{id:"abc"},row]};
    await check(["filters","list"]);
    filterResponse=row;
    await check(["filters","get","demo"]);
    await check(create);
  }
  for(const response of [null,{filter:{}},{filter:false},{filter:"oops"},{filter:[]}]){
    filterResponse=response;
    await check(["filters","list"]);
  }
  filterResponse=undefined;
  for(const labels of [[{id:"bad",name:9}],[{id:"ok",name:"Good"},{id:"bad",name:9}],[{id:"bad",name:9},{id:"ok",name:"Good"}]]){
    labelResponse={labels};
    for(const args of [
      ["labels","list"],["labels","delete","bad"],["labels","rename","Good","New"],
      ["label","one","--apply","bad"],["filters","create","--subject","demo","--apply","bad"]
    ])await check(args);
  }
  labelResponse=undefined;
  for(const size of ["9007199254740993","123456789012345678901","1"+"0".repeat(21),"9".repeat(400),"-0","  +25x"]){
    await check(["filters","create","--size",size,"--size-comparison","larger","--apply","Urgent"],{invalid:size.length>309});
  }
  for(const args of [
    ["search","--query","empty-pages","--limit","1000","--ids-only"],
    ["search","--query","advancing","--limit","1000","--ids-only"],
    ["search","--query","advancing-error","--limit","1000","--ids-only"],
    ["search","--query","samepage","--limit","3","--ids-only"],
    ["list","--query","paged"],["list","--query","late"],["list","--query","vanished"],
    ["search","--query","\ufeffpaged\ufeff","--limit","\ufeff1","--ids-only"],
    ["search","--query","paged","--limit","100000000000000000000","--ids-only"],
    ["list"],["list","--limit","1x","--label","INBOX","--label","UNREAD","--query"," is:starred "],
    ["list","--limit","101"],["list","--limit","11000"],["list","--query","empty"],
    ["search","--query","from:ada"],["search","--query","bad"],["search","--query","unread","--ids-only"],
    ["search","--query","has:attachment","--ids-only","--limit","500"],
    ["list","--query","noid"],["get","noid"],["get","nothread"],
    ["get","one"],["get","one","--format","html"],["get","one","--body-only"],["get","one","--format","raw"],
    ["get","encoded","--body-only"],["get","encoded","--format","raw"],["get","empty"],["get","html"],["get","missing"],["get","locked"],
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
    ["labels","create","No ID"],["labels","rename","L1","No name"],
    ["filters","get","noid"],["filters","create","--from","No ID","--forward","b@example.org"],
    ["labels","list"],["labels","create","demo"],["labels","delete","urgent"],["labels","rename","L1","done"],
    ["labels","delete","inbox"],["labels","rename","INBOX","other"],["labels","delete","absent"],
    ["filters","list"],["filters","get","rule"],["filters","get","missing"],["filters","get","locked"],
    ["filters","create","--size","12kb","--size-comparison","larger","--apply","urgent","--remove","inbox"],
    ["filters","create","--from","Ada","--forward","b@example.org"],["filters","create","--query","demo","--apply","absent"],
    ["filters","delete","first","last"],["filters","delete","missing","locked","last"],["draft","delete","first","locked","last"],
    ["draft","--profile","demo","delete","first","last"],
    ["draft","--subject","ignored","delete","--profile=demo","first","last"],
    ["label","one","--apply","Urgent"],["label","one","--remove","INBOX"],["label","missing","--remove","INBOX"],
    ["label","one","--apply","L1","--remove","inbox"],["label","one","--apply","absent"],["label","one","--apply","absent","--remove","inbox"],
    ["label","one","two","--apply","Urgent","--chunk-size","1"],["label","single","--thread","--apply","Urgent"],
    ["label","pair","--thread","--remove","INBOX"],["label","missing","--thread","--apply","Urgent"],
    ["archive","plaincode","two","--max-retries","1"],["archive","plainretry","two","--max-retries","1"],
    ["archive","retry","two","--max-retries","1"],["archive","retry","two","--max-retries","0"],
    ["label","locked","--thread","--apply","L1"],["archive","one"],["archive","missing"],["archive","one","two"],["archive","bad","two","--chunk-size","1"]
  ])await check(args);
  await check(["archive"],{stdin:"\ufeffone\ufefftwo\nthree"});
  await check(["label","--remove","INBOX"],{stdin:"\ufeffone\u0085two\n"});
  await check(["archive"],{stdin:"one\ntwo\n"});
  await check(["label","--remove","INBOX"],{stdin:"one\ntwo\n"});
  for(const args of [
    ["filters","create"],["filters","create","--subject","Hi"],["filters","create","--size","1"],
    ["filters","create","--size","x","--size-comparison","larger"],["filters","create","--size","1","--size-comparison","invalid"],
    ["archive"],["label"],["label","--apply","urgent"],["archive","one","--dry-run"],
    ["label","one","two","--apply","Urgent","--thread","--dry-run"]
  ])await check(args,{invalid:true});
  for(const id of Object.keys(payloads)){
    await check(["get",id]);
    await check(["list","--query",id]);
    await check(["export",id]);
  }
  for(const name of ["From","Date"]){
    const id="badExport"+name;
    payloads[id]={headers:[{name,value:42}]};
    await check(["export",id]);
    delete payloads[id];
  }
  for(const args of [...Object.keys(payloads).map(id=>[id]),["invalidData","--name","first.txt"],["invalidName","--name","first.txt"],["one"],["encoded"],["one","--name","../Résumé.pdf"],["one","--name","unknown"],["empty"],["blank"],["fail"],["missing"]]){
    const dir=mkdtempSync("/tmp/mail-");
    const snapshot=()=>readdirSync(dir).sort().map(name=>[
      name,(statSync(dir+"/"+name).mode&0o777).toString(8),readFileSync(dir+"/"+name).toString("hex")
    ]);
    let expected:string[][]=[];
    await check(["attachment",...args,"--output",dir],{resetFiles(){
      expected=snapshot();
      for(const [name] of expected)unlinkSync(dir+"/"+name);
    }});
    assert.deepEqual(snapshot(),expected);
  }
  const paths=mkdtempSync("/tmp/attachment-paths-");
  writeFileSync(paths+"/existing","original");
  mkdirSync(paths+"/part-0");
  for(const output of [paths,paths+"/existing",paths+"/existing/child"]){
    await check(["attachment","encoded","--name","part-0","--output",output]);
    assert.equal(readFileSync(paths+"/existing","utf8"),"original");
  }
  const normalized=paths+"/nested/part-0";
  await check(["attachment","encoded","--name","part-0","--output",paths+"/missing/../nested"],{resetFiles(){
    assert.deepEqual([...readFileSync(normalized)],[255]);
    unlinkSync(normalized);
  }});
  assert.deepEqual([...readFileSync(normalized)],[255]);
  assert(!existsSync(paths+"/missing"));
  const seed=()=>{
    unlinkSync(normalized);
    writeFileSync(normalized,"original",{mode:0o640});
  };
  seed();
  let expectedMode=0;
  await check(["attachment","encoded","--name","part-0","--output",paths+"/nested"],{resetFiles(){
    expectedMode=statSync(normalized).mode;
    seed();
  }});
  assert.equal(statSync(normalized).mode,expectedMode);
  assert.deepEqual([...readFileSync(normalized)],[255]);
  const folder=mkdtempSync("/tmp/compose-");
  function file(name:string,data:string|Uint8Array){
    const path=folder+"/"+name;
    writeFileSync(path,data);
    return path;
  }
  const subject=file("subject.txt","  Hello  \n"),text=file("body.txt","Body\r\n\r\n");
  const image=file("logo.png","test"),attachment=file("report.docx","document".repeat(75));
  await check(["draft","--spec",file("nested.json",JSON.stringify({
    to:"test@example.org",subject:"Metadata",body:"Text",extra:nestedMetadata
  }))]);
  const spec=file("message.json",JSON.stringify({to:" a@example.org ",cc:["two@example.org","three@example.org"],bcc:"bcc@example.org",attachment,subject:"Demo",html:true,body:"-"}));
  const fields=["--to","ada@example.org","--subject","Héllo","--body","Here"];
  for(const args of [
    ...Object.keys(replyThreads).flatMap(id=>["send","draft"].map(op=>[op,"--reply-to",id,...fields])),
    ...Object.keys(replyThreads).map(id=>["draft",id,...fields]),
    ["draft","metadata-bad-ref",...fields],["draft","metadata-bad-ref","--reply-to","abcd",...fields],
    ["draft","bad-ref",...fields],["draft","broken",...fields],["draft","broken","--reply-to","abcd",...fields],
    ...[["send"],["draft"],["draft","r-demo"]].map(args=>[...args,"--to","test@example.org","--subject","No ID","--body","Body"]),
    ["send","--to","test@example.org","--subject","No thread","--body","Body"],
    ["send",...fields],["draft",...fields],["draft","r-demo",...fields],["draft","missing",...fields],
    ["send",...fields,"--to","second@example.org","--cc","cc@example.org","--bcc","hidden@example.org","--html"],
    ["send","--reply-to","abcd","--body","Reply"],["draft","--reply-to","abcd","--body","Reply"],
    ["draft","r-demo","--reply-to","abcd",...fields],["send","--reply-to","dad","--body","no"],["send","--reply-to","eee","--body","no"],
    ["send",...fields,"--attachment",attachment],["send",...fields,"--attachment","absent"],
    ["draft","--reply-to","a10","--body","Reply"],
    ["draft","folded",...fields],
    ...["a11","a12","a13"].flatMap(id=>["send","draft"].map(op=>[op,"--reply-to",id,"--body","Response"])),
    ["draft","--reply-to","a11","--body","Response","--attachment",attachment,"--inline","pic:"+image],
    ["draft",...fields,"--attachment",folder],
    ["send",...fields,"--attachment",file("zero.txt",""),"--attachment",file("large.bin",Uint8Array.from({length:327685},(_,i)=>i%256)),"--inline","pic:"+image],
    ["draft","--reply-to","10000000000000000","--body","Reply"],
    ["draft",...fields,"--inline","doc:"+attachment],
    ["send",...fields,"--inline","file:missing.txt"],
    ["draft",...fields,"--inline",":"+image],
    ["send",...fields,"--attachment",attachment,"--inline",":"+image,"--inline","chart:"+image],
    ["draft",...fields,"--attachment",file(".pdf","data")],
    ["send",...fields,"--inline","img:"+image,"--html"],["draft",...fields,"--inline","img:"+image,"--attachment",attachment],
    ["send","--spec",spec],["draft","--spec",spec,...fields,"--attachment",image],
    ["draft","--spec",file("reply.json",JSON.stringify({reply_to:"abcd",body:"Body"}))],
    ["draft","--to","a@example.org","--subject-file",subject,"--body-file",text]
  ])await check(args);
  await check(["send","--to","test@example.org","--subject","Demo","--body","-"],{stdin:" piped text\n"});
  for(const args of [
    ["send"],["draft","--to","a@example.org"],["send","--to","a@example.org","--subject","Hello"],
    ["send",...fields,"--subject-file","bad"],["draft",...fields,"--body-file","bad"],
    ["send","--spec","absent"],["send","--body-file","absent"],["draft","--subject-file","absent"],
    ["send",...fields,"--inline","invalid"],["draft","--subject","A\nB"],["send","--subject","EOF!"],
    ["send","--subject","Hello <<"],["send","--subject","agentio  gmail"],["send","--subject","📩".repeat(251)]
  ])await check(args,{invalid:true});
  for(const stdin of ["\ufeff ⚡ \ufeff",new Uint8Array([65,255,66])]){
    await check(["draft","--to","ada@example.org","--subject","Demo"],{stdin});
  }
  await check(["send","--to","ada@example.org","--subject-file",file("bom.txt","\ufeff Subject\n"),"--body","Body"]);
  await check(["send","--subject","agentio\ufeffgmail"],{invalid:true});
  for(const raw of ["{","[1,]","invalid"]){
    await check(["draft","--spec",file("broken.json",raw)],{invalid:true});
  }
  for(const value of [[],{to:123},{cc:[42]},{subject:42},{body:null},{html:42},{attachments:[1]}])
    await check(["send","--spec",file("bad.json",JSON.stringify(value))],{invalid:true});
  console.log("Matched "+count+" Gmail cases against Bun");
} finally{server.stop(true);}
