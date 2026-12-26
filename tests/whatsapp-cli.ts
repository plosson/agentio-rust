import {createHash} from "node:crypto";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,writeFileSync,mkdirSync,rmSync,readdirSync,statSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/wa-cli-"),config=home+"/config",out=home+"/downloads",local="fixture-local-token";
Object.assign(process.env,{HOME:home,AGENTIO_HOME:config,AGENTIO_PASSPHRASE:"temporary whatsapp passphrase",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
const binary="./target/release/agentio";
const init=Bun.spawnSync([binary,"vault","init","--no-migrate"],{env:{...process.env}});
assert.equal(init.exitCode,0,init.stderr.toString());
const {updateVault}=await import("../../src/vault/vault");
const profiles=[{name:"demo"},{name:"reader",readOnly:true},{name:"whatsapp"}];
await updateVault(v=>{v.config.profiles.whatsapp=profiles;v.credentials.whatsapp={}});
const chat={id:"42@g.us",name:"Team",isGroup:true,unread:2,lastMessage:"Hi",lastMessageAt:1700000000};
const messages=[
 {id:"first",sender:"123@lid",at:1700000000,senderName:"Zoë",text:"hello"},
 {id:"img",sender:"123@lid",at:10,fromMe:true,text:"image",media:{type:"image",mimetype:"image/jpeg",size:1280}},
 {id:"doc",sender:"123@lid",at:11,text:"document",media:{type:"document",fileName:"report.pdf"}},
];
const failuresByCode={AUTH_FAILED:401,VAULT_LOCKED:503,PROFILE_NOT_FOUND:404,NOT_FOUND:404,PERMISSION_DENIED:403,INVALID_PARAMS:400,API_ERROR:500,TOKEN_EXPIRED:401,NETWORK_ERROR:502,RATE_LIMITED:429};
let mode="",calls:any[]=[],key="",polls=0;
// Deliver only part of the promised media body.
const interrupted=Bun.listen({hostname:"127.0.0.1",port:0,socket:{
 data(socket,chunk){
  if(socket.data)return;
  socket.data=true;
  const request=chunk.toString();
  if(request.startsWith("POST /v1/sessions/whatsapp/demo/read ")){
   const body=JSON.stringify({chat,messages:[messages[2]]});
   socket.end("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: "+body.length+"\r\n\r\n"+body);
   return;
  }
  assert(request.startsWith("POST /v1/sessions/whatsapp/demo/media "));
  assert(request.toLowerCase().includes("authorization: bearer "+local));
  socket.write("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Disposition: attachment; filename=report.pdf\r\nContent-Length: 100\r\nConnection: close\r\n\r\npartial");
  setTimeout(()=>socket.end(),80);
 }
}});
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const url=new URL(req.url),path=url.pathname,method=req.method,raw=await req.text(),body=raw?JSON.parse(raw):null;
 calls.push([method,path+url.search,raw,req.headers.get("authorization")==="Bearer "+key,req.headers.get("content-type")]);
 if(mode==="redirect"&&!url.search)return new Response(null,{status:307,headers:{location:path+"?next=1"}});
 const json=Response.json;
 if(path==="/v1/profiles")return json({profiles:profiles.map(p=>({...p,service:"whatsapp"})),canManageProfiles:true,services:[]});
 if(mode in failuresByCode)return json({error:"session failure",code:mode,suggestion:"fixture hint"},{status:failuresByCode[mode]});
 if(mode==="malformed-json"&&!(path.endsWith("/pair")&&method==="POST"))return new Response("{");
 if(mode==="plain")return new Response("outage",{status:503});
 if(path.startsWith("/v1/profiles/"))return json({ok:true});
 const op=path.split("/").at(-1);
 switch(op){
 case "pair":
  if(method!=="GET")return json({ok:true});
  if(mode==="expired")return json({state:"expired"});
  if(mode==="saving"){
    if(polls++===0)return json({state:"waiting",code:"ABCD1234"});
    if(polls===2)return json({state:"waiting"});
    return json({state:"paired"});
  }
  if(mode.startsWith("outcome:"))return json(JSON.parse(mode.slice(8)));
  if(mode==="error")return json({state:"error",message:"rejected"});
  if(mode==="code"&&polls++===0)return json({state:"pairing",code:"ABCD1234"});
  if(mode==="qr"&&polls++===0)return json({state:"pairing",qr:"synthetic-pairing-payload"});
  return json({state:"paired",account:"+12345678"});
 case "send":return json({to:body.to,id:"m1",toName:"Alice",timestamp:1700000000});
 case "contacts":return json(mode==="empty"?[]:[{jid:"123@lid",name:"Élise",source:"contact"},{jid:"42@g.us",name:"Team",source:"group"}]);
 case "conversations":return json(mode==="empty"?[]:[chat,{id:"123@lid",name:"",unread:0}]);
 case "read":{
  if(mode==="timestamps")return json({chat,messages:[0,-0.75,10.9876,1700000000.1].map((at,i)=>({...messages[0],id:String(i),at})),receiptsSent:0});
  const rows=mode.startsWith("duplicate")?[...messages,messages[1],messages[2]]:messages;
  return json({chat,messages:mode==="empty"?[]:rows,receiptsSent:body.receipts?2:0});
 }
 case "media":{
  if(mode==="duplicate-retry"&&body.id==="img"&&polls++===0)return json({code:"NOT_FOUND",error:"Retry"},{status:404});
  if((mode==="partial"||mode==="duplicate-error")&&body.id==="img")return json({code:"NOT_FOUND",error:"File expired",suggestion:"try later"},{status:404});
  const headers=new Headers();
  const names={quoted:'attachment; filename="paper.pdf" ignored',malformed:"attachment; filename*=UTF-8''%ZZ; filename*=UTF-8''lost; filename=found.pdf",
    long:"attachment; filename*=UTF-8''"+encodeURIComponent("文".repeat(90)),encoded:"attachment; filename=default.pdf; filename*=utf-8''%2Fetc%2Fcaf%C3%A9.pdf",bad:"attachment; filename*=UTF-8''bad%AF; filename=plain.pdf",broken:"attachment; filename*=UTF-8''bad%XY; filename=other.pdf",escape:'attachment; filename="../../..\\secret.txt"'};
  if(mode!=="bare"){
    headers.set("Content-Disposition",names[mode]??('attachment; filename="'+(body.id==="img"?"1970-01-01_00-00-10_img.jpg":"report.pdf")+'"'));
    headers.set("Content-Type",mode==="empty-type"?"":"application/pdf");
  }
  if(mode==="large"){
   const file=home+"/large";
   if(!existsSync(file)){
    const blob=new Uint8Array(100*1024*1024+1).fill(42);
    blob[blob.length-1]=99;
    writeFileSync(file,blob);
   }
   return new Response(Bun.file(file),{headers});
  }
  return new Response(new Uint8Array(1280).fill(42),{headers});
 }
 default:return json({state:"open",account:"+12345678",detail:"",readOnly:op==="reader"});
 }
}});
const url=server.url.origin,remote="agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".synthetic";
let count=0,failures=0;
async function run(args:string[],rust:boolean,hub:boolean,input:string){
 key=hub?remote:local;
 calls=[];polls=0;
 rmSync(out,{force:true,recursive:true});mkdirSync(out);
 if(mode==="blocked")writeFileSync(out+"/blocked","original");
 if(mode==="existing"||mode==="interrupted")writeFileSync(out+"/report.pdf","original");
 if(mode==="cached")for(const f of ["1970-01-01_00-00-10_img.jpg","report.pdf"])writeFileSync(out+"/"+f,"original");
 writeFileSync(config+"/daemon.json",JSON.stringify({url:mode==="interrupted"?"http://127.0.0.1:"+interrupted.port:url,pid:mode==="stale"?2147483647:process.pid,token:mode==="missing-token"?"":local}));
 const env={...process.env,AGENTIO_TOKEN:hub?remote:""};
 const child=Bun.spawn([...(rust?[binary]:["bun","../src/index.ts"]),...args],{env,stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
 const [status,stdout,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 assert(!stdout.includes(key)&&!err.includes(key));
 const files={};
 for(const f of readdirSync(out,{recursive:true}).sort()){
  const path=out+"/"+f;
  if(statSync(path).isDirectory()){files[f]="directory";continue}
  const hash=createHash("sha256");
  for await(const chunk of Bun.file(path).stream())hash.update(chunk);
  files[f]=[statSync(path).size,hash.digest("hex"),statSync(path).mode&0o777];
 }
 return {status,stdout:args.includes("--json")&&stdout.trim()?stdout.trim().split("\n").map(line=>JSON.parse(line)):stdout,err,calls,files};
}
async function check(args:string[],scenario="",ok=true,hub=false,profile="demo",input=""){
 mode=scenario;
 const cmd=["whatsapp",...args,...profile?["--profile",profile]:[]];
 const expected=await run(cmd,false,hub,input),actual=await run(cmd,true,hub,input);
 try{
  assert.deepEqual(actual,expected);
  assert.equal(expected.status===0,ok,expected.err);
  assert(actual.calls.every(c=>c[3]));
 }catch(e){failures++;console.error(cmd.join(" "),mode,hub,(e as Error).message.slice(0,800))}
 count++;
}
const read=["read","Team"],pair=["profile","add"],send=["send","Alice","Hi"],download=["download","Team","doc","--out",out],batch=[...read,"--download-media",out];
for(const path of ["interrupted.png","report.pdf","new/nested/report.pdf"])
 await check([...download.slice(0,-1),out+"/"+path],"interrupted",false);
await check(batch,"interrupted",false);
await check([...download.slice(0,-1),out+"/new/nested/report.pdf"],"large",true,true);
for(const hub of [false,true]){
 for(const args of [["status"],["contacts"],["conversations"],read,batch,send,[...pair,"--json"]])
  await check(args,"malformed-json",false,hub);
 await check(read,"timestamps",true,hub);
 for(const scenario of ["duplicate","duplicate-error","duplicate-retry"])
  await check(batch,scenario,scenario!=="duplicate-error",hub);
 for(const scenario of ["quoted","malformed","long","empty-type"])await check(download,scenario,scenario!=="long",hub);
 for(const dest of ["/blocked/","/blocked/nested/report.pdf"])
  await check([...download.slice(0,-1),out+dest],"blocked",false,hub);
 await check([...batch.slice(0,-1),out+"/blocked"],"blocked",false,hub);
 await check(["profile","list"],"",true,hub,"");
 for(const args of [["status"],send,read,batch,download,["profile","rename","--to","other"],["profile","remove"]])await check(args,"redirect",true,hub);
 for(const args of [["status"],["contacts"],["contacts","é"],["contacts",""],["chats","--unread-only"],["inbox","--limit","3"],["conversations"],read,[...read,"--last","2","--no-read-receipts"],send,batch,download,["profile","rename","--to","other"],["profile","remove"]])await check(args,"",true,hub);
 for(const args of [["contacts"],["contacts","Alice"],["conversations"],read])await check(args,"empty",true,hub);
 for(const args of [["profile","remove"],["profile","rename","--to","other"]])await check(args,"PROFILE_NOT_FOUND",false,hub);
 await check(["profile","update","--description","Synthetic profile"],"",!hub,hub);
 await check(["send","Team"],"",true,hub,"demo","\ufeff hi \ufeff");
 await check(["send","Team"],"",true,hub,"demo","  first\nsecond \n");
 await check(["send","Team"],"",false,hub);
 await check(["status"],"",false,hub,"");
 await check(["status"],"",false,hub,"absent");
 for(const args of [["status"],read,send])await check(args,"",args!==send,hub,"reader");
 for(const code of [...Object.keys(failuresByCode),"plain"])await check(read,code,false,hub);
 for(const scenario of ["partial","cached"])await check(batch,scenario,scenario!=="partial",hub);
 for(const s of ["encoded","bad","broken","escape","bare","existing"])await check(download,s,s!=="existing",hub);
 for(const outcome of [{state:"paired"},{state:"paired",account:null},{state:"paired",account:12345678},
                       {state:"error"},{state:"error",message:null}]){
  for(const flags of [[],["--json"]])await check([...pair,...flags],"outcome:"+JSON.stringify(outcome),outcome.state==="paired",hub);
 }
 for(const s of ["expired","error","AUTH_FAILED","VAULT_LOCKED",""])await check([...pair,"--json"],s,!s,hub);
 await check([...pair,"--read-only"],"",true,hub,"");
 await check([...pair,"--phone","+1 (234) 567-890","--json"],"",true,hub,"");
}
mode="qr";
const qr=await run(["whatsapp",...pair,"--profile","demo"],true,false,"");
assert.equal(qr.status,0);
assert.match(qr.err,/Waiting for the scan/);
assert.match(qr.err,/[█▄▀]/);
assert(!qr.err.includes("synthetic-pairing-payload"));
for(const s of ["stale","missing-token"])await check(["status"],s,false);
await check(["chats","--limit","\ufeff3\ufeff"]);
await check([...pair,"--phone","\ufeff+12\ufeff345678","--json"],"code");
for(const value of ["\ufeff","+12\u0085345678","","abc","invalid@domain","123@lid","0","+","123","00334455"])await check([...pair,"--phone",value,"--json"],"",false);
await check([...pair,"--phone","+12345678","--json"],"code");
await check([...pair,"--json"],"qr");
await check([...pair,"--json"],"saving",true,true);
await check([...pair,"--phone","+12345678","--read-only"],"code");
await check(["download","Team","doc","--out",out+"/nested/"]);
await check(["download","Team","doc","--out",out+"/nested/../custom"]);
for(const args of [["gcal","list"],["gcal","event"],["gtasks","complete"],["gtasks","uncomplete"],["whatsapp","chats"],["whatsapp","inbox"]]){
 const cmd=[...args,"--help"];
 assert.deepEqual(await run(cmd,true,false,""),await run(cmd,false,false,""));
}
interrupted.stop(true);server.stop(true);rmSync(home,{recursive:true,force:true});
assert.equal(failures,0);
console.log("Matched "+count+" WhatsApp CLI cases and 6 command aliases");
