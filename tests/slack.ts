import {nestedMetadata,metadataResponse} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {brotliCompressSync,deflateRawSync,deflateSync,gzipSync} from "node:zlib";
import {messageDates,invalidMessageDates} from "./message-dates";
import {strict as assert} from "node:assert";
import {statSync,existsSync,mkdtempSync,writeFileSync,rmSync,readFileSync,readdirSync,mkdirSync} from "node:fs";
const https=process.argv.includes("--https");
assert(existsSync("/.dockerenv")&&(https?process.argv.includes("--hubs"):process.env.RUST_TEST_BIN));
const tls=https?{key:Bun.file(process.env.HOME+"/server.key"),cert:Bun.file(process.env.HOME+"/server.pem")}:undefined;
const home=mkdtempSync("/tmp/slack-"),token="xoxp-synthetic-slack",webhookUrl="https://hooks.slack.com/services/fixture/secret";
const importedToken=token+"-éÿ";
let expectedToken=token;
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PASSPHRASE:"synthetic slack fixture password",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
const init=Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:{...process.env}});
assert.equal(init.exitCode,0,init.stderr.toString());
const {updateVault}=await import("../../src/vault/vault");
await updateVault(v=>{
  v.config.profiles.slack=[{name:"demo"},{name:"hook"},{name:"reader",readOnly:true}];
  const creds={type:"token",token,teamName:"Fixture",userName:"alice",teamId:"T01"};
  v.credentials.slack={demo:creds,reader:creds,hook:{type:"webhook",webhookUrl,channelName:"news"}};
});
const {writePluginCache}=await import("../../src/config/plugin-cache");
const users=[
  {id:"U01",name:"alice",profile:{real_name:"Alice",email:"alice@example.org",title:"Owner",display_name:"Ali"},is_admin:true,is_owner:true},
  {id:"U02",name:"bob",is_restricted:true,real_name:"Bob",profile:{display_name:"Team",email:"bob@example.org"}},
  {id:"W03",name:"cam",profile:{display_name:"Team",email:"cam@example.org"}},
  {id:"USLACKBOT",name:"slackbot"},{id:"U04",name:"old",deleted:true}
];
const channels=[
  {id:"C01",name:"news",is_member:true,num_members:3,created:1700000000,topic:{value:"welcome"},purpose:{value:"events"}},
  {id:"G02",name:"secret",is_private:true,is_member:true},
  {id:"C03",name:"archive",is_archived:true}
];
let mode="",count=0;
const calls:any[]=[];
let native=false,active=0,peak=0;
function encoded(req:Request,data:Uint8Array,type:string) {
  assert.equal(req.headers.get("accept-encoding"),"gzip, deflate, br, zstd");
  const codec=mode.split(":")[1];
  const compress=({zstd:Bun.zstdCompressSync,gzip:gzipSync,deflate:deflateSync,raw:deflateRawSync,br:brotliCompressSync} as const)[codec];
  return new Response(compress(data),{headers:{"content-encoding":codec==="raw"?"deflate":codec,"content-type":type}});
}
function storage(req:Request){
  const u=new URL(req.url);
  calls.push(["cdn",u.pathname+u.search,req.headers.has("authorization")]);
  if(req.headers.has("authorization"))return new Response(null,{status:403});
  if(mode.startsWith("cdn:"))return encoded(req,Buffer.from([0,8,7,128,255]),"application/octet-stream");
  if(mode==="api-cross")return Response.json({ok:true,members:users});
  if(mode==="cdn-chain"&&u.pathname==="/signed")return new Response(null,{status:307,headers:{location:"/finished"}});
  if(mode==="cdn-return"){
    const location=(native||https)?"https://files.slack.com/returned":server.url.origin+"/storage/returned";
    return new Response(null,{status:303,headers:{location}});
  }
  if(mode==="cdn-denied")return new Response(null,{status:403});
  return new Response(new Uint8Array([0,8,7,128]));
}
const cdn=Bun.serve({hostname:"127.0.0.1",port:0,fetch:storage});
// Deliver headers and part of the promised body before closing the socket.
const interrupted=Bun.listen({hostname:"127.0.0.1",port:0,socket:{
  data(socket,data){
    const html=mode==="cut-canvas";
    assert.equal(/authorization:/i.test(data.toString()),html);
    socket.write(`HTTP/1.1 200 OK\r\nContent-Type: ${html?"text/html":"application/octet-stream"}\r\nContent-Length: 100\r\nConnection: close\r\n\r\npartial`);
    setTimeout(()=>socket.end(),80);
  }
}});
const names=["Report.pdf","report.PDF","a,b.csv","Cafe\u0301.pdf","Café.pdf","../sheet:1.txt","gone"];

