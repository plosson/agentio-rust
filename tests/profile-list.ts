import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
import {Database} from "bun:sqlite";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/listings-");
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const names=["Zulu","école","_first","Alpha","alpha","École","eclair","alpha-1","alpha_2","ßeta","Åke","Zoë","世","丗","千","卄","丽","丼","中","⺦"];
const nameOnly=new Set(["chatgpt","claude","elastic","higgsfield","jev","metube","pagerio","picsi","secrets","whatsapp"]);
const services:string[]=require("../catalog.json").docs.commands.map(c=>c.command)
  .filter(c=>/^agentio [^ ]+ profile list$/.test(c)).map(c=>c.split(" ")[1]);
const creds:Record<string,object>={
  ...Object.fromEntries(services.map(service=>[service,{
    baseUrl:"https://base.test",siteUrl:"https://site.test",email:"user@example.test",
    displayName:"Demo",environment:"sandbox",organizationId:"example",userEmail:"owner@example.test",
    accessLevel:"full",type:"webhook",token:"PRIVATE_FIXTURE"
  }])),
  github:{username:"example"},slack:{type:"webhook",channelName:""},
  spotify:{displayName:"",userId:"listener"},memory:{baseUrl:"https://example.test",defaultGroup:""},
  recommand:{environment:"production",teamName:""},secrets:{secrets:{hidden:"PRIVATE_FIXTURE"}},
};
// Imported grants can lack optional account data or use numeric identifiers.
// Exercise the same public fields on disk and through a scoped hub.
function grant(service:string,name:string){
 if(name==="alpha")return {token:"PRIVATE_FIXTURE"};
 if(name==="eclair")return {environment:null,email:null,organizationId:1234,userEmail:"demo",userId:123,
   teamName:"",type:"token",displayName:"",username:42,baseUrl:"https://base.test",defaultGroup:73};
 if(name==="Zoë")return {environment:"",type:"token",teamName:null,organizationName:"",organizationId:"fallback",
   displayName:"Demo",userId:"fallback",email:"owner@example.test",accessLevel:"read"};
 return creds[service];
}
const profiles=Object.keys(creds).flatMap(service=>names.map((name,i)=>({
  service,name,readOnly:[1,"false",0,true,null,[],{}][i],hasCredentials:i!==0,
  description:[null,0,42,["legacy","text"],{}, "example",false][i]
})));
let large=false,release:()=>void=()=>{},stalled=false;
let mixed=false,active=0,peak=0,calls:string[]=[];
const hub=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const path=new URL(req.url).pathname;
 if(path==="/v1/profiles")return Response.json({profiles,canManageProfiles:false});
 const match=path.match(/^\/v1\/profiles\/([^/]+)\/([^/]+)\/credentials$/);
 if(!match)return new Response("wrong route",{status:400});
 const [,svc,raw]=match,name=decodeURIComponent(raw);
 calls.push([req.method,svc,name,req.headers.get("x-agentio-command")].join(" "));
 if(large&&name==="demo00"&&!calls.some(c=>c.includes("demo32"))){
   // Hold the first request until a later one arrives, even across a
   // worker limit. The timeout makes a stalled queue fail deterministically.
   await new Promise<void>(resolve=>{
     const timer=setTimeout(()=>{stalled=true;resolve()},1500);
     release=()=>{clearTimeout(timer);resolve()};
   });
 }
 if(large&&name==="demo32")release();
 if(large&&name==="demo01")return new Response("broken");
 active++;peak=Math.max(peak,active);
 await Bun.sleep(name==="Alpha"?65:15);
 active--;
 const fail=(code:string,status:number)=>Response.json({code,error:"fixture "+name,suggestion:"fixture help"},{status});
 if(name===names[0])return fail("NOT_FOUND",404);
 if(mixed&&name==="Alpha")return fail("TOKEN_EXPIRED",403);
 if(mixed&&name==="école")return fail("RATE_LIMITED",429);

 return Response.json({credentials:grant(svc,name),readOnly:false});
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:hub.url.origin,kid:"fixture"})).toString("base64url")+".demo";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:"disposable listing fixture",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
let count=0;
async function run(cmd:string[],args:string[],remote:boolean){
 calls=[];peak=0;
 const child=Bun.spawn([...cmd,...args],{env:{...env,AGENTIO_TOKEN:remote?token:""},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
 const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 assert(!out.includes("PRIVATE_FIXTURE")&&!err.includes("PRIVATE_FIXTURE"));
 let events:unknown[]=[];
 if(existsSync(home+"/usage.db")){
   const db=new Database(home+"/usage.db");
   events=db.query("SELECT service,profile,command,outcome FROM events ORDER BY service,profile,command").all();
   db.run("DELETE FROM events"); db.close();
 }
 return {status,out,err,calls:calls.sort(),events,overlap:peak>1};
}
async function compare(args:string[],remote:boolean){
 const expected=await run(reference,args,remote),actual=await run(rust,args,remote);
 assert.deepEqual(actual,expected);
 count++;
 return actual;
}
try{
 const init=Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env});
 assert.equal(init.exitCode,0,init.stderr.toString());
 const seed=Bun.spawnSync(["bun","-"],{env,stdin:Buffer.from(`
   import {updateVault} from "../src/vault/vault";
   const credentials=${JSON.stringify(Object.fromEntries(services.map(service=>[service,
     Object.fromEntries(names.map(name=>[name,grant(service,name)]))])))};
   await updateVault(v=>{
     for(const {service,hasCredentials,...entry} of ${JSON.stringify(profiles)}){
       (v.config.profiles[service]??=[]).push(entry);
       if(hasCredentials)(v.credentials[service]??={})[entry.name]=credentials[service][entry.name];
     }
   });
 `)});
 assert.equal(seed.exitCode,0,seed.stderr.toString());
 for(const remote of [false,true]){
   await compare(["profile","list","github"],remote);
   await compare(["profile","list"],remote);
   for(const service of Object.keys(creds)){
     const result=await compare([service,"profile","list","--strict"],remote);
     assert.equal(result.status,0,result.err);
     const reads=nameOnly.has(service)?0:names.length;
     assert.equal(remote?result.calls.length:result.events.length,reads);
     if(remote&&reads)assert(result.overlap);
   }
 }
 // A single imported non-string name can still be displayed and used
 // for a listing detail. Sorting can also fail before any detail read.
 for(const labels of [[42],[42,"text"],["text",42],["text",null],["text",undefined]]){
   const entries=labels.map(name=>({name,readOnly:true,description:"legacy"}));
   const seeded=Bun.spawnSync(["bun","-e",`
     import {updateVault} from "../src/vault/vault";
     await updateVault(v=>{
       v.config.profiles.github=${JSON.stringify(entries)};
       v.credentials.github={"42":{username:"legacy-user"}};
     });
   `],{env});
   assert.equal(seeded.exitCode,0,seeded.stderr.toString());
   await compare(["profile","list","github"],false);
   await compare(["github","profile","list","--strict"],false);
 }
 mixed=true;
 for(const flags of [[],["--strict"]]){
   const result=await compare(["github","profile","list",...flags],true);
   assert.equal(result.status,flags.length?2:0);
   assert(result.out.includes("ERROR TOKEN_EXPIRED")&&result.out.includes("ERROR RATE_LIMITED"));
 }
 large=true;
 profiles.splice(0,profiles.length,...Array.from({length:33},(_,i)=>({
   service:"github",name:"demo"+String(i).padStart(2,"0"),readOnly:false,hasCredentials:true,description:undefined
 })));
 const result=await compare(["github","profile","list","--strict"],true);
 assert.equal(result.calls.length,33);
 assert.match(result.out,/demo01 - ERROR UNKNOWN_ERROR/);
 assert.equal(stalled,false);
 console.log(count,"profile listing comparisons matched including usage, concurrent reads and strict errors");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
