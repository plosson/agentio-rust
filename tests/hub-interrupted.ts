import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync,writeFileSync} from "node:fs";
import {createServer} from "node:net";
import {once} from "node:events";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/hub-interrupted-"),plugin=home+"/sample.ts";
writeFileSync(plugin,`
export default {apiVersion:1,id:"sample",displayName:"Sample",description:"Transfer fixture",
 profile:{setup(){return {credentials:{}}},validate(){return {valid:true}}},
 commands:[{path:"show",description:"Show label",examples:["agentio sample show"],run(){return "done"}}]};
`);
const listing={profiles:["secrets","sample","whatsapp"].map(service=>({service,name:"demo",readOnly:false,hasCredentials:true})),canManageProfiles:true,services:[]};
let chunked=false,target="",status=200,calls:string[]=[],count=0,failures=0;
// Send valid JSON but promise more bytes. A disconnect after the headers
// is different from either an invalid JSON document or a refused connection.
const server=createServer(socket=>{
 let input="",sent=false;
 socket.on("error",()=>{});
 socket.on("data",chunk=>{
  if(sent)return;
  input+=chunk.toString("latin1");
  const end=input.indexOf("\r\n\r\n");
  if(end<0)return;
  const headers=input.slice(0,end);
  const length=Number(/^content-length:\s*(\d+)/im.exec(headers)?.[1]??0);
  if(input.length<end+4+length)return;
  sent=true;
  const [method,path]=headers.split(" ");
  const route=method+" "+path;
  calls.push(route);
  const cut=target===route;
  const code=cut?status:200;
  const payload=JSON.stringify(code>=400?{error:"incomplete detail"}:
   path==="/v1/profiles"?listing:
   path.endsWith("/credentials")?{credentials:{values:{A:"sample"}},readOnly:false}:
   path.endsWith("/pair")?{state:"paired",account:"demo"}:
   path.endsWith("/contacts")?[]:{ok:true});
  if(cut&&chunked){
   // Omit the terminating zero-length chunk after a valid JSON chunk.
   socket.write("HTTP/1.1 200 OK\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n"+payload.length.toString(16)+"\r\n"+payload+"\r\n");
  }else socket.write("HTTP/1.1 "+code+" Reply\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: "+(payload.length+(cut?50:0))+"\r\n\r\n"+payload);
  if(cut)setTimeout(()=>socket.end(),80);
  else socket.end();
 });
});
server.listen(0,"127.0.0.1");
await once(server,"listening");
const addr=server.address();
assert(addr&&typeof addr!=="string");
const url="http://127.0.0.1:"+addr.port;
const token="agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo";
async function run(args:string[],rust:boolean){
 calls=[];
 const env={...process.env,HOME:home,AGENTIO_HOME:home+(rust?"/rust":"/bun"),AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",
    AGENTIO_PLUGIN_PATHS:plugin,AGENTIO_TOKEN:args[0]==="login"?"":token};
 const command=rust?["./target/release/agentio"]:["bun","../src/index.ts"];
 const child=Bun.spawn([...command,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:8000});
 const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 assert(!(out+err).includes(token));
 return {code,out,err,calls};
}
async function check(route:string,args:string[],code=200){
 target=route;status=code;
 const expected=await run(args,false),actual=await run(args,true);
 try{
  assert.equal(expected.calls.filter(c=>c===target).length,1);
  assert.notEqual(expected.code,0);
  assert.deepEqual(actual,expected);
 }catch(e){failures++;console.error(route,code,JSON.stringify({expected,actual}).slice(0,800))}
 count++;
}
try{
 await check("GET /v1/profiles",["profile","list"]);
 await check("POST /v1/device",["login",url,"--no-browser","--name","test","--json"]);
 for(const code of [200,401,503]){
  await check("POST /v1/profiles/secrets/demo/credentials",["secrets","list"],code);
  await check("POST /v1/profiles/sample/demo/credentials",["sample","show"],code);
  await check("PUT /v1/profiles/secrets/demo",["secrets","set","KEY","fixture"],code);
  await check("PATCH /v1/profiles/secrets/demo",["profile","rename","secrets","demo","other"],code);
  await check("DELETE /v1/profiles/secrets/demo",["profile","remove","secrets","demo"],code);
  await check("GET /v1/sessions/whatsapp/demo",["whatsapp","status"],code);
  await check("POST /v1/sessions/whatsapp/demo/contacts",["whatsapp","contacts"],code);
  await check("POST /v1/sessions/whatsapp/demo/pair",["whatsapp","profile","add","--profile","demo","--json"],code);
 }
 chunked=true;
 await check("POST /v1/profiles/secrets/demo/credentials",["secrets","list"]);
 await check("PUT /v1/profiles/secrets/demo",["secrets","set","KEY","fixture"]);
 await check("GET /v1/sessions/whatsapp/demo/pair",["whatsapp","profile","add","--profile","demo","--json"]);
 assert.equal(failures,0);
 console.log(count+" interrupted hub transfer comparisons passed");
}finally{
 server.close();rmSync(home,{recursive:true,force:true});
}