const apiCut=await interruptedProvider(async req=>{
  const method=new URL(req.url).pathname.split("/").pop()!;
  calls.push([method,req.method,await req.text()]);
  const [,stop="chat.postMessage",failure]=mode.split(":");
  if(method===stop&&failure==="drop")return null;
  const data=method==="users.list"?{members:users}:method==="conversations.open"?{channel:{id:"D01"}}:
    {channel:"D01",ts:"171.123"};
  return {status:200,complete:method!==stop,chunked:method===stop&&failure==="chunked",data:{ok:true,...data}};
});
const server=Bun.serve({hostname:"127.0.0.1",port:https?443:0,tls,async fetch(req){
  const u=new URL(req.url);
  if(https&&u.hostname==="cdn.example.test")return storage(req);
  let path=u.pathname;
  if(https){
    if(u.hostname==="files.slack.com")path="/storage"+path;
    else if(u.href===webhookUrl)path="/webhook";
    else assert(u.hostname==="slack.com"&&path.startsWith("/api/"));
  }
  const method=path.replace("/api/",""),hook=method==="/webhook";
  if(method==="/storage/returned"){
    calls.push(["return",req.headers.has("authorization")]);
    if(req.headers.has("authorization"))return new Response(null,{status:403});
    return new Response("returned");
  }
  if(method.startsWith("/storage/")){
    assert.equal(req.headers.get("authorization"),"Bearer "+expectedToken);
    calls.push([method,req.method]);
    if(mode.startsWith("binary:")) return encoded(req,Buffer.from([0,8,7,128,255]),"application/octet-stream");
    if(mode.startsWith("canvas:")) return encoded(req,Buffer.from("<div class=quip-canvas-content><p>Compressed 🌿</p></div>"),"text/html");
    if(mode==="many-redirects"){
      const hop=Number(method.split("/").pop())||0;
      if(hop<24)return new Response(null,{status:307,headers:{location:String(hop+1)}});
    }
    if(mode==="cut"){
      const origin=(native||https)?"https://cdn.example.test":"http://localhost:"+interrupted.port;
      return new Response(null,{status:302,headers:{location:origin+"/cut"}});
    }
    if(mode.startsWith("cdn")){
      const origin=(native||https)?"https://cdn.example.test":cdn.url.origin.replace("127.0.0.1","localhost");
      return new Response(null,{status:302,headers:{location:origin+"/signed?file=letter%20one"}});
    }
    if(mode==="html-invalid")return new Response(new Blob(["<div class=quip-canvas-content><p>A",new Uint8Array([255]),"B</p></div>"]),{headers:{"content-type":"text/html"}});
    if(mode==="zero")return new Response(null,{status:204});
    if(mode==="batch"||mode==="batch-scope"){
      const index=Number(method.split("/").pop());
      peak=Math.max(peak,++active);
      await Bun.sleep(index?90:320);
      active--;
      return new Response(new Uint8Array([index,0,255]),{status:index===2?403:200});
    }
    if(mode==="redirect"&&method!=="/storage/final")return new Response(null,{status:302,headers:{location:"final"}});
    if(mode==="html"||mode==="html-file"||mode==="unused-file:files.info:size:deep")return new Response("<html><body><div class=quip-canvas-content><p>Hi <strong>there</strong></p></div></body></html>",{headers:{"content-type":"text/html"}});
    if(mode==="html-parameter")return new Response("<div class=quip-canvas-content><p>Résumé</p></div>",
      {headers:{"content-type":'text/html; name="résumé.html"'}});
    if(mode==="signin")return new Response("<html>sign in</html>",{headers:{"content-type":"text/html"}});
    if(Number(mode))return new Response("denied",{status:Number(mode)});
    return new Response(new Uint8Array([0,2,4,255,1]),{headers:{"content-type":"application/octet-stream"}});
  }
  const raw=await req.text(),p=hook?JSON.parse(raw):Object.fromEntries(new URLSearchParams(raw));
  calls.push([method,req.method,req.headers.get("content-type"),p,...(method==="chat.postMessage"?[raw]:[])]);
  assert.equal(req.headers.get("authorization"),hook?null:"Bearer "+expectedToken);
  if(hook)return new Response(mode?"invalid_payload":"ok",{status:mode?400:200});
  const ok=(data={})=>{
    if(mode.startsWith("unused-file:")){
      const [,target,key,kind]=mode.split(":");
      if(method===target){
        const copy=structuredClone(data) as any;
        const file=copy.file??copy.files?.[0]??copy.messages?.[0]?.files?.[0];
        file[key]="@unused@";
        const value=kind==="large"?'"'+"x".repeat(32*1024*1024)+'"':"[".repeat(620)+"1"+"]".repeat(620);
        return new Response(JSON.stringify({ok:true,...copy}).replace('"@unused@"',value),{headers:{"content-type":"application/json"}});
      }
    }
    if(mode==="large-nested:"+method){
      const large="x".repeat(32*1024*1024);
      const copy=structuredClone(data) as any;
      if(method==="files.info")copy.file.shares={private:large};
      if(method==="conversations.history")copy.messages[0].files[0].shares={private:large};
      if(method==="users.list")copy.members[0].profile.fields={custom:large};
      if(method==="conversations.create")copy.channel.properties={extra:large};
      return Response.json({ok:true,...copy});
    }
    if(mode==="large-file-info"&&method==="files.info")
      return Response.json({ok:true,extra:"x".repeat(32*1024*1024),...data});
    if(mode.startsWith("extra:")){
      // Include unused metadata on the envelope, individual entries and
      // nested structures such as user profiles, file objects and cursors.
      const body=JSON.stringify({ok:true,...data},(_,value)=>
        value&&typeof value==="object"&&!Array.isArray(value)?{...value,extra:"@meta@"}:value);
      const extra=mode==="extra:deep"?"[".repeat(620)+"0"+"]".repeat(620):
        mode==="extra:split"?'"\\ud800"':"1e400";
      return new Response(body.replaceAll('"@meta@"',extra),{headers:{"content-type":"application/json"}});
    }
    return Response.json({ok:true,...data});
  };
  if(mode.startsWith("denied:")){
    const [,target,key]=mode.split(":");
    if(method===target){
      const body={ok:false,error:"missing_scope",needed:method==="files.info"?"files:read":"chat:write",[key]:"@extra@"};
      return metadataResponse(body);
    }
  }
  if(mode==="scope-meta"&&method==="files.info")return metadataResponse({ok:false,extra:"@extra@",error:"missing_scope",needed:"files:read"});
  const fail=(error:string)=>Response.json({ok:false,error,needed:"users:read"});
  if(mode.startsWith("compressed:"))return encoded(req,Buffer.from(JSON.stringify({ok:true,members:users})),"application/json");
  if(mode.startsWith("reply:")){
    const [target,data]=JSON.parse(mode.slice(6));
    if(method===target)return ok(data);
  }
  if(mode==="large-receipt")return ok({extra:"a".repeat(32*1024*1024),channel:"C01",ts:"171.123"});
  if(mode==="receipt-scope")return metadataResponse({ok:false,extra:"@extra@",error:"missing_scope",needed:"chat:write"});
  if(mode==="receipt-meta"){
    const base={ok:true,extra:"@extra@"};
    if(method==="chat.postMessage")return metadataResponse({...base,channel:p.channel,ts:"171.123"});
    if(method==="conversations.open")return metadataResponse({...base,channel:{id:"D01",extra:"@extra@"}});
    if(method==="conversations.create")return metadataResponse({...base,channel:{id:"C09",name:p.name,extra:"@extra@",is_member:true,topic:{value:"welcome",extra:"@extra@"}}});
    if(method==="conversations.setPurpose")return metadataResponse(base);
    if(method==="canvases.create")return metadataResponse({...base,canvas_id:"F000002"});
  }
  if(mode==="deep-receipt")return ok({channel:"C01",ts:"171.123",extra:nestedMetadata});
  if(mode==="api-cross"){
    const origin=(native||https)?"https://cdn.example.test":cdn.url.origin.replace("127.0.0.1","localhost");
    return new Response(null,{status:303,headers:{location:origin+"/users"}});
  }
  if(mode.startsWith("api-move:")){
    if(method==="users.list")return new Response(null,{status:Number(mode.split(":")[1]),headers:{location:"/api/forwarded"}});
    if(mode.endsWith(":retry")&&calls.length===2)return new Response(null,{status:429,headers:{"retry-after":"0.001"}});
    return ok({members:users});
  }
  if(mode==="invalid-byte")return new Response(new Blob(['{"ok":true,"members":[{"id":"U01","name":"A',new Uint8Array([255]),'B"}]}']),{headers:{"content-type":"application/json"}});
  if(mode==="empty")return new Response(null,{status:204});
  if(mode==="empty-forbidden")return new Response("",{status:403});
  if(mode==="empty-json")return new Response("",{headers:{"content-type":"application/json"}});
  if(mode==="public-scope"&&method==="conversations.list")return ok({channels:[{id:"C99",name:"public"}]});
  if(mode==="public-scope"&&method==="conversations.history"&&p.channel==="C99")return fail("missing_scope");
  if(mode==="scope:"+method)return Response.json({ok:false,error:"missing_scope",needed:"files:read"});
  if(mode.startsWith("error:"))return fail(mode.slice(6));
  if(mode==="limit"||mode==="retry"&&calls.length===1)return new Response("later",{status:429,headers:{"retry-after":"0.001"}});
  if(mode==="http")return new Response("bad",{status:403});
  if(mode==="partial"&&["conversations.leave","conversations.kick","conversations.setPurpose"].includes(method)
      &&(p.channel==="G02"||p.user==="U02"||method.endsWith("setPurpose")))return fail("restricted_action");
  if(mode.startsWith("tabs:")&&method==="conversations.info"&&!p.include_num_members)
    return ok({channel:{properties:JSON.parse(mode.slice(5))}});
  if(mode==="stuck-members"&&method==="conversations.members")
    return ok({members:["U01"],response_metadata:{next_cursor:"stuck"}});
  if(mode.startsWith("paginate:")&&method===mode.slice(9)){
    const index=calls.filter(c=>c[0]===method&&c[3].channel===p.channel).length-1;
    const response_metadata={next_cursor:[42,"same +=","same +=",null][index]};
    if(method==="users.list")return ok({members:[users[index]],response_metadata});
    if(method==="conversations.list"||method==="users.conversations")return ok({channels:index<3?[channels[index]]:[],response_metadata});
    if(method==="conversations.members")return ok({members:[users[index].id],response_metadata});
    const message={ts:"170406720"+(index+2)+".000001",text:"Page "+index,user:"U01",
      files:[{id:"F00000"+index,name:"report.bin",url_private_download:"https://files.slack.com/path"}]};
    return ok({messages:[method==="conversations.replies"?{...message,thread_ts:p.ts}:message],response_metadata});
  }
  const page=(name:string,rows:any[])=>ok({[name]:p.cursor?rows.slice(2):rows.slice(0,2),response_metadata:{next_cursor:p.cursor?"":mode==="cursor"?" p+2= ":"p2"}});
  const root={type:"message",ts:"1704067201.000001",text:"Hi <@U02> &amp; welcome",user:"U01",reply_count:1,
    files:[{id:"F000001",name:"report.bin",size:5,mimetype:"application/octet-stream"}]};
  if(mode.startsWith("history:"))Object.assign(root,JSON.parse(mode.slice(8)));
  if(mode.startsWith("collection:")){
    const [,target,key,kind]=mode.split(":");
    if(method===target)return ok({[key]:kind==="null"?[null]:{},response_metadata:{next_cursor:p.cursor?"":"later"}});
  }
  if(mode==="bad-list"&&method==="users.conversations")return ok({channels:{}});
  if(mode==="null-list"&&method==="users.conversations")return ok({channels:[null]});
  if(mode==="null-history"&&method==="conversations.history")return ok({messages:[null]});
  if(mode==="null-replies"&&method==="conversations.replies")return ok({messages:[null]});
  if(mode==="null-search"&&method==="search.messages")return ok({messages:{matches:[null]}});
  if(mode==="search-object"&&method==="search.messages")return ok({messages:{matches:{}}});
  if(mode==="bad-page"&&method==="conversations.history")return ok({messages:{},response_metadata:{next_cursor:p.cursor?"":"later"}});
  if(mode==="bad-replies"&&method==="conversations.replies")return ok({messages:{}});
  if(mode==="bad-search"&&method==="search.messages")return ok({messages:{matches:[{ts:root.ts,channel:{id:"C01"},files:[null]}]}});
  if(mode.startsWith("cache-"))root.text=mode==="cache-incomplete"?"<@U99|unfinished":"<@W9|guest>";
  if(mode==="batch"||mode==="batch-scope")root.files=names.map((name,i)=>({id:"F00000"+i,name,size:3,mimetype:"text/plain",
    ...i===6?{mode:"tombstone"}:mode==="batch-scope"&&i===4?{}:{url_private_download:"https://files.slack.com/"+i}}));
  if(mode==="linked")Object.assign(root.files[0],{url_private_download:"https://files.slack.com/path"});
  if(mode==="skipped")root.files=["external","hidden_by_limit","tombstone"].map((mode,i)=>({...root.files[0],id:"F00000"+i,mode}));
  const reply={type:"message",ts:"1704067202.000002",thread_ts:root.ts,text:"Hello",user:"U02"};
  if(mode==="reverse-replies" && method==="conversations.replies"){
    // The parent and its reply arrive on separate pages, newest first.
    const parent={ts:"1704067203.000001",text:"Shared update",user:"U01"};
    const child={...reply,ts:"1704067204.000001",thread_ts:parent.ts,
      files:[{id:"F000003",name:"thread-only.bin",mode:"external"}]};
    if(p.limit==="1")return fail("missing_scope");
    return p.cursor?ok({messages:[parent]}):ok({messages:[child],response_metadata:{next_cursor:"next"}});
  }
  if(mode.startsWith("date:")){
    const created=JSON.parse(mode.slice(5));
    const file={id:"F000002",filetype:"quip",name:"Draft",created,updated:"1704000000.125"};
    if(method==="files.list")return ok({files:[file,{filetype:"quip",title:"Untitled"}],paging:{pages:2}});
    if(method==="files.info")return ok({file});
    const channel={...channels[0],created};
    if(method==="conversations.list")return page("channels",[channel]);
    if(method==="conversations.info")return ok({channel});
  }
  if(mode==="mixed-conversations"||mode==="mixed-file-scope"){
    if(method==="users.conversations")return page("channels",[
      {id:"D00",is_im:1,user:"USLACKBOT"},{id:"D01",is_im:1,user:"U02"},
      {id:"G02",name:"secret",is_private:1},{id:"G03",name:"group",is_mpim:1,is_private:1}
    ]);
    if(method==="conversations.list")return ok({channels:[{id:"C99",name:"public"}]});
    if(method==="conversations.history"){
      const files=p.channel==="D01"?root.files:[{id:"F000003",name:"external.txt",mode:"external"}];
      return ok({messages:[{...root,files,reply_count:p.channel==="C99"?1:0}]});
    }
    const needed=({"conversations.replies":"channels:history","search.messages":"search:read",
      "files.info":mode==="mixed-file-scope"?"files:read":undefined})[method];
    if(needed)return Response.json({ok:false,error:"missing_scope",needed});
  }
  if(mode==="direct-history"){
    if(method==="users.conversations")return ok({channels:[{id:"D01",is_im:true,user:"U02"}]});
    if(method==="conversations.history")return ok({messages:[{...root,reply_count:0}]});
    if(method==="search.messages")return ok({messages:{matches:[]}});
  }
  if(mode==="busy-thread"||mode==="json-thread"){
    const old="1704000000.000001";
    if(method==="conversations.replies" && p.ts===old)
      return ok({messages:[{ts:old,user:"U02",text:"Older parent",files:[{id:"F000099",name:"older.txt",permalink:"x".repeat(mode==="json-thread"?2048:256*1024)}]}]});
    if(method==="search.messages"){
      const matches=Array.from({length:100},(_,i)=>({
        ts:(1704067300+(Number(p.page)-1)*100+i)+".000001",channel:{id:"C01"},user:"U01",text:"Reply",
        permalink:"https://team.slack.com/archives/C01/p1?thread_ts="+old
      }));
      return ok({messages:{paging:{pages:10},matches}});
    }
  }
  if(mode.startsWith("pages:")){
    const kind=mode.slice(6);
    const pages=kind==="fraction"?2.9:kind==="string"?" 2 ":kind==="changed"&&p.page==="1"?"101":2;
    if(method==="files.list")return ok({paging:{pages},files:[
      {filetype:"quip",id:"F00000"+p.page,title:"Page "+p.page,user:"U01",updated:100+Number(p.page)}
    ]});
    if(method==="search.messages"){
      if(p.page==="2"&&kind==="rate")return fail("ratelimited");
      if(p.page==="2"&&kind==="scope")return fail("missing_scope");
      const ts="170406721"+p.page+".000001";
      const file={id:"F00000"+p.page,name:"old-"+p.page+".pdf",mode:"external"};
      return ok({messages:{paging:{pages},matches:[{ts,channel:{id:"C01"},user:"U01",text:"Older thread",
        permalink:"https://team.slack.com/archives/C01/p"+ts.replace(".","")+"?thread_ts=1704000000.000001",files:[file]}]}});
    }
    if(method==="conversations.replies"&&p.limit==="1"){
      if(kind==="parent-scope")return fail("missing_scope");
      if(kind==="unavailable")return fail("thread_not_found");
      if(kind==="markup")return ok({messages:[{ts:p.ts,text:"&lt;@U01&gt;\ufeffposted\u0085here &amp;amp; read this <#C01> now",
        bot_profile:{name:"News"},files:[{id:"F000099",name:"older.txt"}]}]});
      return ok({messages:[{ts:p.ts,text:"Parent",user:"U02"}]});
    }
  }
  if(mode.startsWith("replies:")){
    root.files=[];
    root.reply_count=JSON.parse(mode.slice(8));
    if(method==="search.messages")return fail("missing_scope");
    if(method==="conversations.replies")return ok({messages:[root,{...reply,ts:" 1704067202.000002 ",
      files:[{id:"F000005",name:"thread-only.bin",url_private_download:"https://files.slack.com/path"}]}]});
  }
  if(mode==="reply-file")Object.assign(reply,{files:[{id:"F000003",name:"report.bin",mode:"external"}]});
  if(mode==="renamed"&&method==="users.conversations")
    return page("channels",[...channels.slice(0,2),{...channels[0],name:"updates"}]);
  if(mode==="public-renamed"&&method==="conversations.list")
    return page("channels",[{...channels[0],name:"other"},{id:"C99",name:"public"},{id:"C99",name:"updates"}]);
  if(mode==="public-renamed"&&method==="conversations.history"&&p.channel==="C99")return fail("missing_scope");
  if(mode==="member-scope"&&method==="conversations.replies")return fail("missing_scope");
  switch(method){
    case "users.conversations":return page("channels",channels.slice(0,2));
    case "conversations.history":return mode==="gone"?fail("channel_not_found"):ok({messages:p.channel==="C01"?[root]:[]});
    case "conversations.replies":return mode==="lost"?fail("thread_not_found"):ok({messages:[root,reply]});
    case "search.messages":return mode==="scope"?fail("missing_scope"):ok({messages:{matches:[{...reply,channel:{id:"C01"}}],paging:{pages:1}}});

    case "canvases.create":case "conversations.canvases.create":return ok({canvas_id:"F000002"});
    case "canvases.access.set":case "canvases.access.delete":return mode==="access"&&p.channel_ids?fail("missing_scope"):ok();
    case "canvases.edit":case "canvases.delete":return ok();
    case "files.list":return ok({files:[{filetype:"quip",id:"F000002",title:"Report",user:"U01",updated:100,created:80,permalink:"https://team.slack.com/docs/T01/F000002"},
      {filetype:"quip",id:"F000003",title:"Two",user:"U02",updated:110,linked_channel_id:"G02"},{filetype:"txt",id:"F000004"}]});
    case "files.info":
      if(mode==="batch-scope")return Response.json({ok:false,error:"missing_scope",needed:"files:read",provided:"channels:history"});
      if(mode.startsWith("info:"))return ok(JSON.parse(mode.slice(5)));
      if(mode.startsWith("name:"))return ok({file:{id:p.file,name:mode.slice(5),url_private_download:"https://files.slack.com/path"}});
      if(mode==="bad-link")return ok({file:{id:p.file,name:"bad.bin",url_private_download:"not a URL"}});
      if(mode==="scope-list")return Response.json({ok:false,error:"missing_scope",needed:"files:read,channels:read",provided:"chat:write"});
      if(mode==="scope-empty")return Response.json({ok:false,error:"missing_scope"});
      if(mode==="html-file")return ok({file:{id:p.file,name:"page.html",mimetype:"text/html",url_private_download:"https://files.slack.com/path"}});
      return ok({file:{id:p.file,name:"report.bin",title:"Report",size:5,mimetype:"application/octet-stream",mode:mode==="external"?"external":"hosted",
      filetype:p.file==="F000002"?"quip":"binary",permalink:"https://team.slack.com/files/U01/"+p.file,
      ...mode==="external"?{}:{url_private_download:mode==="foreign"?"https://example.invalid/elsewhere":"https://files.slack.com/path"}}});
    case "auth.test":return ok({team:" Test & Team ",url:"https://team.slack.com/",team_id:"T01",user:"alice",user_id:"U01"});
    case "users.list":return page("members",users);
    case "users.info":case "users.lookupByEmail":{
      const user=users.find(u=>u.id===p.user||p.email&&p.email.toLowerCase()===u.profile?.email);
      return user?ok({user}):fail(p.email?"users_not_found":"user_not_found");
    }
    case "conversations.list":return page("channels",channels.filter(c=>(p.exclude_archived==="false"||!c.is_archived)&&(p.types!=="private_channel"||c.is_private)));
    case "conversations.info":if(!p.include_num_members)return ok({channel:{properties:mode==="none"?{}:{canvas:{file_id:"F000002"},tabs:[{type:"canvas",data:{file_id:mode==="many"?"F000003":"F000002"}}]}}});
      return channels.some(c=>c.id===p.channel)?ok({channel:channels.find(c=>c.id===p.channel)}):fail("channel_not_found");
    case "conversations.open":return ok({channel:{id:"D01"}});
    case "chat.postMessage":return ok({channel:p.channel,ts:"171.123"});
    case "conversations.create":return ok({channel:{id:"C09",name:p.name,is_member:true,is_private:p.is_private==="true"}});
    case "conversations.rename":return ok({channel:{...channels[0],name:p.name}});
    case "conversations.members":return page("members",["U02","U01","U09"]);
    case "conversations.setTopic":case "conversations.setPurpose":case "conversations.invite":case "conversations.kick":
    case "conversations.leave":case "conversations.archive":case "conversations.unarchive":return ok();
    default:throw Error(method);
  }
}});
const folder=home+"/downloads";
async function run(args:string[],input:string,rust:boolean,channel?:string,env=process.env){
  native=rust;peak=0;
  calls.length=0;
  rmSync(env.AGENTIO_HOME+"/cache/slack",{force:true,recursive:true});
  if(mode.startsWith("cache-")){
    const hours=["cache-fresh","cache-local"].includes(mode)?0.5:mode==="cache-expired"?25:2;
    const fetched=new Date(Date.now()-hours*3600000);
    await writePluginCache("slack","T01:U01","directory",{
      fetchedAt:mode==="cache-local"?fetched.toString():fetched.toISOString(),
      users:{U01:{name:"cached-alice"},U02:{name:"cached-bob"},...(mode==="cache-null"?{W9:null}:{})}
    });
  }
  rmSync(folder,{force:true,recursive:true});
  mkdirSync(folder);
  if(mode==="existing-named"){
    writeFileSync(folder+"/report.bin","old",{mode:0o640});
    writeFileSync(folder+"/manifest.json","old",{mode:0o600});
    writeFileSync(folder+"/manifest.csv","old",{mode:0o640});
  }
  if(mode==="manifest-dir")mkdirSync(folder+"/manifest.json");
  if(mode==="signin"||mode==="scope-list"||mode==="html-parameter")writeFileSync(folder+"/report.bin","keep this file");
  if(mode==="blocked")writeFileSync(folder+"/file","original");
  const output=folder+"/custom.bin";
  const prior=mode==="overwrite"?(()=>{
    writeFileSync(output,"old",{mode:0o640});
    return statSync(output);
  })():undefined;
  const cmd=https?[...(rust?["./target/release/agentio"]:["bun","../src/index.ts"]),...args]:rust?[process.env.RUST_TEST_BIN!,"--exact","slack::fixture","--ignored","--nocapture"]:
    ["bun","--preload","./tests/slack-preload.ts","../src/index.ts",...args];
  // Canvas deletion requires terminal input. Keep stdout and stderr separate
  // so the comparison also checks the prompt, cancellation and receipt.
  const prompt=input&&args[1]==="canvases"&&args[2]==="delete";
  const terminal=()=>{
    assert(cmd.every(arg=>/^[\w.\/:=-]+$/.test(arg)));
    for(const stream of ["out","err"])rmSync(home+"/"+stream,{force:true});
    return ["script","-qec","exec "+cmd.join(" ")+" >"+home+"/out 2>"+home+"/err","/dev/null"];
  };
  const child=Bun.spawn(prompt?terminal():cmd,{env:https?env:{...env,SLACK_CASE:JSON.stringify(args),SLACK_FIXTURE:mode.startsWith("cut-api")?apiCut.origin:server.url.origin,
    SLACK_FILES_FIXTURE:mode==="cut-canvas"?"http://127.0.0.1:"+interrupted.port:undefined,
    SLACK_CDN_FIXTURE:mode==="cut"?"http://127.0.0.1:"+interrupted.port:cdn.url.origin},
    stdin:channel!==undefined?"pipe":input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  async function diagnostics(){
    if(channel===undefined)return new Response(child.stderr).text();
    child.stdin.write(input);
    await child.stdin.flush();
    let output="",sent=false;
    for await(const part of child.stderr){
      output+=Buffer.from(part).toString();
      if(!sent&&output.includes("? Channel name: ")){
        sent=true;
        child.stdin.write(channel+"\n");
        await child.stdin.end();
      }
    }
    assert(sent,output);
    return output;
  }
  const [code,stdout,diagnostic]=await Promise.all([child.exited,new Response(child.stdout).text(),diagnostics()]);
  const text=prompt?readFileSync(home+"/out","utf8"):stdout;
  const stderr=prompt?readFileSync(home+"/err","utf8"):diagnostic;
  if(prior){
    assert.equal(statSync(output).ino,prior.ino,"existing file replaced by "+(rust?"Rust":"Bun"));
    assert.equal(statSync(output).mode,prior.mode);
  }
  let err=stderr;
  if(mode==="batch"||mode==="batch-scope"){
    // Six downloads must free at least three slots before the seventh
    // file (a tombstone) is visited. A dry run lists all seven in order.
    const order=Array.from(err.matchAll(/^\[(\d+)\]/gm),match=>Number(match[1]));
    if(args.includes("--dry-run"))assert.deepEqual(order,[1,2,3,4,5,6,7]);
    else assert(order.indexOf(7)>=3,JSON.stringify(order));
    // Completions race, but the requests and progress records must all match.
    const writes=calls.filter(c=>c[0].startsWith("/storage/")).sort();
    calls.splice(0,calls.length,...calls.filter(c=>!c[0].startsWith("/storage/")),...writes);
    err=err.split("\n").sort().join("\n");
    if(!args.includes("--dry-run"))assert.equal(peak,4);
  }
  const out=rust&&!https?text.split("BEGIN OUTPUT\n")[1]:text;
  assert(out!==undefined&&![token,webhookUrl].some(s=>out.includes(s)||err.includes(s)),err);
  return {code,out,err,calls:calls.slice(),saved:readdirSync(folder).sort().map(p=>{
    const file=folder+"/"+p,stat=statSync(file);
    return [p,stat.mode&0o777,stat.isDirectory()?null:readFileSync(file,"hex")];
  })};
}
async function compare(args:string[],scenario="",ok=true,profile="demo",input=""){
  mode=scenario;
  const cmd=["slack",...args,"--profile",profile];
  const expected=await run(cmd,input,false),actual=await run(cmd,input,true);
  try{assert.deepEqual(actual,expected);assert.equal(expected.code===0,ok)}
  catch(e){console.error(cmd,scenario,expected,actual);throw e}
  count++;
}
const canvasInfo={filetype:"quip",id:"F000002",title:"Report"};
const canvasReply=(fields:object)=>"reply:"+JSON.stringify(["files.info",{file:{...canvasInfo,...fields}}]);
for(const answer of ["yes\n","no\n"]){
  await compare(["canvases","delete",canvasInfo.id],canvasReply({}),true,"demo",answer);
  assert.deepEqual(calls.map(c=>c[0]),answer==="yes\n"?["files.info","canvases.delete"]:["files.info"]);
}
for(const bad of [{toString:null},["a",{toString:false}]]){
  for(const field of [{title:bad},{title:"",id:bad},{name:bad,title:null}]){
    await compare(["canvases","delete",canvasInfo.id],canvasReply(field),false,"demo","yes\n");
    assert.deepEqual(calls.map(c=>c[0]),["files.info"]);
  }
}
// A non-ASCII parameter must not hide an HTML sign-in response.
// Canvas downloads, on the other hand, require this media type.
await compare(["canvases","get","F000002","--json"],"html-parameter");
for(const target of [folder,folder+"/report.bin"]){
  await compare(["download","F000001","--out",target],"html-parameter",false);
  assert.equal(readFileSync(folder+"/report.bin","utf8"),"keep this file");
}
await compare(["attachments","--since","2024-01-01","--until","2024-01-02","--out",folder,"--json"],"html-parameter",false);
const rejectedHtml=JSON.parse(readFileSync(folder+"/manifest.json","utf8")).find(row=>row.fileId==="F000001");
assert.equal(rejectedHtml.status,"failed");
assert.match(rejectedHtml.error,/sign-in page/);
assert(!existsSync(rejectedHtml.savedPath));
const replyFor=(method:string,data:object)=>"reply:"+JSON.stringify([method,data]);
const sendTo=(key:string)=>["send","hello","--channel",key];
for(const bad of [{toString:null},["a",{toString:false}]]){
  // A label failure after opening a DM must prevent posting. A receipt
  // failure after posting must preserve the lines already printed.
  await compare(sendTo("U01"),replyFor("users.info",{user:{id:"U01",name:bad}}),false);
  assert.deepEqual(calls.map(c=>c[0]),["users.info","conversations.open"]);
  for(const field of ["channel","ts"]){
    await compare(sendTo("D01"),replyFor("chat.postMessage",{channel:"D01",ts:"171.123",[field]:bad}),false);
    assert.deepEqual(calls.map(c=>c[0]),["chat.postMessage"]);
  }
}
for(const id of [undefined,null,42,false,["U01"],{}, {toString:null}]){
  const valid=!(id&&typeof id==="object"&&Object.hasOwn(id,"toString"));
  await compare(sendTo("U01"),replyFor("users.info",{user:{id,name:"alice"}}),valid);
  await compare(sendTo("U01"),replyFor("conversations.open",{channel:{id}}),valid);
  await compare(sendTo("#news"),replyFor("conversations.list",{channels:[{id,name:"news"}]}),valid);
  await compare(sendTo("@alice"),replyFor("users.list",{members:[users[0],{id,name:"alice"}]}),false);
  assert.deepEqual(calls.map(c=>c[0]),["users.list"]);
}
if(process.argv.includes("--hubs")){
  const {compareSlackHubs}=await import("./slack-hubs");
  try{
    await compareSlackHubs(home,folder,async(args,scenario,input,native,env)=>{
      mode=scenario;
      return run(args,input,native,undefined,env);
    },https?compare:undefined);
  }finally{
    apiCut.stop();
    interrupted.stop(true);
    cdn.stop(true);
    server.stop(true);
    rmSync(home,{recursive:true,force:true});
  }
  process.exit(0);
}
// A change receipt uses the returned canvas ID. An unprintable receipt
// must not repeat a change, and JSON never needs to format the title.
const badCanvasField={toString:null};
for(const [field,listOk,receiptOk] of [
  [{id:"F000099",title:"Returned"},true,true],
  [{title:null,name:"Fallback",linked_channel_id:42,permalink:["link"]},true,true],
  [{id:15,title:123,permalink:456},true,true],
  [{title:badCanvasField},false,false],
  [{id:[badCanvasField]},false,false],
  [{permalink:badCanvasField},false,false],
  [{linked_channel_id:badCanvasField},false,true],
] as const){
  for(const flags of [[],["--json"]]){
    const listing={files:[canvasInfo,{...canvasInfo,...field}]};
    await compare(["canvases","list",...flags],"reply:"+JSON.stringify(["files.list",listing]),listOk||!!flags.length);
    for(const action of [["delete",canvasInfo.id,"--yes"],["rename",canvasInfo.id,"New"]]){
      await compare(["canvases",...action,...flags],canvasReply(field),receiptOk||!!flags.length);
      assert.deepEqual(calls.map(c=>c[0]),action[0]==="delete"?
        ["files.info","canvases.delete"]:["canvases.edit","files.info"]);
    }
  }
}
// Only diagnostic fields matter on rejection. A missing scope must stop
// the command even when Slack echoes data too deep for a normal receipt.
for(const [method,args,field] of [
  ["chat.postMessage",["send","hello","--channel","C01"],"ts"],
  ["conversations.open",["send","hello","--channel","U01"],"channel"],
  ["files.info",["download","F000001","--json","--out",folder],"file"],
] as const){
  for(const key of [field,"needed","error"]){
    await compare([...args],"denied:"+method+":"+key,false);
    assert.equal(calls.at(-1)[0],method);
    assert.equal(calls.filter(c=>c[0]===method).length,1);
    assert.deepEqual(readdirSync(folder),[]);
  }
}
// Imported credentials may contain bytes that Fetch accepts but new setup rejects.
await updateVault(v=>{
  v.config.profiles.slack.push({name:"imported"});
  v.credentials.slack.imported={...v.credentials.slack.demo,token:importedToken};
});
expectedToken=importedToken;
for(const scenario of ["","api-move:307","api-move:303:retry","api-cross","error:invalid_auth","scope:users.list"]){
  await compare(["users","list","--json"],scenario,!scenario.startsWith("error:")&&!scenario.startsWith("scope:"),"imported");
}
const importedFile=["download","F000001","--json","--out",folder];
for(const scenario of ["signin","403","cdn-return","redirect"]){
  await compare(importedFile,scenario,scenario==="cdn-return"||scenario==="redirect","imported");
}
for(const codec of ["deflate","raw","br","gzip","zstd"]){
  await compare(importedFile,"binary:"+codec,true,"imported");
  assert.deepEqual(readFileSync(folder+"/report.bin"),Buffer.from([0,8,7,128,255]));
  await compare(["canvases","get","F000002","--json"],"canvas:"+codec,true,"imported");
  await compare(["users","list","--json"],"compressed:"+codec,true,"imported");
}
expectedToken=token;
const exportRange=["--since","2024-01-01","--until","2024-01-02","--channel","C01"];
for(const args of [["messages",...exportRange,"--json"],["messages",...exportRange],
  ["attachments",...exportRange,"--out",folder,"--json"]]){
  await compare(args,"reverse-replies");
  assert.equal(calls.filter(c=>c[0]==="conversations.replies").length,2);
  for(const thread_ts of [1704000000,true,["1704000000.123456"],{}, {toString:null},false,0]){
    const scenario="history:"+JSON.stringify({thread_ts,reply_count:0});
    await compare(args,scenario,!thread_ts);
    if(thread_ts)assert(!calls.some(c=>c[0]==="files.info"||c[0].startsWith("/storage/")));
  }
}
// Mention collection precedes the directory read even for raw output.
// Do not fetch a file after receiving malformed message text.
for(const text of [42,{},[],false,null]){
  const mode="history:"+JSON.stringify({text});
  for(const args of [["messages",...exportRange,"--json"],["messages",...exportRange,"--raw","--json"],
    ["attachments",...exportRange,"--out",folder,"--json"]]){
    await compare(args,mode,text===null);
    if(text!==null){
      assert.equal(calls.at(-1)[0],"auth.test");
      assert.deepEqual(readdirSync(folder),[]);
    }
  }
}
// Permalinks are built after the member directory is read. A malformed
// timestamp or workspace URL must stop the run before any file is fetched.
const attachmentExport=["attachments",...exportRange,"--out",folder,"--json"];
const linkedFile={id:"F000001",name:"file.txt",url_private_download:"https://files.slack.com/path"};
for(const scenario of [
  ...[1704067201,null,{},false,[12]].map(ts=>"history:"+JSON.stringify({ts,reply_count:0})),
  "reply:"+JSON.stringify(["conversations.history",{messages:[{user:"U01",files:[linkedFile]}]}]),
  "reply:"+JSON.stringify(["conversations.replies",{messages:[{ts:1704067202,thread_ts:"1704067201.000001",files:[linkedFile]}]}]),
  "reply:"+JSON.stringify(["auth.test",{url:42}]),
]){
  for(const args of [["messages",...exportRange,"--json"],["messages",...exportRange,"--raw"],attachmentExport]){
    await compare(args,scenario,false);
    assert.equal(calls.at(-1)[0],"users.list");
    assert.deepEqual(readdirSync(folder),[]);
  }
}
// Bot names and IDs remain provider values in JSON. Only attachment paths
// require a string, and a resolved member name takes priority over a bot.
for(const patch of [{user:null,username:42},{user:null,bot_profile:{name:42}},{user:42},
    {user:"U01",username:42},{user:null,username:"Robot"}]){
  const scenario="history:"+JSON.stringify({...patch,reply_count:0});
  await compare(["messages",...exportRange,"--json"],scenario);
  const valid=patch.user==="U01"||patch.username==="Robot";
  await compare(attachmentExport,scenario,valid);
  if(!valid){
    assert.equal(calls.at(-1)[0],"users.list");
    assert.deepEqual(readdirSync(folder),[]);
  }
}
// Match directory fields in the rendered transcript and JSON. Only
// attachment exports require a name that can be normalized as a filename.
for(const row of [{name:""},{name:null},{name:32},{name:"user",real_name:42},
    {name:"user",profile:{display_name:42}},{name:"user",real_name:"Alice",profile:{display_name:42}}]){
  const scenario="reply:"+JSON.stringify(["users.list",{members:[{id:"U01",...row}]}]);
  for(const flags of [[],["--json"]])await compare(["messages",...exportRange,...flags],scenario);
  const valid=typeof (row.real_name||row.profile?.display_name||row.name||"U01")==="string";
  await compare(["attachments",...exportRange,"--out",folder,"--json"],scenario,valid);
  if(!valid){
    assert.equal(calls.at(-1)[0],"users.list");
    assert.deepEqual(readdirSync(folder),[]);
  }
}
const fileArgs=["download","F000001","--json","--out",folder];
for(const kind of ["large","deep"]){
  await compare(fileArgs,"unused-file:files.info:user:"+kind);
  assert.deepEqual(readFileSync(folder+"/report.bin"),Buffer.from([0,2,4,255,1]));
  await compare(["canvases","list","--json"],"unused-file:files.list:url_private_download:"+kind);
}
await compare(["canvases","get","F000002","--json"],"unused-file:files.info:size:deep");
await compare(["canvases","list","--channel","C01","--json"],"unused-file:files.info:url_private_download:deep");
await compare(["attachments",...exportRange,"--out",folder,"--json"],"unused-file:conversations.history:created:deep");
await compare(["messages",...exportRange,"--json"],"unused-file:conversations.history:linked_channel_id:deep");
await compare(fileArgs,"large-nested:files.info");
assert.deepEqual(readFileSync(folder+"/report.bin"),Buffer.from([0,2,4,255,1]));
await compare(["attachments",...exportRange,"--out",folder,"--json"],"large-nested:conversations.history");
await compare(["users","list","--json"],"large-nested:users.list");
await compare(["channels","create","new","--purpose","team","--json"],"large-nested:conversations.create");
assert.deepEqual(calls.map(c=>c[0]),["conversations.create","conversations.setPurpose"]);
for(const scenario of ["extra:deep","extra:split","extra:number"]){
  for(const args of [fileArgs,["canvases","list","--json"],["canvases","list","--channel","C01","--json"],
    ["users","list","--json"],["users","get","U01","--json"],["users","get","bob@example.org","--json"],
    ["channels","list","--json"],["channels","members","C01","--json"],["channels","get","C01","--json"],
    ["messages",...exportRange,"--json"],["attachments",...exportRange,"--out",folder,"--json"]]){
    await compare(args,scenario);
  }
}
await compare(fileArgs,"large-file-info");
await compare(fileArgs,"scope-meta",false);
for(const mode of ["empty","empty-forbidden","empty-json"])await compare(["send","Hello","--channel","C01"],mode,false);
for(const scenario of ["receipt-meta","receipt-scope","large-receipt"]){
  await compare(["send","Hello","--channel","C01"],scenario,scenario!=="receipt-scope");
  assert.deepEqual(calls.map(c=>c[0]),["chat.postMessage"]);
}
await compare(["send","Hello","--channel","U01"],"receipt-meta");
assert.deepEqual(calls.map(c=>c[0]),["users.info","conversations.open","chat.postMessage"]);
await compare(["channels","create","new","--purpose","team","--json"],"receipt-meta");
assert.deepEqual(calls.map(c=>c[0]),["conversations.create","conversations.setPurpose"]);
await compare(["canvases","create","Title","--json"],"receipt-meta");
assert.deepEqual(calls.map(c=>c[0]),["canvases.create","files.info"]);
// All pages must arrive before generating a manifest, including files
// found only in the final batch of thread replies.
for(const [method,args] of [
  ["users.conversations",["messages","--since","2024-01-01","--until","2024-01-02","--channel","C01"]],
  ["users.list",["users","list"]],["conversations.list",["channels","list"]],
  ["conversations.members",["channels","members","C01"]],
  ...["conversations.history","conversations.replies"].map(method=>[method,["attachments","--out",folder,"--dry-run",
    "--since","2024-01-01","--until","2024-01-02","--channel","C01"]])
] as [string,string[]][]){
  await compare([...args,"--json"],"paginate:"+method);
  assert.deepEqual(calls.filter(c=>c[0]===method).map(c=>c[3].cursor),[undefined,"42","same +=","same +="]);
  if(args[0]==="attachments")assert(JSON.parse(readFileSync(folder+"/manifest.json","utf8")).some((e:any)=>e.fileId==="F000003"));
}
await compare(["channels","invite","C01","W03","--json"],"paginate:conversations.members");
assert(!calls.some(c=>c[0]==="conversations.invite"),"Member found on a later page was invited again");
// Bun keeps following a nonterminating cursor. Rust must fail before
// changing membership when the same cursor yields an identical page.
mode="stuck-members";
const stuck=await run(["slack","channels","invite","C01","W03","--profile","demo"],"",true);
assert.notEqual(stuck.code,0);
assert.match(stuck.err,/Repeated Slack cursor/);
assert.equal(stuck.calls.filter(c=>c[0]==="conversations.members").length,2);
assert(!stuck.calls.some(c=>c[0]==="conversations.invite"));
const tab=(id:string)=>({type:"canvas",data:{file_id:id}});
for(const properties of [{canvas:{file_id:""},tabs:[tab("F000002"),tab("F000002"),tab("")]},
    {canvas:{file_id:"F000002"},tabs:[tab("")]}, {tabs:[tab("")]}, {tabs:[null]}, {tabs:{}}]){
  const mode="tabs:"+JSON.stringify(properties);
  const valid=Array.isArray(properties.tabs)&&properties.tabs.every(Boolean);
  await compare(["canvases","list","--channel","news","--json"],mode,valid);
  await compare(["canvases","rename","#news","New title","--json"],mode,valid&&mode.includes("F000002"));
}
await compare(["canvases","list","--channel","","--json"]);
for(const args of [[],["--channel","news"]])
  await compare(["canvases","list","--mine",...args,"--json"],'reply:["auth.test",{"user_id":""}]');
// Readable timestamps must use the same local zone as the input filters.
const originalTZ=process.env.TZ;
try {
  for(const zone of ["US/Pacific-New","Canada/East-Saskatchewan","europe/brussels"]){
    process.env.TZ=zone;
    await compare(["messages","--since","2023-12-31T00:00","--until","2024-01-02T00:00"]);
  }
} finally {
  if(originalTZ===undefined)delete process.env.TZ;
  else process.env.TZ=originalTZ;
}
// Compare setup with the reference plugin using a synthetic terminal context.
// Prompt decoration differs, so compare service calls, logs and vault records.
const {slackProfileAdd}=await import("../../src/plugins/slack/commands");
const {checkAnswer}=await import("../../src/plugins/setup-inputs");
const {clearVaultCache,loadVault}=await import("../../src/vault/vault");
process.env.SLACK_FIXTURE=server.url.origin;
await import("./slack-preload");
async function setup(kind:string,secret:string,scenario="",channel=""){
  calls.length=0;mode=scenario;
  const logs:string[]=[];
  const context={fetch:globalThis.fetch,log:(s:string)=>logs.push(s),
    ask:async(spec:any)=>checkAnswer(spec,spec.kind==="secret"?secret:channel)};
  let result:any,failure:any;
  try{result=await slackProfileAdd({kind} as any,context as any)}catch(e){failure=e}
  const expected=calls.slice();
  const vaultPath=readFileSync(home+"/config/vault.path","utf8").trim();
  const before=readFileSync(vaultPath);
  const actual=await run(["slack","profile","add",...kind==="token"?["--token"]:[]],secret+"\n",true,kind==="webhook"&&!failure?channel:undefined);
  assert.deepEqual(actual.calls,expected);
  for(const log of logs)assert(actual.err.includes(log),log);
  if(failure){
    assert.notEqual(actual.code,0);
    const prefix=failure.code?"Error ["+failure.code+"]: ":"Error: ";
    assert(actual.err.includes(prefix+failure.message),actual.err);
    if(failure.suggestion)assert(actual.err.includes("Suggestion: "+failure.suggestion));
    assert(before.equals(readFileSync(vaultPath)),"failed Slack setup changed the vault");
  }else{
    assert.equal(actual.code,0,actual.err);
    assert(actual.out.includes(result.info));
    clearVaultCache();
    const vault=await loadVault();
    assert.deepEqual(vault.credentials.slack[result.suggestedProfileName],JSON.parse(JSON.stringify(result.credentials)));
  }
  count++;
}
const delivery=["users.list","conversations.open","chat.postMessage"];
for(const [index,method] of delivery.entries()){
  for(const failure of ["drop","short","chunked"]){
    await compare(sendTo("@alice"),"cut-api:"+method+":"+failure,false);
    assert.deepEqual(calls.map(c=>c[0]),delivery.slice(0,index+1));
  }
}
for(const mode of ["cut-api","cut-api:chat.postMessage:chunked","deep-receipt"]){
  await compare(["send","Hello","--channel","C01"],mode,mode==="deep-receipt");
  assert.equal(calls.length,1);
}
await compare(["download","F000001","--json","--out",folder+"/custom.bin"],"overwrite");
for(const codec of ["deflate","raw","br","gzip","zstd"]){
  await compare(["download","F000001","--json","--out",folder],"binary:"+codec);
  assert.deepEqual(readFileSync(folder+"/report.bin"),Buffer.from([0,8,7,128,255]));
  await compare(["download","F000001","--json","--out",folder],"cdn:"+codec);
  assert.deepEqual(calls.at(-1),["cdn","/signed?file=letter%20one",false]);
  assert.deepEqual(readFileSync(folder+"/report.bin"),Buffer.from([0,8,7,128,255]));
  await compare(["canvases","get","F000002","--json"],"canvas:"+codec);
  await compare(["users","list","--json"],"compressed:"+codec);
}
// A successful HTTP exchange may still lack the object needed for the
// next request. Verify the last call as well as the diagnostic.
for(const [method,key,args] of [
  ["users.info","user",["send","hello","--channel","U01"]],
  ["users.lookupByEmail","user",["send","hello","--channel","bob@example.org"]],
  ["conversations.open","channel",["send","hello","--channel","@alice"]],
  ["conversations.info","channel",["channels","archive","C01","--json"]],
  ["conversations.info","channel",["channels","set","C01","--topic","new"]],
  ["conversations.create","channel",["channels","create","new","--purpose","team"]],
  ["conversations.rename","channel",["channels","set","C01","--name","new","--topic","test"]]
] as [string,string,string[]][]){
  for(const value of [undefined,null]){
    await compare(args,replyFor(method,{[key]:value}),false);
    assert.equal(calls.at(-1)[0],method);
  }
}
for(const flags of [[],["--json"]]){
  for(const user of [{},{id:12,name:"user",is_admin:1,is_restricted:"yes",profile:{real_name:42,email:23,display_name:37,title:true}}]){
    await compare(["users","get","U01",...flags],replyFor("users.info",{user}));
  }
  for(const channel of [{},{id:"C01",name:"group",is_private:1,is_archived:1,is_member:"yes",num_members:"12",topic:{value:22}}]){
    await compare(["channels","get","C01",...flags],replyFor("conversations.info",{channel}));
  }
}
await compare(["channels","invite","C01","U01","U02","W03"],replyFor("users.list",{members:[{...users[0],profile:{email:42}}]}),false);
assert.equal(calls.at(-1)[0],"users.list");
for(const members of [{},42]){
  await compare(["channels","invite","C01","W03"],replyFor("conversations.members",{members}),false);
  assert.equal(calls.at(-1)[0],"conversations.members");
}
for(const [field,value] of [["name",42],["name",null],["name",undefined],["display_name",42]]){
  const bad=field==="name"?{name:value}:{name:"other",profile:{display_name:value}};
  await compare(["send","hello","--channel",field==="name"?"@alice":"@Ali"],replyFor("users.list",{members:[users[0],bad]}),false);
  assert.equal(calls.length,1);
}
await compare(["send","hello","--channel","@alice"],replyFor("users.list",{members:[{...users[0],deleted:1}]}),false);
await compare(["send","hello","--channel","C01"],replyFor("chat.postMessage",{channel:12,ts:123.5}));
for(const scenario of ["signin","scope-list"]){
  await compare(["download","F000001","--out",folder],scenario,false);
  assert.equal(readFileSync(folder+"/report.bin","utf8"),"keep this file");
}
for(const method of ["users.info","conversations.open","chat.postMessage","files.info"]){
  const args=method==="files.info"?["download","F000001","--out",folder]:["send","hello","--channel","U01"];
  await compare(args,replyFor(method,{ok:false,error:"missing_scope",needed:"chat:write,files:read"}),false);
  assert.equal(calls.at(-1)[0],method);
}
for(const status of ["301","302","303","307","308","307:retry"]){
  await compare(["users","list","--json"],"api-move:"+status);
  assert.equal(calls.length,status.endsWith(":retry")?4:2);
}
await compare(["users","list","--json"],"api-cross");
assert.deepEqual(calls.at(-1),["cdn","/users",false]);
await compare(["users","list","--json"],"invalid-byte");
await compare(["download","F000001","--json","--out",folder],"many-redirects");
assert.equal(calls.filter(c=>c[0].startsWith("/storage/")).length,25);
const range=["--since","2024-01-01","--until","2024-01-02"];
// Canvas ownership and directory lookups only use the IDs and workspace
// URL. An unrelated workspace label should not break either command.
for(const args of [["canvases","list","--mine","--json"],["messages",...range,"--json"]]){
  await compare(args,replyFor("auth.test",{user_id:"U01",team_id:"T01",url:"https://team.slack.com/",team:"unused\ud800"}));
  assert(calls.some(([method])=>method==="auth.test"));
}
const single=["download","F000001","--json","--out",folder];
const attachments=["attachments",...range,"--out",folder,"--json"];
await compare(["canvases","get","F000002","--json"],"cut-canvas",false);
await compare(single,"existing-named");
await compare(attachments,"existing-named");
await compare(single,"cut",false);
await compare(attachments,"cut",false);
for(const date of ["1704012345.875",1704012345.001,"0",0,8640000000000,-8640000000000,"invalid",1e30]){
  const mode="date:"+JSON.stringify(date),valid=date!=="invalid"&&date!==1e30;
  for(const args of [["canvases","list"],["channels","list"],["canvases","delete","F000002","--yes"],["channels","set","C01","--topic","new"]]){
    await compare([...args,"--json"],mode,valid);
    if(!valid)assert.equal(calls.length,1,"bad timestamps must stop before another page or mutation");
  }
}
for(const flags of [[],["--raw"]])await compare(["messages",...range,"--json",...flags],"direct-history");
// A missing search scope or an unreadable thread outside the workspace
// member's channels must leave direct message attachments available.
await compare(["messages",...range,"--json","--include-public"],"mixed-conversations");
for(const scenario of ["mixed-conversations","mixed-file-scope"]){
  const allowed=scenario==="mixed-conversations";
  await compare([...attachments,"--include-public"],scenario,allowed);
  assert.deepEqual(calls.filter(c=>c[0]==="conversations.history").map(c=>c[3].channel),["D01","G02","G03","C99"]);
  const manifest=JSON.parse(readFileSync(folder+"/manifest.json","utf8"));
  assert.deepEqual(manifest.map(r=>r.status),[allowed?"saved":"failed","skipped","skipped","skipped"]);
  assert.equal(manifest[0].conversation,"Team");
  if(allowed)assert.equal(readFileSync(manifest[0].savedPath,"hex"),"000204ff01");
  else{
    assert.match(manifest[0].error,/files:read scope for files.info/);
    assert(!existsSync(manifest[0].savedPath));
  }
}
await compare(["messages",...range,"--json"],"json-thread");
assert.equal(calls.filter(c=>c[0]==="conversations.replies"&&c[3].limit==="1").length,1);
await compare([...attachments,"--dry-run"],"busy-thread");
assert.equal(calls.filter(c=>c[0]==="search.messages").length,10);
assert.equal(calls.filter(c=>c[0]==="conversations.replies"&&c[3].limit==="1").length,1);
assert.deepEqual(JSON.parse(readFileSync(folder+"/manifest.json","utf8")).map(r=>r.name),["report.bin"]);
for(const kind of ["markup","unavailable"]){
  const scenario="pages:"+kind;
  for(const flags of [[],["--json"],["--raw"],["--raw","--json"]]){
    await compare(["messages",...range,...flags],scenario);
    assert.equal(calls.filter(c=>c[0]==="conversations.replies"&&c[3].limit==="1").length,1);
  }
  await compare([...attachments,"--dry-run"],scenario);
  const rows=JSON.parse(readFileSync(folder+"/manifest.json","utf8"));
  assert.deepEqual(rows.map(row=>row.name),["report.bin","old-1.pdf","old-2.pdf"]);
}
for(const kind of ["string","fraction","changed","rate","scope","parent-scope"]){
  const scenario="pages:"+kind;
  if(["fraction","string","changed"].includes(kind)){
    await compare(["canvases","list","--json"],scenario);
    assert.equal(calls.filter(c=>c[0]==="files.list").length,2);
  }
  await compare(["messages",...range,"--json"],scenario,kind!=="parent-scope");
  await compare([...attachments,"--dry-run"],scenario,kind!=="parent-scope");
  assert.equal(calls.filter(c=>c[0]==="search.messages").length,2);
  assert.equal(calls.filter(c=>c[0]==="conversations.replies"&&c[3].limit==="1").length,kind==="scope"?0:1);
  if(kind!=="parent-scope"){
    const rows=JSON.parse(readFileSync(folder+"/manifest.json","utf8"));
    assert.deepEqual(rows.map(r=>r.name),["report.bin",...kind==="scope"?[]:kind==="rate"?["old-1.pdf"]:["old-1.pdf","old-2.pdf"]]);
  }
}
for(const count of ["1","0",null,0.5,-1,true]){
  const scenario="replies:"+JSON.stringify(count);
  await compare(["messages",...range,"--json"],scenario);
  await compare(attachments,scenario);
  const rows=JSON.parse(readFileSync(folder+"/manifest.json","utf8"));
  assert.equal(rows.length,Number(count)>0?1:0);
  if(rows.length){
    assert.equal(rows[0].name,"thread-only.bin");
    assert.equal(rows[0].status,"saved");
    assert.equal(readFileSync(rows[0].savedPath,"hex"),"000204ff01");
  }
}
// The JSON manifest and completed files survive a CSV conversion failure.
for(const patch of [{id:{toString:false}},{mimetype:{toString:null}},{mimetype:["text",{toString:42}]}]){
  const file={id:"F000001",name:"result.csv",url_private_download:"https://files.slack.com/path",...patch};
  for(const flags of [[],["--dry-run"]]){
    await compare([...attachments,...flags],"history:"+JSON.stringify({files:[file]}),false);
    const [row]=JSON.parse(readFileSync(folder+"/manifest.json","utf8"));
    assert.equal(row.status,flags.length?"planned":"saved");
    assert.equal(existsSync(row.savedPath),!flags.length);
    assert(!existsSync(folder+"/manifest.csv"));
  }
}
for(const size of [1e-6,1e20,1e21,9007199254740992]){
  const file={id:"F000001",name:"data.csv",size,mimetype:["text","csv"],url_private_download:"https://files.slack.com/path"};
  const scenario="history:"+JSON.stringify({files:[file]});
  await compare([...attachments,"--dry-run"],scenario);
  await compare(["messages",...range,"--json"],scenario);
  await compare(single,"info:"+JSON.stringify({file}));
  await compare(single.filter(a=>a!=="--json"),"info:"+JSON.stringify({file}));
}
for(const metadata of [{url_private_download:42},{url_private_download:{}},{mode:12}]){
  const file={id:"F000001",name:"bad.bin",...metadata};
  await compare(single,"info:"+JSON.stringify({file}),false);
  await compare(attachments,"info:"+JSON.stringify({file}),false);
  if(file.url_private_download){
    await compare(attachments,"history:"+JSON.stringify({files:[file]}),false);
    assert(!calls.some(c=>c[0]==="files.info"||c[0].startsWith("/storage/")));
  }
}
for(const file of [undefined,null,{}, {id:"F000001",mode:"hidden_by_limit"}, {id:null,name:"null-id",url_private_download:"https://files.slack.com/path"}, {name:"no-id.bin",url_private_download:"https://files.slack.com/path"},
  {title:"report",size:"42",url_private_download:"https://files.slack.com/path"},
  {id:"F000001",name:"named.bin",size:0,url_private_download:"https://files.slack.com/path"}]){
  const scenario="info:"+JSON.stringify({file});
  const available=file?.id!=null && !!file?.url_private_download;
  if(file && file.id==null)await compare(single.filter(a=>a!=="--json"),scenario,false);
  await compare(single,scenario,available);
  await compare(attachments,scenario,available);
}
for(const patch of [{files:null},{files:[]},{files:[{},null]},{files:{}},{files:[{id:"F000001",title:"report",size:"5"}]},
    {ts:"8640000000000"},{ts:"-8640000000000"},{ts:"253402300800"},{ts:"-62167219201"},{ts:"invalid"},{ts:"1e30"},{ts:" 1704067201 "},{ts:"0"},{ts:"1704067201.999999"}]){
  const scenario="history:"+JSON.stringify(patch);
  const malformed=patch.files!==undefined&&patch.files!==null&&(!Array.isArray(patch.files)||patch.files.includes(null));
  await compare(["messages",...range,"--json"],scenario,!malformed);
  await compare([...attachments,"--dry-run"],scenario,!malformed&&!["invalid","1e30"].includes(patch.ts));
}
const malformedName={id:"F000001",name:42,url_private_download:"https://files.slack.com/path"};
await compare(single,"info:"+JSON.stringify({file:malformedName}),false);
await compare(attachments,"history:"+JSON.stringify({files:[malformedName]}),false);
for(const kind of ["null","object"]){
  for(const [command,target,key] of [["users","users.list","members"],["channels","conversations.list","channels"],["canvases","files.list","files"]]){
    await compare([command,"list","--json"],"collection:"+target+":"+key+":"+kind,false);
  }
  await compare(attachments,"collection:users.list:members:"+kind,false);
}
for(const scenario of ["bad-list","null-list","null-history","null-replies","null-search","search-object","bad-page","bad-replies","bad-search"]){
  await compare(["messages",...range,"--json"],scenario,false);
  await compare(attachments,scenario,false);
}
for(const flags of [[],["--channel","updates"],["--channel","news","--channel","updates"],
    ["--types","\uFEFFchannel","--channel","\uFEFF#updates"]]){
  await compare(["messages",...range,...flags,"--json"],"renamed");
  await compare(["attachments",...range,...flags,"--out",folder,"--json","--dry-run"],"renamed");
}
await compare(["messages",...range,"--include-public","--json"],"public-renamed");
await compare(["attachments",...range,"--out",folder,"--json","--dry-run"],"member-scope",false);
for(const scenario of ["cache-local","cache-null","cache-fresh","cache-miss","cache-incomplete","cache-expired"]){
  await compare(["messages",...range,"--json"],scenario);
  assert.equal(calls.some(c=>c[0]==="users.list"),["cache-null","cache-miss","cache-expired"].includes(scenario));
}
await compare(["attachments",...range,"--out",folder,"--json","--dry-run"],"manifest-dir",false);
await compare(["download","F000001","--json","--out",folder],"name:"+"文".repeat(100),false);
for(const path of ["file/nested.bin","file/","file/sub/"]){
  await compare(["download","F000001","--json","--out",folder+"/"+path],"blocked",false);
}
await compare(["attachments",...range,"--out",folder+"/file","--json"],"blocked",false);
await compare(["canvases","get","F000002","--json"],"html-invalid");
await compare(["users","list","--json"],"cursor");
await compare(["users","get","\ufeffU01\ufeff","--json"]);
await compare(["users","get","a\ufeffb@example.org","--json"],"",false);
await compare(["send","Hello","--channel","\ufeff@\ufeffAli\ufeff"]);
await compare(["channels","invite","\ufeffC01","\ufeffU02","U02"]);
await compare(["channels","create","\ufeffnew\ufeff"]);
await compare(["messages","--since","2024-01-01","--until","\ufeff2024-01-02\ufeff","--json"]);
await compare(["messages","--since","\u00852024-01-01","--json"],"",false);
const fetchFile=["download","F000001","--json","--out",folder];
for(const scenario of ["zero","429","scope-list","scope-empty","bad-link","cdn","cdn-chain","cdn-return","cdn-denied"]){
  await compare(fetchFile,scenario,["zero","cdn","cdn-chain","cdn-return"].includes(scenario));
  if(scenario.startsWith("cdn")){
    if(scenario==="cdn-return")assert.deepEqual(calls.at(-1),["return",false]);
    assert.deepEqual(calls.filter(c=>c[0]==="cdn"),[["cdn","/signed?file=letter%20one",false],
       ...scenario==="cdn-chain"?[["cdn","/finished",false]]:[]]);
  }
}
for(const name of ["...","../folder/file.txt","..\\name","  text\ufefffile.txt ","foo\u0085bar","a".repeat(114)+"🍕🍕.pdf","a".repeat(115)+"🍕.pdf"]){
  await compare(fetchFile,"name:"+name);
}
await compare(["download","\ufeffF000001\ufeff","--json","--out",folder]);
for(const dry of [true,false]){
  await compare(["attachments",...range,"--out",folder,"--json",...dry?["--dry-run"]:[]],"batch",dry);
  const manifest=JSON.parse(readFileSync(folder+"/manifest.json","utf8"));
  assert.deepEqual(manifest.map(e=>e.name),names);
  assert.deepEqual(manifest.map(e=>e.status),dry?[...Array(6).fill("planned"),"skipped"]:["saved","saved","failed","saved","saved","saved","skipped"]);
}
await compare(attachments,"batch-scope",false);
const mixed=JSON.parse(readFileSync(folder+"/manifest.json","utf8"));
assert.deepEqual(mixed.map(e=>e.status),["saved","saved","failed","saved","failed","saved","skipped"]);
assert.match(mixed[4].error,/files:read scope for files.info/);
cdn.stop(true);
for(const secret of ["bad","xoxb-fake","xoxp-","xoxp-abc_invalid",token])await setup("token",secret);
for(const team of [undefined,null,42,false,{},["demo"]]){
  await setup("token",token,replyFor("auth.test",{team,user:"alice",team_id:"T02"}));
}
await setup("token",token,replyFor("auth.test",{team:"Valid",user:"alice",team_id:"T02",url:"unused\ud800"}));
await setup("token",token,replyFor("auth.test",{team:"İstanbul Kitchen",user:"alice",team_id:"T02"}));
await setup("token",token,replyFor("auth.test",{team:"東京"}));
await setup("token",token,"error:invalid_auth");
await setup("webhook","https://invalid.example/path");
await setup("webhook",webhookUrl,"bad");
// A closed pipe after the URL must not create a nameless webhook profile.
mode="";
const originalVault=readFileSync(home+"/config/vault.enc");
const pipeArgs=["slack","profile","add","--profile","pipe"];
for(const input of [webhookUrl+"\n",webhookUrl+"\nreports\n"]){
  const ref=await run(pipeArgs,input,false);
  assert(originalVault.equals(readFileSync(home+"/config/vault.enc")));
  assert.deepEqual(await run(pipeArgs,input,true),ref);
  assert(originalVault.equals(readFileSync(home+"/config/vault.enc")));
  count++;
}
await setup("webhook",webhookUrl,"","reports");
await setup("webhook",webhookUrl);

// A webhook profile can still reject malformed input before needing a user token.
for(const args of [
  ["download","bad"],["download","F000001"],["messages"],["messages",...range],
  ["attachments","--since","invalid"],["attachments",...range,"--types","unknown"],
  ["users","get","@"],["channels","get","Bad name"],["channels","create","Bad name"],
  ["canvases","get","bad"],["canvases","get","F000002"]
]){
  await compare([...args,"--json"],"",false,"hook");
  assert.equal(calls.length,0);
}
for(const mode of ["empty","empty-forbidden","empty-json"])await compare(["users","get","U01","--json"],mode,false);
for(const method of ["auth.test","users.list"])await compare(["attachments",...range,"--out",folder,"--json"],"scope:"+method,false);
for(const scenario of ["public-scope","linked","reply-file"]){
  await compare(["attachments",...range,"--out",folder,"--json","--include-public"],scenario);
}
await compare(["download","F000001","--json","--out",folder],"html-file");
for(const scenario of ["signin","scope:files.info","external","foreign","403","404","500","skipped"]){
  for(const flags of [["--json"],[]])await compare(["attachments",...range,"--out",folder,...flags],scenario,scenario==="skipped");
}
for(const method of ["conversations.history","conversations.replies","users.conversations"]){
  await compare(["messages",...range,"--json"],"scope:"+method,false);
}
await compare(["download","F000001","--json","--out",folder],"scope:files.info",false);
await compare(["download","F000001","--json","--out",folder+"/../downloads/"]);
await compare(["attachments",...range,"--out",folder+"/../downloads/","--json"]);
for(const since of [...invalidMessageDates,"2024-01-01T0:00","2024-1-1T00:00","2024-01-01T00:00:00Z ","2024-01-01T01:02:60Z","2024-01-01T24:00:01Z"]){
  await compare(["messages","--since",since,"--until","2024-01-02","--json"],"",false);
}
for(const since of [...messageDates,"-000001-01-01","-270000-01-02"," 2024-01-01 ","2024-1-1","2024-01-01Z","2024-01-01T00:00","2024-01-01T02:00:00+0200","2023-02-29","2023-12-31T24:00Z","2023-10-29T02:30:00","2023-03-26T02:30:00","2023-12-31T23:59:59.9999Z","2023-12","2023"]){
  await compare(["messages","--since",since,"--until","2024-01-02","--json"]);
}
for(const [since,until] of [["-271821-04-20","2024-01-03"],["2024-01-01","+275760-09-13"]]){
  await compare(["messages","--since",since,"--until",until,"--json"],"",false);
}
for(const until of ["+270000-01-02","01/02/2024","Jan 2, 2024 12:00 AM EST","2024-01-02T00:00","2024-01-02T00:00:00.0029Z","2024-02","2024-02-30"]){
  await compare(["messages","--since","2024-01-01","--until",until,"--json"]);
}

for(const flags of [["--json"],[]]){
  for(const options of [[],["--raw"],["--channel","#news","--channel","C01"],["--include-public"],["--types","private,channel,private"]])
    await compare(["messages",...range,...options,...flags]);
  for(const scenario of ["gone","lost","scope"])await compare(["messages",...range,...flags],scenario);
  for(const args of [[],["--since","invalid"],["--since","2099-01-01"],["--since","2024-01-02","--until","2024-01-01"],
    [...range,"--types","bad"],[...range,"--include-public","--types","dm"],[...range,"--channel","#missing"]])
    await compare(["messages",...args,...flags],"",false);
  for(const options of [[],["--dry-run"]])await compare(["attachments",...range,"--out",folder,...options,...flags]);
}
const canvas="F000002",doc=home+"/example.md";
writeFileSync(doc,new Uint8Array([65,255,66]));
await compare(["canvases","create","\ufeffTitle\ufeff",doc,"--json"]);
await compare(["canvases","set",canvas,doc,"--json"]);
await compare(["canvases","set",canvas,"--json"],"",false,"demo","\ufeff");
await compare(["canvases","rename",canvas,"\ufeff","--json"],"",false);
await compare(["canvases","rename",canvas,"\u0085","--json"]);
await compare(["canvases","get","\ufeff"+canvas+"\ufeff","--json"],"html");
await compare(["canvases","share",canvas,"--to","\ufeffU02\ufeff","--json"]);
writeFileSync(doc,"# Report\n\nBody\n");
for(const flags of [[],["--json"]]){
  const canvasCase=(args:string[],scenario="",ok=true,input="")=>compare(["canvases",...args,...flags],scenario,ok,"demo",input);
  await canvasCase(["get",canvas],"html");
  await canvasCase(["list"]);
  await canvasCase(["list","--mine"]);
  await canvasCase(["list","--channel","news"]);
  await canvasCase(["create"," New ",""+doc]);
  await canvasCase(["create","--channel","news"],"",true,"# Report\n");
  await canvasCase(["set",canvas,doc]);
  await canvasCase(["set",canvas,"--force"]);
  await canvasCase(["rename","#news"," Report "]);
  await canvasCase(["share",canvas,"--to","U02,U01","U02","#news","--level","write"]);
  await canvasCase(["unshare",canvas,"--from","bob@example.org","C01"]);
  await canvasCase(["delete",canvas,"--yes"]);
  await canvasCase(["delete",canvas,"-yy"]);
  await canvasCase(["delete",canvas,"-y-json"]);
  await canvasCase(["share",canvas,"--to","U02","#news"],"access",false);
  for(const name of ["none","many"])await canvasCase(["get","#news"],name,false);
  for(const args of [["create"],["create","hello","missing"],["create","title","file","--channel","news"],["rename",canvas," "],
    ["get","bad"],["share",canvas,"--to","bad"],["share",canvas,"--to","U01","--level","bad"],["set",canvas],["delete",canvas]])await canvasCase(args,"",false);
}
await compare(["canvases","share",canvas,"--to",...Array.from({length:24},(_,i)=>"U"+(100+i))]);
const download=["download","F000001","--out",folder,"--json"];
await compare(download);
await compare(["download","https://files.slack.com/files-pri/T01-F000001/download/report.bin","--out",folder+"/custom"]);
await compare(download,"redirect");
for(const scenario of ["external","foreign","signin","401","403","404","500"])await compare(download,scenario,false);
for(const value of ["not-a-file","https://example.invalid/F000001","https://slack.com/test"])await compare(["download",value,"--json"],"",false);
for(const scenario of ["external","foreign","redirect","401","403","404","500",""])await compare(["canvases","get","F000002","--json"],scenario,false);
for(const flags of [[],["--json"]]){
  for(const args of [["users","list"],["users","list","--include-deleted","--include-bots"],["users","get"," U01 "],["users","get","bob@example.org"],
    ["channels","list"],["channels","list","--private-only","--include-archived"],["channels","get","#news"],["channels","get","C01"],["channels","members","news"],
    ["channels","invite","news","U01","W03"],["channels","invite","C01","U01","bob@example.org","W03","U01","cam@example.org"],
    ["channels","uninvite","C01","U02","W03"],["channels","uninvite","news","W03"],["channels","create"," #abc ","--private","--topic","new","--purpose","x"],
    ["channels","set","#news","--name","#new-name","--topic","new","--purpose",""],["channels","archive","C01"],["channels","unarchive","C03"],
    ["channels","archive","C03"],["channels","leave","C01","news","C03","C01"]])await compare([...args,...flags]);
  for(const args of [["users","get","@"],["users","get"," "],["users","get","U99"],["channels","get","unknown"],["channels","get","C99"],
    ["channels","set","news"],["channels","set","C01","--name","Bad"],["channels","create","bad name"],["channels","create","new","--topic","a".repeat(251)],
    ["channels","invite","news","a,b"],["channels","invite","news","U01","unknown@example.org"],["channels","invite","C03","U01"],["channels","leave","C01","missing"]])await compare([...args,...flags],"",false);
  for(const args of [["channels","uninvite","news","U01","U02"],["channels","leave","C01","G02"],["channels","create","demo","--topic","hello","--purpose","x"]])await compare([...args,...flags],"partial",false);
}
for(const target of ["U01","D01","G02","#news","@Ali","@ALICE","bob@example.org","@slackbot"])await compare(["send","Hello","--channel",target]);
for(const target of ["@","@Team","@nobody"," ","#wrong"])await compare(["send","Hi","--channel",target],"",false);
const block=JSON.stringify({channel:"C99",text:"hello",blocks:[{type:"divider"}],unfurl_links:false,extra:null});
writeFileSync(home+"/block.json",block);
for(const input of [
  '{"text":"test","channel":"C99","metadata":{"k":1.0,"3":1e-6,"1":9007199254740993},"blocks":[{"count":1e20}],"skip":null}',
  '{"text":"card","value":1e309,"optional":null,"blocks":[-1e400,1e-500,"1e309"]}',
  '[1e309,null,"item",{"n":1e-6}]','"a😀b"','1e309','null','false',
  '{"__proto__":"skip","text":"hello"}',
  '{"text":"x y!+~","10":true,"2":3.0,"attachments":[{"2":1,"1":2}]}',
])await compare(["send","--channel","C01","--json"],"",true,"demo",input);
await compare(["send","--channel","C01","--json"],"",true,"demo",block);
await compare(["send","--channel","C01","--json",home+"/block.json"]);
await compare(["send","--channel","C01"],"",true,"demo","  piped\n");
await compare(["send","Hello"],"",true,"hook");
await compare(["send","--json"],"",true,"hook",block);
await compare(["send","Hello"],"hookError",false,"hook");
await compare(["send","Hello","--channel","news"],"",false,"hook");
await compare(["users","list","--json"],"",false,"hook");
for(const args of [["send"],["send","hello"],["send","--json"],["send","hello","--json"],["send","--json","absent.json"]])await compare(args,"",false);
for(const value of ["bad","{","[1,]"])await compare(["send","--json"],"",false,"demo",value);
for(const args of [["send","hello","--channel","C01"],["channels","create","test"],["channels","invite","news","U01"],["channels","set","C01","--topic","ok"]])await compare(args,"",false,"reader");
for(const err of ["not_authed","invalid_auth","token_revoked","token_expired","account_inactive","not_allowed_token_type","missing_scope","unknown","ratelimited","name_taken","channel_not_found","cant_kick_self","canvas_creation_failed","file_deleted","team_tier_cannot_create_channel_canvases"])await compare(["users","list","--json"],"error:"+err,false);
for(const scenario of ["retry","limit","http"])await compare(["users","get","U01"],scenario,scenario==="retry");
apiCut.stop();
interrupted.stop(true);
server.stop(true);
console.log("Matched",count,"Slack CLI cases including API calls, partial writes and scope failures");
