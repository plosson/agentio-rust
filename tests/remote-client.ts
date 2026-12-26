import {nestedMetadata} from "./nested-json";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,mkdirSync,rmSync,writeFileSync} from "node:fs";
import {createHash} from "node:crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/remote-client-");
const plugin=home+"/example.ts";
writeFileSync(plugin,`
export default {apiVersion:1,id:"example",displayName:"Example",description:"Hub encoding fixture",
 profile:{setup(){return {credentials:{}}},validate(){return {valid:true}}},
 commands:[{path:"show",description:"Show label",examples:["agentio example show"],run(_,ctx){return ctx.credentials.label}}]};
`);
const name="dev-team_1.2~!'()* +é";
const token=(url:string)=>"agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo";
let mode="",calls:string[]=[],usage:string[][]=[],count=0,failures=0;
let listingReply:(()=>Response)|undefined;
const failuresToCheck=["proxy","malformed","missing","empty","absent","unknown","expired","locked","false","zero","blank"];
const restricted=["usage","key","vault","daemon","reauth","mcp"];
const definition={v:1,url:"https://example.test/mcp",displayName:"Example",
  catalog:{fetchedAt:"now",fromProfile:name,hash:"test",tools:restricted.map(slug=>({slug,name:slug,access:"read",inputSchema:{type:"object"}}))}};
