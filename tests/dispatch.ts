import {strict as assert} from "node:assert";
import {Database} from "bun:sqlite";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {existsSync,mkdirSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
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
const localNamed=process.argv.includes("--local-named");
const named=localNamed||process.argv.includes("--named");
const remote=process.argv.includes("--named")||process.argv.includes("--hub");
const selected="Équipe #2 + QA";
const inputs=named?profileInputs(home):null;
const feed=named?Bun.serve({hostname:"127.0.0.1",port:0,fetch(){
  return new Response('<rss version="2.0"><channel><title>Fixture</title><item><title>Sample</title><guid>example</guid><description>Text</description></item></channel></rss>',
    {headers:{"Content-Type":"application/rss+xml"}});
}}):null;
const profiles=catalog.services.flatMap(service=>(named?["demo",selected]:["demo"]).map(name=>({
  service,name,readOnly:name!==selected,hasCredentials:true
})));
const referenceHome=home+"/reference";
async function seedProfiles(){
 const phrase=env.AGENTIO_PASSPHRASE;
 const vault=JSON.parse(await decryptVault(readFileSync(env.AGENTIO_HOME+"/vault.enc","utf8"),phrase));
 // Only the distractor has credentials. Any accidental fallback changes the usage record.
 for(const service of catalog.services){
   vault.config.profiles[service]=[{name:"demo",readOnly:true},{name:selected}];
   vault.credentials[service]={demo:{}};
 }
 const encrypted=await encryptVault(JSON.stringify(vault),phrase);
 mkdirSync(referenceHome);
 writeFileSync(referenceHome+"/vault.path",referenceHome+"/vault.enc");
 for(const dir of [referenceHome,env.AGENTIO_HOME])writeFileSync(dir+"/vault.enc",encrypted);
}
function events(dir:string){
 const db=new Database(dir+"/usage.db",{readonly:true});
 try{
   return db.query("SELECT service,profile,command,outcome FROM events ORDER BY command").all();
 }finally{db.close()}
}
async function run(binary:string[],args:string[]){
 const calls:[string,string,string|null][]=[];
 const localSession=localNamed&&args[0]==="whatsapp";
 const config=localNamed&&binary===reference?referenceHome:env.AGENTIO_HOME;
 const dir=localSession?mkdtempSync(home+"/session-"):config;
 const server=remote||localSession?Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
   const {pathname,search}=new URL(req.url);
   calls.push([req.method,pathname+search,req.headers.get("x-agentio-command")]);
   if(pathname==="/v1/profiles")return Response.json({profiles,canManageProfiles:false});
   return Response.json({code:"PERMISSION_DENIED",error:"Fixture denied"},{status:403});
 }}):null;
 if(localSession){
   writeFileSync(dir+"/vault.path",config+"/vault.enc");
   writeFileSync(dir+"/daemon.json",JSON.stringify({url:server!.url.origin,pid:process.pid,token:"fixture"}));
 }
 const token=server&&remote?"agio1."+Buffer.from(JSON.stringify({v:1,url:server.url.origin,kid:"fixture"})).toString("base64url")+".demo":"";
 try{
   const child=Bun.spawn([...binary,...args],{env:{...env,AGENTIO_HOME:dir,AGENTIO_TOKEN:token},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:20000});
   const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
   assert.notEqual(code,null,args.join(" "));
   return {code,out,err,calls};
 }finally{server?.stop(true)}
}
function checkRoute(path:string,result:Awaited<ReturnType<typeof run>>){
 const [service,action]=path.split(" ");
 const expected:(typeof result.calls)=remote?[["GET","/v1/profiles",null]]:[];
 const profile=encodeURIComponent(selected);
 if(service==="whatsapp"){
   const base="/v1/sessions/whatsapp/"+profile;
   expected.push(action==="status"?["GET",base,null]:["POST",base+"/"+(action==="download"?"media":action),null]);
 }else if(localNamed&&service!=="rss"){
   assert.equal(result.code,2,path);
   assert(result.err.includes('No credentials found for '+service+' profile "'+selected+'"'),path+" "+result.err);
   return;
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
 if(localNamed)await seedProfiles();
 await Promise.all(Array.from({length:4},worker));
 if(localNamed){
   const expected=events(referenceHome),actual=events(env.AGENTIO_HOME);
   const reads=commands.map(c=>c.command.slice("agentio ".length))
     .filter(command=>!command.startsWith("rss ")&&!command.startsWith("whatsapp ")).sort();
   assert.equal(reads.length,396);
   assert.deepEqual(expected,reads.map(command=>({
     service:command.split(" ")[0],profile:selected,command,outcome:"not_found"
   })));
   assert.deepEqual(actual,expected);
 }
 assert.equal(failures,0);
 console.log(localNamed?"Named local profile":named?"Named profile":remote?"Hub":"Local",commands.length+" service command dispatch comparisons passed");
}finally{feed?.stop(true);rmSync(home,{recursive:true,force:true})}
