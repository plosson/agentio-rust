import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
import catalog from "../catalog.json";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/dispatch-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PASSPHRASE:"disposable dispatch fixture",
 AGENTIO_PLUGIN_PATHS:"",AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
// Exercise the real CLI entrypoints with the minimum required arguments.
// The local vault has no profiles. The hub lists profiles but refuses reads,
// so the request trace also checks validation order and credential access.
const remote=process.argv.includes("--hub");
const profiles=catalog.services.map(service=>({service,name:"demo",readOnly:true,hasCredentials:true}));
async function run(binary:string[],args:string[]){
 const calls:string[]=[];
 const server=remote?Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
   const {pathname,search}=new URL(req.url);
   calls.push(req.method+" "+pathname+search);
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
const commands=catalog.docs.commands.filter(c=>c.group==="service");
assert.equal(commands.length,405);
assert.equal(new Set(commands.map(c=>c.command.split(" ")[1])).size,34);
let index=0,failures=0;
async function worker(){
 while(index<commands.length){
   const cmd=commands[index++];
   const args=cmd.command.split(" ").slice(1);
   for(const arg of catalog.syntax[cmd.command])if(arg.required)args.push("example");
   for(const opt of cmd.options){
     if(opt.required){
       args.push(opt.long);
       if(opt.takesValue==="required")args.push("example");
     }
   }
   if(cmd.options.some(opt=>opt.long==="--json"))args.push("--json");
   const [b,r]=await Promise.all([run(reference,args),run(rust,args)]);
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
 console.log(remote?"Hub":"Local",commands.length+" service command dispatch comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