const hash=createHash("sha256").update(JSON.stringify(definition)).digest("hex");
let foreignCalls=0;
const foreign=Bun.serve({hostname:"127.0.0.1",port:0,fetch(){
 foreignCalls++;
 return Response.json({profiles:[]});
}});
const hub=Bun.serve({hostname:"127.0.0.1",port:0,idleTimeout:30,async fetch(req){
 const url=new URL(req.url),path=url.pathname.replace(/^\/agent/,"");
 const body=await req.text();
 calls.push(req.method+" "+url.pathname+url.search);
 if(mode.startsWith("via") || mode==="prefix"){
   calls.push(JSON.stringify({body,type:req.headers.get("content-type"),
     auth:req.headers.get("authorization")==="Bearer "+token(hub.url.origin+(mode==="prefix"?"/agent":"")),
     command:req.headers.get("x-agentio-command")}));
   if(mode.startsWith("via") && !url.search)
     return new Response(null,{status:Number(mode.slice(3)),headers:{location:path+"?next=1"}});
 }
 if(mode==="loop")return new Response(null,{status:308,headers:{location:path}});
 if(mode==="foreign" || (mode==="foreign-write" && req.method==="PUT"))
   return new Response(null,{status:307,headers:{location:foreign.url.href}});
 if(path==="/v1/profiles"){
   if(mode==="deep-list")return Response.json({profiles:[{service:"secrets",name,readOnly:false,hasCredentials:true}],extra:nestedMetadata});
   if(listingReply)return listingReply();
   if(mode==="timeout")await Bun.sleep(20000);
   const profiles=["secrets","whatsapp","custom"].map(service=>({service,name,readOnly:false,hasCredentials:true}));
   if(mode.startsWith("encoded-")){
     profiles.push({service:"example",name,readOnly:false,hasCredentials:true});
     return new Response("\ufeff"+JSON.stringify({profiles,canManageProfiles:true}));
   }
   return Response.json({profiles,...mode==="legacy"?{}:{canManageProfiles:mode!=="denied"},
     services:(mode==="dynamic"||mode.startsWith("tools-"))?[{kind:"mcp",id:"custom",hash}]:[]});
 }
 if(path==="/v1/services/custom")return Response.json({kind:"mcp",hash,definition});
 if(path.endsWith("/credentials")){
   const reply=mode.replace(/^tools-/,"");
   usage.push(["x-agentio-command","x-agentio-host","x-agentio-version"].map(k=>req.headers.get(k)??""));
   assert.equal(body,"");
   if(reply==="encoded-error")return new Response('\ufeff{"code":"TOKEN_EXPIRED","error":"expired grant"}',{status:401});
   if(reply==="encoded-valid"&&path.startsWith("/v1/profiles/secrets/"))
     return new Response('\ufeff{"credentials":{"values":{"sample":"synthetic"}},"readOnly":false}');
   if(reply==="encoded-valid")return new Response('\ufeff{"credentials":{"values":{"sample":"synthetic"},"label":"\\ud800ok"},"readOnly":false}');
   if(reply==="encoded-invalid")return new Response(Buffer.concat([Buffer.from('{"credentials":{"values":{"sample":"synthetic"},"label":"bad'),Buffer.from([255]),Buffer.from('"}}')]));
   if(reply==="deep-error")return Response.json({code:"TOKEN_EXPIRED",error:"expired",extra:nestedMetadata},{status:401});
   if(reply==="deep-grant")return Response.json({credentials:{values:{sample:"synthetic"},extra:nestedMetadata},readOnly:false});
   if(reply==="false")return Response.json({credentials:false});
   if(reply==="zero")return Response.json({credentials:0});
   if(reply==="blank")return Response.json({credentials:""});
   if(reply==="proxy")return new Response("html",{status:502});
   if(reply==="malformed")return new Response("{");
   if(reply==="missing")return Response.json({});
   if(reply==="empty")return Response.json({credentials:null});
   if(reply==="unknown")return Response.json({error:"Service unavailable",suggestion:"Upgrade the hub"},{status:404});
   if(reply==="absent")return Response.json({error:"No credentials stored for profile"},{status:404});
   if(reply==="expired")return Response.json({code:"TOKEN_EXPIRED",error:"expired"},{status:401});
   if(reply==="locked")return Response.json({code:"VAULT_LOCKED"},{status:423});
   return Response.json({credentials:{values:{sample:"synthetic"}},readOnly:false});
 }
 if(path.startsWith("/v1/sessions/")&&mode==="encoded-valid")return new Response('\ufeff{"state":"open","account":"Example"}');
 if(path.startsWith("/v1/sessions/")&&path.endsWith("/pair"))return Response.json({error:"unexpected pairing attempt"},{status:403});
 if(path.startsWith("/v1/sessions/"))return Response.json({state:"open",account:"+12345678"});
 return Response.json({ok:true});
}});
const reset=Bun.listen({hostname:"127.0.0.1",port:0,socket:{
 data(socket){socket.end()}
}});
async function run(args:string[],reference:boolean){
 calls=[];usage=[];
 const base=mode==="offline"?"http://127.0.0.1:1":mode==="reset"?"http://127.0.0.1:"+reset.port:hub.url.origin+(mode==="prefix"?"/agent":"");
 const config=home+(reference?"/bun":"/rust");
 const env={...process.env,HOME:home,AGENTIO_HOME:config,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",
    AGENTIO_PLUGIN_PATHS:mode.startsWith("encoded-")?plugin:"",AGENTIO_TOKEN:args[0]==="login"?"":token(base)};
 if(mode.startsWith("file-")){
   mkdirSync(config,{recursive:true});
   const file=config+"/token";
   rmSync(file,{recursive:true,force:true});
   if(mode==="file-directory")mkdirSync(file);
   else writeFileSync(file,mode==="file-invalid"?Buffer.from([255]):mode==="file-empty"?" \ufeff ":mode==="file-override"?"invalid":token(base)+"\n");
   if(mode!=="file-override")env.AGENTIO_TOKEN=" ";
 }
 const command=reference?["bun","../src/index.ts"]:["./target/release/agentio"];
 // A restricted tool must fail before attempting to decode piped JSON.
 const stdin=mode==="dynamic"&&restricted.includes(args[1])?Buffer.from("{"):"ignore";
 const proc=Bun.spawn([...command,...args],{env,stdin,stdout:"pipe",stderr:"pipe",timeout:24000});
 const [status,out,err]=await Promise.all([proc.exited,new Response(proc.stdout).text(),new Response(proc.stderr).text()]);
 assert(status!==null);
 assert(!out.includes("agio1.")&&!err.includes("agio1."));
 return {status,out,err,calls,usage};
}
async function check(...args:string[]){
 const expected=await run(args,true),actual=await run(args,false);
 if(["legacy","denied","timeout"].includes(mode)){
   assert.notEqual(expected.status,0);
   assert.deepEqual(expected.calls,["GET /v1/profiles"]);
 }
 if(mode==="dynamic"&&restricted.includes(args[1])){
   assert.equal(expected.status,3);
   assert.match(expected.err,/not available in remote mode/);
   assert(!expected.calls.some(path=>path.includes("/credentials")));
 }
 if(mode.startsWith("encoded-")){
   if(mode==="encoded-error"&&args[0]!=="profile"){
     assert.notEqual(expected.status,0);
     assert.match(expected.err+expected.out,/expired grant/);
   }else{
     assert.equal(expected.status,0,args.join(" ")+" "+expected.err);
     if(args[0]==="example")assert.equal(JSON.parse(expected.out),mode==="encoded-valid"?"\ud800ok":"bad\ufffd");
   }
 }
 if(mode==="dynamic")assert.equal(expected.calls.filter(c=>c==="GET /v1/profiles").length,1);
 if(failuresToCheck.includes(mode.replace(/^tools-/,""))){
   assert.notEqual(expected.status,0);
   assert.equal(expected.calls.length,2);
   assert.equal(expected.usage.length,1);
   assert.match(expected.calls[1],/^POST .*\/credentials$/);
 }
 count++;
 try{assert.deepEqual(actual,expected)}
 catch(e){failures++;console.error(mode,args.join(" "),JSON.stringify({expected,actual}).slice(0,900))}
}
try{
 // A hub may expose legacy names alongside newer text profiles. The
 // listing determines presence before encoding a name into a request URL.
 for(const names of [[42], [null], [undefined], [false], [["a"]], [{id:"x"}], [{id:"x"},{id:"x"}],
                     [42,"42",42], ["a",42], [42,"a"], ["n","n"], [null,"null",undefined,"undefined"]]){
   mode="names-"+JSON.stringify(names);
   listingReply=()=>Response.json({canManageProfiles:true,profiles:names.map((name,i)=>({
     service:"secrets",name,description:"entry "+i,hasCredentials:i===names.length-1
   }))});
   for(const args of [["status","--json"],["status","--json","--no-test"],["status"],["profile","list"],["secrets","profile","list"],["profile","reauth","secrets"]]){
     await check(...args);
   }
 }
 listingReply=undefined;
 for(mode of ["deep-list","deep-grant","deep-error"])await check("secrets","get","sample","--profile",name);
 for(mode of ["denied","legacy"]){
   await check("mcp","add","sample","invalid-url");
   await check("mcp","remove","unknown");
   await check("whatsapp","profile","add","--profile","new","--json");
   await check("profile","add","whatsapp","--profile","new");
   await check("secrets","profile","add","--profile","new");
   await check("profile","remove","secrets",name);
 }
 for(mode of failuresToCheck){
   await check("secrets","list","--profile",name,"--json");
   await check("secrets","set","KEY","sample","--profile",name);
 }
 for(mode of ["encoded-valid","encoded-invalid","encoded-error"]){
   await check("profile","list");
   await check("example","show","--profile",name,"--json");
   await check("secrets","list","--profile",name,"--json");
   if(mode==="encoded-valid")await check("whatsapp","status","--profile",name);
 }
 mode="allowed";
 await check("secrets","list","--profile",name,"--json");
 await check("whatsapp","status","--profile",name,"--json");
 await check("whatsapp","status","--profile",name);
 await check("profile","rename","secrets",name,"second");
 await check("profile","remove","secrets",name);
 mode="dynamic";
 await check("custom","profile","list");
 for(const slug of restricted)await check("custom",slug,"--profile",name);
 await check("custom","profile","rename","--profile",name,"--to","other");
 await check("custom","profile","remove","--profile",name);
 for(const reply of [...failuresToCheck,"allowed"]){
   mode="tools-"+reply;
   await check("custom","tools","--profile",name);
 }
 for(mode of ["prefix","via301","via302","via303","via307","via308"]){
   await check("profile","list");
   await check("secrets","list","--profile",name,"--json");
   await check("secrets","set","KEY","hello 📝","--profile",name);
   await check("profile","rename","secrets",name,"second");
   await check("profile","remove","secrets",name);
 }
 // Discovery and dispatch share the same failed request. In particular,
 // management checks must fail before any mutation or credential request.
 for(const [label,reply] of Object.entries({
   invalidJson:()=>new Response("<html>Proxy error</html>"),
   missingProfiles:()=>Response.json({}),
   nullProfiles:()=>Response.json({profiles:null}),
   objectProfiles:()=>Response.json({profiles:{legacy:[]}}),
   stringProfiles:()=>Response.json({profiles:"legacy"}),
   nullRow:()=>Response.json({profiles:[null]}),
   deniedMalformed:()=>Response.json({canManageProfiles:false}),
   rejected:()=>Response.json({error:"Rejected"},{status:401}),
   busy:()=>Response.json({error:"Busy",suggestion:""},{status:503}),
 })){
   mode=label;
   listingReply=reply;
   for(const args of [
     ["profile","list"],["secrets","profile","list"],["secrets","list","--json"],
     ["status","--json"],["doctor"],["mcp","list","--json"],["profile","remove","secrets",name],
     ["secrets","profile","update","--profile",name,"--description","test"],
   ]){
     await check(...args);
     assert.deepEqual(calls,["GET /v1/profiles"]);
   }
 }
 for(const services of [[null],{},null,[]]){
   mode="serviceSummary";
   listingReply=()=>Response.json({profiles:[],services});
   await check("mcp","list","--json");
   assert.deepEqual(calls,["GET /v1/profiles"]);
 }
 mode="nullManagement";
 listingReply=()=>Response.json({profiles:[],canManageProfiles:null});
 await check("vault","status");
 await check("vault","status","--json");
 await check("status","--json");
 await check("profile","remove","secrets",name);
 listingReply=undefined;
 mode="loop";
 await check("profile","list");
 for(mode of ["foreign","foreign-write"]){
   const result=await run(["secrets","set","KEY","synthetic","--profile",name],false);
   assert.notEqual(result.status,0);
   assert.equal(foreignCalls,0);
 }
 mode="offline";
 await check("login","http://127.0.0.1:1","--no-browser","--name","test","--json");
 await check("profile","list");
 await check("status","--json");
 mode="reset";
 await check("profile","list");
 for(mode of ["file-directory","file-invalid","file-empty","file-override","file-valid"]){
   await check("profile","list");
   await check("vault","status","--json");
 }
 mode="timeout";
 await check("profile","list");
 assert.equal(failures,0);
 console.log(count+" remote client request, error and permission comparisons passed");
}finally{foreign.stop(true);reset.stop(true);hub.stop(true);rmSync(home,{recursive:true,force:true})}
