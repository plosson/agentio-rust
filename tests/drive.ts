import {nestedMetadata,metadataResponse} from "./nested-json";
import {strict as assert} from "node:assert";
import {mkdtempSync,readFileSync,writeFileSync,unlinkSync,existsSync} from "node:fs";
import {interruptedProvider} from "./interrupted-provider";
import {mock} from "bun:test";
import {drive} from "@googleapis/drive";
import {checkDestinations,checkMedia,mediaFailure,redirect,compareGoogle,serviceError,serviceErrorIds} from "./google";

const api=drive({version:"v3"});
const calls:unknown[]=[];
const entry={id:"doc",name:"Budget",mimeType:"text/plain",size:"2048",parents:["folder"],owners:[{emailAddress:"owner@example.org"}],starred:true,modifiedTime:"2025",webViewLink:"https://example.org/doc",description:"A note"};
const unusual={
  badmime:{mimeType:42}, arraymime:{mimeType:["application/pdf"]}, emptymime:{mimeType:false},
  typedname:{name:["Report",7]}, numericname:{name:123}, baretype:{mimeType:"image"},
  typeddate:{modifiedTime:42}, arraydate:{modifiedTime:["Jan",2]}, unicodeDate:{modifiedTime:"2025年04月02日 12:00"},
  typedparents:{parents:"folder"}, arrayfields:{md5Checksum:["one","two"],webViewLink:["first","second"]},
};
const permissions=[{id:"abc",type:"user",role:"owner",emailAddress:"owner@example.org",displayName:"Owner"},{id:"open",type:"anyone",role:"reader",allowFileDiscovery:true},{id:"org",type:"domain",role:"writer",domain:"example.org"}];
const storage=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  calls.push({path:new URL(req.url).pathname,auth:req.headers.has("authorization")});
  return new Response(new Uint8Array([0,255,1,13,9,10]));
}});
let batchRedirect=0;
let forwarded:{payload:string,contentType:string,body:string,type:string};
const brokenMedia=await mediaFailure(calls);
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=decodeURIComponent(u.pathname);
  const bytes=Buffer.from(await req.arrayBuffer());
  const type=req.headers.get("content-type")||"";
  const raw=type.startsWith("multipart/related")?"":bytes.toString("utf8");
  if(path==="/batch/forward"){
    calls.push({path,method:req.method,auth:req.headers.get("authorization"),
      sameBody:raw===forwarded.body,sameType:type===forwarded.type,empty:!raw});
    return new Response(forwarded.payload,{headers:{"Content-Type":forwarded.contentType}});
  }
  if(path==="/batch/drive/v3"){
    const boundary=type.split("boundary=")[1];
    const parts=raw.split("--"+boundary).slice(1,-1).map(part=>{
      const [,method,route]=part.match(/(GET|PATCH|POST) (\S+) HTTP\/1.1/)!;
      const sub=new URL(route,u);
      const data=part.split("\r\n\r\n")[2]?.trim();
      return {method,path:sub.pathname,query:Object.fromEntries(sub.searchParams),data:data?JSON.parse(data):null};
    });
    calls.push({path,parts,auth:req.headers.get("authorization")});
    if(calls.length===1 && parts.some(p=>p.path.endsWith("/outerquota"))){
      return Response.json({extra:nestedMetadata,error:{errors:[{reason:"rateLimitExceeded"}]}},{status:403});
    }
    const replies=parts.map(({method,path,query,data},i)=>{
      const id=path.split("/").at(-1)!;
      let code=200,body:any;
      const first=calls.filter((r:any)=>r.parts?.some((part:any)=>part.path===path && part.method===method)).length===1;
      if(first && method==="GET" && id==="missingpart")return "";
      if(first && method==="GET" && id==="quota"){code=403;body={error:{errors:[null,{reason:"userRateLimitExceeded"}]}};}
      else if(first && method==="PATCH" && id==="deepquota"){
        code=403;body={extra:nestedMetadata,error:{errors:[{reason:"userRateLimitExceeded"}]}};
      }
      else if(id==="deepdenied"){code=403;body={extra:nestedMetadata,error:{message:"Access denied"}};}
      else if(first && method==="PATCH" && id==="writebusy"){code=503;body={error:{message:"Busy"}};}
      else if(id==="numbers")body={id,name:9007199254740993,parents:[1e-7,1e21,0.000001,9007199254740993]};
      else if(id==="denied"){code=403;body={error:{message:"Access denied"}};}
      else if(method==="POST" && data.name==="No ID")body={};
      else if(method==="POST" && data.name==="Empty name")body={id:"created",name:""};
      else if(method==="POST")body={id:"created",name:data.name};
      else if(method==="PATCH")body={id,name:"Moved",parents:[query.addParents]};
      else if(query.q?.includes("'deepshortcut'"))body={extra:nestedMetadata,files:[{id:"old",name:"Present",parents:["root"]}]};
      else if(query.q?.includes("'badfiles'"))body={files:{}};
      else if(query.q?.includes("'badparents'"))body={files:[{id:"bad",parents:"root"}]};
      else if(query.q?.includes("'nullfile'"))body={files:[null]};
      else if(query.q?.includes("'untitled'"))body={files:[{id:"old",name:"",parents:["root"]}]};
      else if(query.q?.includes("'emptyid'"))body={files:[{id:"",parents:["root"]}]};
      else if(query.q?.includes("'numericid'"))body={files:[{id:7,parents:["root"]}]};
      else if(id==="typedfolder")body={id,mimeType:7};
      else if(id==="noparents")body={id,name:null};
      else if(id==="mixed")body={id,parents:[null,"old",7,"dest"]};
      else if(id==="nameless")body={id,name:""};
      else if(query.q)body={files:query.q.includes("'existing'")?[{id:"old",name:"Present",parents:["root"]}]:[]};
      else if(query.fields.includes("capabilities"))body={id,mimeType:id==="doc"?"text/plain":"application/vnd.google-apps.folder",capabilities:{canAddChildren:id!=="blocked"}};
      else body={id,name:"Sample "+id,parents:[id==="same"?"dest":"old"],trashed:id==="deleted"};
      if(id==="deepmove")body.extra=nestedMetadata;
      return "--reply\r\nContent-Type: application/http\r\nContent-ID: <response-item-"+i+">\r\n\r\nHTTP/1.1 "+code+" Test\r\nContent-Type: application/json\r\n\r\n"+JSON.stringify(body)+"\r\n";
    });
    const has=(id:string)=>parts.some(p=>p.path.endsWith("/"+id));
    let payload=replies.toReversed().join("")+"--reply--\r\n";
    let contentType="multipart/mixed; boundary=reply";
    if(has("folded"))payload=payload.replaceAll("Content-ID: ","Content-ID:\r\n\t");
    if(has("upper"))payload=payload.replaceAll("response-item-","RESPONSE-ITEM-");
    if(has("quote")){
      payload=payload.replaceAll("--reply","--quoted;part");
      contentType='multipart/mixed; boundary="quoted;part"; charset=utf-8';
    }
    if(has("withoutid")){
      payload="--reply\r\n"+replies.join("").replace(/Content-ID: .+\r\n/g,"")+"--reply--\r\n";
    }
    if(has("nobody"))payload="--reply\r\nContent-Type: application/http\r\n\r\nHTTP/1.1 204 No Content\r\n--reply--\r\n";
    if(batchRedirect){
      forwarded={payload,contentType,body:raw,type};
      return new Response(null,{status:batchRedirect,headers:{location:"/batch/forward"}});
    }
    return new Response(payload,{headers:{"Content-Type":contentType}});
  }
  let body:any;
  if(type.startsWith("multipart/related")){
    const boundary=type.split("boundary=")[1];
    const split=bytes.indexOf("--"+boundary,2);
    const metadata=bytes.subarray(bytes.indexOf("\r\n\r\n")+4,split-2).toString();
    const headers=bytes.indexOf("\r\n\r\n",split);
    const mime=/content-type: ([^\r]+)/i.exec(bytes.subarray(split,headers).toString())?.[1];
    const data=bytes.subarray(headers+4,bytes.lastIndexOf("\r\n--"+boundary)).toString("base64");
    body={meta:JSON.parse(metadata),data,mime};
  }else body=raw?JSON.parse(raw):null;
  calls.push({path,encodedPath:u.pathname,method:req.method,query:Object.fromEntries(u.searchParams),body,auth:req.headers.get("authorization")});
  if(path.endsWith("/broad/permissions") && req.method==="GET")
    return Response.json({permissions:[{...permissions[1],permissionDetails:[{extra:"x".repeat(32*1024*1024)}]}]});
  if(path.endsWith("/broad/copy"))return Response.json({...entry,extra:"x".repeat(32*1024*1024)});
  if(u.searchParams.get("q")?.includes("BROAD_FILES")){
    if(u.searchParams.has("pageToken"))return Response.json({files:[{...entry,id:"second"}]});
    return Response.json({files:[{...entry,owners:[{displayName:"Ada",extra:"x".repeat(32*1024*1024)}]}],nextPageToken:"continue +/"});
  }
  if(path.endsWith("/meta/permissions"))return metadataResponse(req.method==="GET"?
    {permissions:permissions.map(p=>({...p,extra:"@extra@"})),extra:"@extra@"}:{...permissions[1],extra:"@extra@"});
  const rich={...entry,extra:"@extra@",owners:[{emailAddress:"team@example.org",photo:"@extra@"}],
    shortcutDetails:{targetId:"dest",targetMimeType:"image/jpeg",extra:"@extra@"}};
  if((path.endsWith("/meta")&&u.searchParams.get("alt")!=="media")||path.endsWith("/meta/copy")||body?.name==="newmeta")
    return metadataResponse({...rich,...body});
  if(u.searchParams.get("q")?.includes("RICH_FILES"))return metadataResponse(u.searchParams.has("pageToken")?
    {files:[{...rich,id:"second"}]}:{files:[rich],nextPageToken:"continue +/",extra:"@extra@"});
  const failure=serviceError(body?.meta?.name??path);
  if(failure)return failure;
  for(const [id,status] of [["missing",404],["locked",403],["expired",401],["limited",429],["failed",500]] as const){
    if(path.includes("/"+id))return Response.json({error:{message:"Fixture failure"}},{status});
  }
  if(path.includes("/nobody/"))return new Response(null,{status:204});
  if(path.includes("/notjson/"))return new Response("{",{headers:{"content-type":"application/json"}});
  if(path.includes("/plainreply/"))return new Response(JSON.stringify({id:"created",permissions}),{headers:{"content-type":"text/plain"}});
  if(req.method==="GET"){
    if(path.endsWith("/several/permissions"))return Response.json({permissions:[...permissions,{id:"second",type:"anyone",role:"writer"}]});
    if(path.endsWith("/opaque/permissions"))return Response.json({permissions:[{id:"a+b/雪 #%?&",type:"anyone",role:"reader"}]});
    if(path.endsWith("/revoked/permissions"))return Response.json({permissions:[{id:"locked",type:"anyone",role:"reader"}]});
    if(path.endsWith("/nullbody")||path.endsWith("/nullbody/permissions"))return Response.json(null);
    if(path.endsWith("/badparents"))return Response.json({parents:"old"});
    if(path.endsWith("/mixed"))return Response.json({parents:[null,"old",7]});
    if(path.endsWith("/badlist/permissions"))return Response.json({permissions:{}});
    if(path.endsWith("/nullrow/permissions"))return Response.json({permissions:[...permissions,null]});
    if(path.endsWith("/utf16/permissions"))return Response.json({permissions:[{id:"role",role:"📖reader",type:"user"}]});
    if(path.endsWith("/norole/permissions"))return Response.json({permissions:[...permissions,{id:"last"}]});
    if(path.endsWith("/badrole/permissions"))return Response.json({permissions:[{id:"bad",role:42}]});
    if(path.endsWith("/mixed/permissions"))return Response.json({permissions:[{id:7,type:"anyone",allowFileDiscovery:1,role:"reader",displayName:42}]});
    if(path.endsWith("/blank/permissions"))return Response.json({permissions:[{id:"blank",emailAddress:"",domain:"acme",type:"domain",role:"reader"}]});
  }
  if(path.endsWith("/noid/permissions")&&req.method==="GET")return Response.json({permissions:[...permissions,{role:"reader"}]});
  if(path.includes("/noid")||body?.meta?.name==="noid"||body?.name==="noid")return Response.json({name:"Missing"});
  if(u.searchParams.get("q")?.includes("MALFORMED"))return Response.json({files:[entry,{name:"Missing"}]});
  if(path.endsWith("/typed/permissions"))return Response.json({id:42,type:"user",role:true,emailAddress:123,domain:["example.org"]});
  if(path.endsWith("/partial/permissions"))return Response.json({id:0});
  if(path.endsWith("/nullshare/permissions"))return Response.json(null);
  if(path.startsWith("/upload/")){
    if(body.meta.name==="broad-upload")return Response.json({id:"created",name:"Uploaded",extra:"x".repeat(10*1024*1024)});
    if(body.meta.name==="plainupload")return new Response(JSON.stringify(entry),{headers:{"content-type":"text/plain"}});
    if(body.meta.name==="typed")return Response.json({id:42,name:["one","two"],mimeType:true,webViewLink:123});
    if(body.meta.name==="nullupload")return Response.json(null);
    if(body.meta.name==="emptyupload")return new Response(null,{status:204});
    if(body.meta.name==="textupload")return new Response("Uploaded");
    if(body.meta.name==="brokenupload")return new Response("{",{headers:{"content-type":"application/json"}});
    if(body.meta.name==="bom-refused")return new Response("\ufeff"+JSON.stringify({error:{message:"Upload refused"}}),{status:403,headers:{"content-type":"application/json"}});
    if(body.meta.name==="refused-text")return new Response("No access",{status:403});
    if(body.meta.name==="share-refused")return Response.json({...entry,...body.meta,id:"locked"});
    if(body.meta.name==="fallback")return Response.json({id:"created",name:"",mimeType:""});
    if(body.meta.name==="bom")return new Response("\ufeff"+JSON.stringify({...entry,...body.meta}),{headers:{"content-type":"application/json"}});
    if(body.meta.name==="error")return Response.json({error:{message:"Upload refused"}},{status:403});
    return Response.json({...entry,...body.meta});
  }
  if(path.endsWith("/files") && req.method==="GET"){
    const q=u.searchParams.get("q")||"";
    const folder="application/vnd.google-apps.folder";
    const child={id:"child",name:"Shared",mimeType:folder};
    const alias={id:"shortcut",name:"Link",mimeType:"application/vnd.google-apps.shortcut",shortcutDetails:{targetId:"other",targetMimeType:folder}};
    const token=u.searchParams.get("pageToken");
    for(const [id,fields] of Object.entries(unusual)){
      if(q.includes("EDGE_"+id))return Response.json({files:[entry,{...entry,id,...fields}]});
    }
    if(q.includes("'branch' in parents")){
      if(token)return Response.json({files:[{...alias,shortcutDetails:{targetId:"branch",targetMimeType:folder}}]});
      return Response.json({files:[{...child,id:"folder/d/raw",name:"Parent"},alias],nextPageToken:"continue"});
    }
    if(q.includes("'folder/d/raw' in parents"))return Response.json({files:[entry,alias]});
    if(q.includes("'brokenBranch' in parents"))return Response.json({files:[child,{...child,id:"later"}]});
    if(q.includes("'later' in parents"))return Response.json({error:{message:"Lost access"}},{status:403});
    if(q.includes("'decimal' in parents"))return Response.json({files:[{...entry,id:1e-6,parents:[1e-7,1e-6],size:"100000000000000000000"}]});
    if(q.includes("ADVANCING")){
      const index=calls.filter((r:any)=>r.query?.q===q).length;
      return Response.json({files:[{...entry,id:"file"+index}],nextPageToken:index<4?"same +/=":null});
    }
    if(q.includes("LARGE_FILES"))return Response.json({files:[{...entry,id:123,name:9,starred:1,size:"1099511627776",owners:[{emailAddress:42}],parents:[null,false,3],webViewLink:45}],nextPageToken:token?null:7});
    if(q.includes("FILE_SIZES"))return Response.json({files:[0,"0","  +123MB","1.5","bad",42].map((size,i)=>({id:String(i),size}))});
    if(q.includes("STRING_LIST"))return Response.json({files:"oops"});
    if(q.includes("NULL_PAGE"))return Response.json(null);
    if(q.includes("INVALID_PAGE")&&!token)return Response.json({files:{},nextPageToken:"unused"});
    if(q.includes("NULL_FILE"))return Response.json({files:[null]});
    if(q.includes("INVALID_OWNER"))return Response.json({files:[entry,{id:"bad",owners:[null]}]});
    if(q.includes("BIGPAGE"))return Response.json(token?{files:[child,alias]}:{
      files:Array.from({length:1000},(_,i)=>({id:"row"+i,name:"File "+i})),nextPageToken:"last"
    });
    if(q.includes("PAGED")||q.includes("LATE_ERROR")){
      if(!token)return Response.json({files:[],nextPageToken:"skip + /?="});
      if(token==="skip + /?=")return Response.json({files:[entry],nextPageToken:"last"});
      if(q.includes("LATE_ERROR"))return Response.json({error:{message:"Later page unavailable"}},{status:403});
      return Response.json({files:[{...entry,id:"round",size:"1280"},{...entry,id:"end",size:"2304"}]});
    }
    if(q.includes("'tree' in parents")){
      if(q.includes("mimeType ="))return Response.json(token?{files:[alias]}:{files:[child],nextPageToken:"sub"});
      return Response.json({files:[]});
    }
    if(q.includes("'child' in parents"))return Response.json({files:[{id:"deep",name:"Child"},{id:"root",name:"Cycle",mimeType:folder}]});
    if(q.includes("'other' in parents"))return Response.json({files:[{id:"extra",name:"Extra"}]});
    if(q.includes("BOOM"))return Response.json({error:{message:"Bad query"}},{status:400});
    if(q.includes("EMPTY"))return Response.json({files:[]});
    if(u.searchParams.get("pageToken"))return Response.json({files:[child,alias]});
    return Response.json({files:[entry],nextPageToken:"second"});
  }
  if(path.endsWith("/export")||u.searchParams.get("alt")==="media"){
    if(/\/(cut|chunked|resume)$/.test(path))return brokenMedia.redirect(path.split("/").pop()!);
    if(path.endsWith("/zero"))return new Response(new Uint8Array());
    if(path.endsWith("/relocated"))return new Response(null,{status:302,headers:{location:"/drive/v3/files/doc?alt=media"}});
    if(path.endsWith("/signed"))return new Response(null,{status:307,headers:{location:storage.url.origin.replace("127.0.0.1","localhost")+"/download"}});
    if(path.endsWith("/refused"))return Response.json({error:{message:"Denied"}},{status:403});
    return new Response(new Uint8Array([0,1,2,255,0,13,10]));
  }
  if(path.endsWith("/broad"))return Response.json({...entry,mimeType:"application/vnd.google-apps.document",
    owners:[{displayName:"Ada",extra:"x".repeat(32*1024*1024)}]});
  if(path.endsWith("/split-name"))return Response.json({...entry,name:"Budget\ud800",description:"Extra\udfff"});
  if(path.endsWith("/bigsize"))return Response.json({...entry,size:"100000000000000000000",parents:[1e-6,1e-7]});
  for(const [id,fields] of Object.entries(unusual)){
    if(path.endsWith("/"+id))return Response.json({...entry,id,...fields});
  }
  if(path.endsWith("/badsize"))return Response.json({...entry,size:"unknown"});
  if(path.endsWith("/negsize"))return Response.json({...entry,size:"-1"});
  if(path.includes("/typedfile"))return Response.json({id:42,name:7,mimeType:true,parents:[false],webViewLink:123});
  if(path.includes("/ownerlist"))return Response.json({...entry,owners:{}});
  if(path.includes("/nullowner"))return Response.json({...entry,owners:[null]});
  if(path.endsWith("/prefixed"))return new Response("\ufeff"+JSON.stringify(entry),{headers:{"content-type":"application/json"}});
  for(const kind of ["document","spreadsheet","presentation","drawing","form"]){
    if(path.endsWith("/"+kind))return Response.json({...entry,id:kind,mimeType:"application/vnd.google-apps."+kind});
  }
  if(req.method==="DELETE")return new Response(null,{status:204});
  if(path.endsWith("/permissions"))return Response.json(body?{...body,id:"created"}:{permissions:path.includes("/empty/")?[]:permissions});
  if(path.endsWith("/empty"))return Response.json({id:"empty"});
  return Response.json({...entry,...body});
}});
const url=server.url.origin;
redirect(url,[api.files,api.permissions]);
const originalFetch=globalThis.fetch;
let batchUrl=url;
globalThis.fetch=((input,init)=>originalFetch(input==="https://www.googleapis.com/batch/drive/v3"?batchUrl+"/batch/drive/v3":input,init)) as typeof fetch;
mock.module("@googleapis/drive",()=>({drive:()=>api}));
const {registerGDriveCommands}=await import("../../src/plugins/google/gdrive/commands");
let count=0;
async function check(args:string[],options={}){
  await compareGoogle(registerGDriveCommands,["gdrive",...args],url+"/drive/v3",calls,options);
  count++;
}
try{
  const largeDir=mkdtempSync("/tmp/drive-large-"),target=largeDir+"/existing";
  writeFileSync(target,"previous output");
  await check(["download","broad","--output",target,"--export","pdf"]);
  assert.deepEqual(readFileSync(target),Buffer.from([0,1,2,255,0,13,10]));
  assert.equal(calls.length,2);
  await check(["put",target,"--name","broad-upload","--public"]);
  assert.deepEqual(calls.map((r:any)=>r.path),["/upload/drive/v3/files","/drive/v3/files/created/permissions"]);
  await check(["list","--query","BROAD_FILES","--json"]);
  assert.deepEqual(calls.map((r:any)=>r.query.pageToken),[undefined,"continue +/"]);
  await check(["copy","broad"]);
  await check(["unshare","broad","--anyone"]);
  assert.equal(calls.length,2);
  await check(["download","split-name","--output",target]);
  for(const args of [
    ["get","meta"],["get","meta","--json"],["copy","meta"],["rename","meta","Revised"],
    ["move","meta","dest"],["mkdir","newmeta"],["permissions","meta"],["share","meta","--anyone"],["unshare","meta","--anyone"],
    ["list","--query","RICH_FILES","--json"],["list","--query","RICH_FILES","--fields","target,parents,link"],
  ])await check(args);
  for(const flags of [[],["--recursive","--max-depth","1"]]){
    await check(["list","--query","ADVANCING","--limit","1005","--json",...flags]);
  }
  // Reversed parts with folded Content-IDs must still map to the right file.
  const batchWrites=()=>calls.flatMap((call:any)=>call.parts).filter(p=>p.method!=="GET");
  await check(["move","folded","same","--to","dest"]);
  assert.deepEqual(batchWrites().map(p=>p.path),["/drive/v3/files/folded"]);
  await check(["shortcut","deepshortcut","--parent","root"]);
  assert.equal(batchWrites().length,0);
  await check(["move","deepmove","deepdenied","deepquota","--to","dest"]);
  assert.deepEqual(batchWrites().map(p=>p.path.split("/").at(-1)),["deepmove","deepquota","deepquota"]);
  await check(["move","outerquota","same","--to","dest"]);
  assert.equal(calls.length,3);
  assert.deepEqual(batchWrites().map(p=>p.path),["/drive/v3/files/outerquota"]);
  await checkDestinations(check,["download","doc"]);
  await checkMedia(check,calls,id=>["download",id]);
  for(const id of ["nobody","notjson","plainreply","several","opaque","revoked"]){
    await check(["permissions",id]);
    await check(["unshare",id,"--anyone"]);
    await check(["unshare",id,"--permission-id","admin/a+b?%#"]);
    await check(["share",id,"--anyone"]);
  }
  // Compare the actual URL path and body for IDs that contain reserved
  // characters and links whose different ID markers compete.
  const refs=[
    "raw/d/no-link","unrelated/d/wrong?other=1","opaque+a/b?# %2F","A!*'()~","  spaces  ","é雪",
    "https://drive.google.com/drive/folders/parent.extra?x=3","https://drive.google.com/open?id=id-1.extra",
    "/document/d/first/file/d/second","/drawings/d/first/forms/d/second","/other/d/input/folders/dest",
    ...["file","spreadsheets","document","presentation","drawings","forms"].map(k=>"/"+k+"/d/file_1-A.more"),
  ];
  for(const id of refs){
    await check(["get",id,"--json"]);
    await check(["list","--recursive","--folder",id,"--max-depth","1"]);
    await check(["move",id,"--to","dest","--dry-run"]);
  }
  for(const id of ["opaque+a/b?# %2F","raw/d/no-link","/file/d/work.extra"]){
    for(const args of [
      ["copy",id],["rename",id,"New"],["trash",id],["permissions",id],
      ["share",id,"--anyone"],["unshare",id,"--permission-id","abc"],
      ["mkdir","New","--parent",id],["move",id,"destination"],["move",id,"--to","dest"],
      ["shortcut",id,"--parent","root"],["shortcut","doc","--parent",id],
    ])await check(args);
  }
  for(const folder of ["branch","brokenBranch","decimal"]){
    for(const flags of [[],["--json"],["--limit","1"],["--query","starred=true","--json"]]){
      await check(["list","--recursive","--folder",folder,"--follow-shortcuts",...flags]);
    }
  }
  for(const id of ["bigsize","badsize","negsize"]){
    await check(["get",id]);
    await check(["get",id,"--json"]);
  }
  for(const id of ["/document/d/first/file/d/second","/folders/target","/forms/d/first","/file/d/abc?other=id=second"]){
    await check(["share",id,"--anyone"]);
  }
  await check(["mkdir","New","--parent",""]);
  for(batchRedirect of [301,302,303,307,308]){
    await check(["move","doc","same","--to","dest"]);
    await check(["shortcut","doc","--parent","root"]);
  }
  batchRedirect=0;
  await check(["move","numbers","--to","dest","--dry-run"]);
  await check(["move","numbers","--to","dest"]);
  await check(["move","doc","quota","denied","missingpart","same","writebusy","--to","dest"]);
  for(const id of serviceErrorIds)await check(["get",id]);
  for(const [operation,status,chunked] of [["GET",401,false],["GET",200,true],["PATCH",200,false],["POST",503,true]] as const){
    const interrupted=await interruptedProvider(async req=>{
      const body=await req.text();
      const data=await originalFetch(url+"/batch/drive/v3",{method:"POST",headers:{"Content-Type":req.headers.get("content-type")!,Authorization:req.headers.get("authorization")!},body});
      return body.includes(operation+" /drive/")?{status,data,chunked}:{status:200,data,complete:true};
    });
    batchUrl=interrupted.origin;
    try{
      const args=operation==="POST"?["shortcut","doc","--parent","root"]:["move","doc","same","--to","dest"];
      await compareGoogle(registerGDriveCommands,["gdrive",...args],batchUrl+"/drive/v3",calls);
      if(calls.length!==(operation==="GET"?1:2))throw Error("unexpected Drive batch retry");
      count++;
    }finally{interrupted.stop();batchUrl=url;}
  }
  await check(["shortcut","doc","--parent","typedfolder"]);
  for(const id of ["typedfile","ownerlist","nullowner"]){
    await check(["copy",id]);
    await check(["move",id,"dest"]);
    await check(["rename",id,"new"]);
  }
  await check(["shortcut","--batch","-"],{stdin:"doc,root\nbadfiles,root\n"});
  await check(["shortcut","--batch","-","--chunk","1"],{stdin:"doc,root\nnullfile,root\n"});
  for(const args of [
    ["permissions","utf16"],
    ["move","upper","same","--to","dest"],
    ["move","withoutid","same","--to","dest","--dry-run"],
    ["move","quote","same","--to","dest","--dry-run"],
    ["move","nobody","--to","dest","--dry-run"],
    ...["nullbody","badparents","mixed"].map(id=>["move",id,"dest"]),
    ...["nullbody","badlist","nullrow","blank","norole","badrole","mixed"].flatMap(id=>[["permissions",id],["unshare",id,"--anyone"]]),
    ...["badfiles","badparents","nullfile","untitled","emptyid","numericid","nameless"].map(id=>["shortcut",id,"--parent","root"]),
    ...["No ID","Empty name"].map(name=>["shortcut","doc","--parent","root","--name",name]),
    ["move","mixed","noparents","--to","dest"],["move","mixed","noparents","--to","dest","--dry-run"],
  ])await check(args);
  for(const args of [
    ["list","--query","BIGPAGE","--limit","1001","--json"],
    ["folders","--query","BIGPAGE","--limit","-2"],
    ["list","--query","PAGED","--limit","2","--json"],
    ["list","--query","PAGED","--limit","1500"],
    ["list","--query","LATE_ERROR","--limit","1"],
    ["list","--query","LATE_ERROR","--limit","2"],
    ["list","--recursive","--query","LATE_ERROR","--limit","1"],
    ["list","--recursive","--query","PAGED","--limit","3","--max-depth","1"],
    ["list","--recursive","--query","PAGED","--limit","2","--max-depth","1","--json"],
    ["list","--recursive","--folder","tree","--query","starred=true","--follow-shortcuts","--max-depth","2","--json"],
    ["list","--limit","0x2","--fields","\ufeffBYTES,md5"],
    ["list","--recursive","--max-depth","0b10","--json"],
    ["list","--folder","https://drive.google.com/drive/folders/child"],
    ["list","--recursive","--folder",""],
    ["folders","--parent","https://drive.google.com/drive/folders/child"],
    ...["1.9","2files","0","-1","bad","2e3"].map(n=>["folders","--limit",n]),
    ["search","--query","PAGED","--limit","0o2","--json"],
    ["search","--query","a\\b","--folder","https://drive.google.com/drive/folders/child"],
    ["search","--query","budget","--type",""]
  ])await check(args);
  const link="https://drive.google.com/file/d/doc/view";
  const user="reader@example.org";
  const writes=[
    ["mkdir","test"],["mkdir","test","--parent","https://drive.google.com/drive/folders/parent"],
    ["move",link,"dest"],["move","doc","folder"],["rename",link,"New"],["trash","doc"],["copy",link],["copy","doc","--folder","dest","--name","Copy"],
    ["share",link,"--anyone"],["share","doc","--anyone","--allow-discovery"],
    ["share","doc","--domain","example.org","--role","writer"],
    ["share","doc","--group",user,"--message","Please review"],
    ["share","doc","--user",user,"--role","commenter","--notify","--message","Hello"],
    ["unshare","doc","--permission-id","abc"],["unshare",link,"--anyone"]
  ];
  for(const args of writes){
    await check(args);
    await check(args,{readOnly:true});
  }
  for(const args of [
    ["list","--query","MALFORMED"],["list","--query","MALFORMED","--recursive","--json"],
    ["get","noid"],["rename","noid","New"],["trash","noid"],["copy","noid"],["move","noid","folder"],
    ["mkdir","noid"],["permissions","noid"],["share","noid","--anyone"],
    ["get","doc"],["get","empty"],["get",link,"--json"],["get","empty","--json"],
    ["permissions",link],["permissions","empty"],["unshare","empty","--anyone"],
    ["permissions","failed"],["share","locked","--anyone"],["unshare","missing","--permission-id","abc"],
    ["copy","locked"],["trash","missing"],["rename","expired","New"]
  ])await check(args);
  for(const id of ["missing","failed","locked","expired","limited"])await check(["get",id]);
  for(const args of [
    ["share","doc"],["share","doc","--user",user,"--anyone"],["share","doc","--group",user,"--allow-discovery"],
    ["share","doc","--anyone","--role","owner"],["unshare","doc"],["unshare","doc","--anyone","--permission-id","abc"]
  ])await check(args,{invalid:true});
  for(const args of [
    ["list"],["list","--limit","1"],["list","--trash","--json"],["list","--query","EMPTY"],["list","--query","BOOM"],
    ["list","--folder","here","--query","starred=true","--order","name","--fields","bytes,md5, modified,mime,Target,link,path,parents,owners,bytes"],
    ["list","--recursive"],["list","--recursive","--max-depth","1","--json"],
    ["list","--recursive","--follow-shortcuts","--json"],["list","--recursive","--limit","2"],
    ["list","--recursive","--query","starred=true","--follow-shortcuts"],["list","--recursive","--query","BOOM"],
    ["list","--recursive","--folder","https://drive.google.com/drive/folders/child","--max-depth","2"],
    ["folders"],["folders","--parent","root","--query","starred=true"],["search","--query","company's"],
    ["search","--query","test","--folder","root","--type","text/plain","--json"]
  ])await check(args);
  for(const args of [["list","--max-depth","2"],["list","--recursive","--max-depth","0"],["list","--fields","x,y"],
    ["list","--limit","0"],["search","--query","test","--limit","1.5"]])await check(args,{invalid:true});
  const dir=mkdtempSync("/tmp/drive-"),out=dir+"/download";
  for(const id of ["typedfile","badmime","arraymime"]){
    for(const flags of [[],["--export","pdf"]]){
      writeFileSync(out,"existing");
      await check(["download",id,"--output",out,...flags]);
      assert.equal(calls.length,1,"Invalid MIME metadata must stop before fetching media");
      assert.equal(readFileSync(out,"utf8"),"existing");
    }
  }
  for(const id of Object.keys(unusual)){
    if(!["badmime","arraymime"].includes(id))await check(["download",id,"--output",out]);
    await check(["get",id]);
    await check(["list","--query","EDGE_"+id,"--json"]);
    await check(["list","--query","EDGE_"+id,"--fields","md5,bytes,modified,mime,parents,link"]);
  }
  await check(["list","--query","FILE_SIZES","--fields","bytes"]);
  for(const id of ["nullbody","ownerlist","nullowner"]){
    await check(["get",id]);
    writeFileSync(out,"existing");
    await check(["download",id,"--output",out]);
  }
  await check(["list","--query","FILE_SIZES","--json"]);
  await check(["get","typedfile"]);
  await check(["get","typedfile","--json"]);
  await check(["list","--query","LARGE_FILES","--fields","bytes,owners,parents,link"]);
  await check(["list","--query","INVALID_OWNER","--limit","1"]);
  await check(["list","--recursive","--query","INVALID_OWNER","--limit","1","--json"]);
  for(const q of ["INVALID_OWNER","NULL_FILE","INVALID_PAGE","STRING_LIST","NULL_PAGE","LARGE_FILES"]){
    await check(["list","--query",q]);
    await check(["list","--query",q,"--recursive","--json"]);
  }
  for(const [id,formats] of Object.entries({doc:["","pdf"],refused:[""],missing:[""],document:["","docx","png","pdf","odt","txt","html","rtf"],spreadsheet:["csv","xlsx","pdf","ods","tsv"],drawing:["svg","png","jpeg","pdf"],presentation:["pptx","pdf","odp","txt"],form:["","pdf"]})){
    for(const format of formats){
      if(existsSync(out))unlinkSync(out);
      await check(["download",id,"--output",out,...(format?["--export",format]:[])]);
    }
  }
  const csv=dir+"/first.csv";
  writeFileSync(csv,"one,two\n1,2\n");
  for(const args of [[],["--public"],["--convert","--name","second.csv","--folder","dest"],["--type","text/plain","--convert"],["--name","error"]]){
    await check(["put",csv,...args]);
  }
  await check(["put",csv,"--type","application/pdf","--convert"],{invalid:true});
  await check(["put",csv],{readOnly:true});
  for(const name of ["report.DOCX","report.doc","report.odt","report.html","report.rtf","sheet.XLS","sheet.xlsx","sheet.ods","slides.PPT","slides.pptx","slides.odp","table.tsv","report.HTM","empty.txt","photo.bin"]){
    const path=dir+"/"+name;
    writeFileSync(path,name==="empty.txt"?Buffer.alloc(0):Buffer.from([0,255,0,13,10,128,100]));
    await check(["put",path,...(name.endsWith(".bin")?[]:["--convert"])]);
  }
  for(const name of [...serviceErrorIds,"noid","fallback","bom","bom-refused","refused-text"])await check(["put",csv,"--name",name]);
  await check(["put",csv,"--name","plainupload","--public"]);
  await check(["put",csv,"--name","typed","--public"]);
  for(const name of ["typed","nullupload","emptyupload","textupload","brokenupload"])await check(["put",csv,"--name",name]);
  for(const id of ["typed","partial","nullshare"])await check(["share",id,"--anyone"]);
  for(const suffix of [".",".unknown",".csv."]){
    const path=dir+"/report"+suffix;
    writeFileSync(path,"sample");
    await check(["put",path,"--convert"],{invalid:true});
  }
  await check(["put",csv,"--name","share-refused","--public"]);
  for(const path of [dir+"/absent/document",csv+"/document"]){
    await check(["put",path],{invalid:true});
  }
  for(const path of [dir,dir+"/absent/document",csv+"/document",dir+"/"+"文".repeat(90)]){
    await check(["download","doc","--output",path]);
  }
  for(const id of ["relocated","signed","prefixed","zero","meta"]){
    if(existsSync(out))unlinkSync(out);
    await check(["download",id,"--output",out]);
    if(id==="signed" && calls.at(-1)?.auth!==false)throw Error("Drive token followed cross-origin redirect");
  }
  for(const args of [
    ["move"],["move","doc"],["move","--to","dest"],["move","doc","--batch","-"],
    ["move","doc","--to","folder","--chunk","101"],["move","--batch","-"],
    ["shortcut"],["shortcut","doc"],["shortcut","--batch","-"],["shortcut","doc","--batch","-"],
    ["shortcut","doc","--parent","root","--chunk","0"]
  ])await check(args,{invalid:true});
  await check(["shortcut","--batch","-"],{stdin:"\ufefftargetId,parentId,name\n\ufeffdoc,\ufeffroot, \ufeffExample\ufeff\n"});
  await check(["move","--batch",dir+"/absent.csv"],{invalid:true});
  await check(["move","--batch",dir],{invalid:true});
  for(const op of ["move","shortcut"]){
    for(const stdin of ["# ignored\n","id,parent\nwrong\n,folder\n# skip\ninvalid\n","bad\n".repeat(12)]){
      await check([op,"--batch","-"],{invalid:true,stdin});
    }
  }
  for(const args of [
    ["move","doc","same","--to","dest","--chunk","0x1","--dry-run"],
    ["move","doc","dest","--dry-run"],["move","doc","same","--to","dest"],["move","doc","denied","--to","dest"],
    ["move","doc","same","doc","--to","dest","--chunk","2"],["move","doc","same","--to","dest","--dry-run"],
    ["shortcut",link,"--parent","root"],["shortcut","doc","--parent","root","--name","Custom","--allow-duplicates"],
    ["shortcut","existing","--parent","root","--dry-run"],["shortcut","denied","--parent","root","--name","Custom"],
    ["shortcut","doc","--parent","blocked"],["shortcut","doc","--parent","doc"],["shortcut","deleted","--parent","root","--dry-run"]
  ])await check(args);
  await check(["move","--batch","-"],{stdin:"fileId,destFolderId\ndoc,dest\nsame,dest\n"});
  await check(["shortcut","--batch","-","--chunk","2"],{stdin:'targetId,parentId,name\ndoc,root,"test, sample"\nexisting,root\n'});
  await check(["shortcut","--batch","-"],{stdin:"doc,root\ndoc,root\n"});
  for(const accessLevel of ["readonly",""]){
    for(const args of [["copy","doc"],["mkdir","test"],["rename","doc","Other"],["put",csv],["move","doc","dest"],["move","doc","--to","dest"],["shortcut","doc","--parent","root"]]){
      await check(args,{accessLevel,invalid:true});
    }
    await check(["move","doc","dest","--dry-run"],{accessLevel});
    await check(["shortcut","doc","--parent","root","--dry-run"],{accessLevel});
  }
  console.log("Matched "+count+" Drive cases against Bun");
} finally{brokenMedia.stop();server.stop(true);storage.stop(true);}
