import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
import {networkInterfaces} from "node:os";
import catalog from "../catalog.json";
import {profileInputs} from "./dispatch-inputs";
assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/dispatch-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PASSPHRASE:"disposable dispatch fixture",
 AGENTIO_PLUGIN_PATHS:"",AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
// The minimal local and hub cases exercise validation order. Named cases
// must reach the requested profile even for commands that validate first.
const named=process.argv.includes("--named");
const remote=named||process.argv.includes("--hub");
const selected="Équipe #2 + QA";
const inputs=named?profileInputs(home):null;
const feed=named?Bun.serve({hostname:"127.0.0.1",port:0,fetch(){
  return new Response('<rss version="2.0"><channel><title>Fixture</title><item><title>Sample</title><guid>example</guid><description>Text</description></item></channel></rss>',
    {headers:{"Content-Type":"application/rss+xml"}});
}}):null;
const profiles=catalog.services.flatMap(service=>(named?["demo",selected]:["demo"]).map(name=>({
  service,name,readOnly:name!==selected,hasCredentials:true
})));
async function run(binary:string[],args:string[]){
 const calls:[string,string,string|null][]=[];
 const server=remote?Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
   const {pathname,search}=new URL(req.url);
   calls.push([req.method,pathname+search,req.headers.get("x-agentio-command")]);
   if(pathname==="/v1/profiles")return Response.json({profiles,canManageProfiles:false});
   return Response.json({code:"PERMISSION_DENIED",error:"Fixture denied"},{status:403});
 }}):null;
 const token=server?"agio1."+Buffer.from(JSON.stringify({v:1,url:server.url.origin,kid:"fixture"})).toString("base64url")+".demo":"";
 try{
   const child=Bun.spawn([...binary,...args],{env:{...env,AGENTIO_TOKEN:token},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:20000});
   const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
   assert.notEqual(code,null,args.join(" "));
   return {code,out,err,calls};
 }finally{server?.stop(true)}
}
function checkRoute(path:string,result:Awaited<ReturnType<typeof run>>){
 const [service,action]=path.split(" ");
 const expected:(typeof result.calls)=[["GET","/v1/profiles",null]];
 const profile=encodeURIComponent(selected);
 if(service==="whatsapp"){
   const base="/v1/sessions/whatsapp/"+profile;
   expected.push(action==="status"?["GET",base,null]:["POST",base+"/"+(action==="download"?"media":action),null]);
 }else if(service!=="rss"){
   expected.push(["POST","/v1/profiles/"+service+"/"+profile+"/credentials",path]);
 }
 assert.deepEqual(result.calls,expected,path);
 assert.equal(result.code,service==="rss"?0:2,path+" "+result.err);
 if(service!=="rss")assert.match(result.err,/PERMISSION_DENIED/,path);
}
const commands=catalog.docs.commands.filter(c=>c.group==="service");
assert.equal(commands.length,405);
assert.equal(new Set(commands.map(c=>c.command.split(" ")[1])).size,34);
let index=0,failures=0;
async function worker(){
 while(index<commands.length){
   const cmd=commands[index++];
   const args=cmd.command.split(" ").slice(1);
   const path=args.join(" "),defaults:string[]=[];
   for(const arg of catalog.syntax[cmd.command])if(arg.required)defaults.push("example");
   for(const opt of cmd.options){
     if(opt.required){
       defaults.push(opt.long);
       if(opt.takesValue==="required")defaults.push("example");
     }
   }
   if(inputs&&cmd.options.some(opt=>opt.long==="--profile")){
     args.push("--profile",selected,...inputs(path,defaults));
   }else{
     if(feed&&args[0]==="rss")defaults[0]=feed.url.origin+"/feed.xml";
     args.push(...defaults);
   }
   if(!named&&cmd.options.some(opt=>opt.long==="--json"))args.push("--json");
   const [b,r]=await Promise.all([run(reference,args),run(rust,args)]);
   if(named)checkRoute(path,b);
   if(JSON.stringify(b)!==JSON.stringify(r)){
     failures++;
     console.error(args.join(" "),JSON.stringify(b).slice(0,320),JSON.stringify(r).slice(0,320));
   }
 }
}
try{
 if(!remote)assert.equal((await run(rust,["vault","init","--no-migrate"])).code,0);
 await Promise.all(Array.from({length:4},worker));
 assert.equal(failures,0);
 console.log(named?"Named profile":remote?"Hub":"Local",commands.length+" service command dispatch comparisons passed");
}finally{feed?.stop(true);rmSync(home,{recursive:true,force:true})}
