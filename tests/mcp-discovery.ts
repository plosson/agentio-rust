import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync,writeFileSync} from "node:fs";
import {createHash} from "node:crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/mcp-discovery-");
const plugin=home+"/fixture.ts";
writeFileSync(plugin,`export default {apiVersion:1,id:"fixture",displayName:"External fixture",description:"Installed fixture",
  profile:{setup(){return {credentials:{}}},validate(){return {valid:true}}},
  commands:[{path:"show",description:"Show label",examples:["agentio fixture show"],run(){return "installed"}}]}`);
const ids=["zulu","alpine","mercury","bravo"];
let release:()=>void=()=>{},stalled=false;
let down=false,version=1,active=0,peak=0,calls:string[]=[],failures=0,count=0;
function entry(id:string){
 const definition={v:1,url:"https://example.test/mcp/"+id,displayName:id+" "+version,
   catalog:{fetchedAt:"now",fromProfile:"one",hash:"fixture",tools:id==="invalid"?
     [{name:"server_tool",slug:"tools",access:"read",inputSchema:{type:"object"}}]:id==="badchoices"?
     [{name:"lookup",slug:"lookup",access:"read",inputSchema:{properties:{tag:{enum:true}}}}]:[]}};
 const hash=createHash("sha256").update(JSON.stringify(definition)).digest("hex");
 return {kind:"mcp",hash,definition};
}
const hub=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const path=new URL(req.url).pathname;
 calls.push(req.method+" "+path);
 if(path==="/v1/profiles")return Response.json({
   profiles:ids.map(service=>({service,name:"one",hasCredentials:true})),
   canManageProfiles:true,services:ids.map(id=>({id,kind:"mcp",hash:entry(id).hash}))});
 if(path.startsWith("/v1/services/")){
   const id=path.split("/").pop()!;
   peak=Math.max(peak,++active);
   try{
     if(ids.length>16&&id==="zulu"&&!calls.includes("GET /v1/services/demo14")){
       await new Promise<void>(resolve=>{
         const timer=setTimeout(()=>{stalled=true;resolve()},1500);
         release=()=>{clearTimeout(timer);resolve()};
       });
     }
     if(id==="demo14")release();
     await Bun.sleep(id==="zulu"?180:40);
     if(down&&id==="zulu")return Response.json({error:"unavailable"},{status:503});
     return Response.json(entry(id));
   }finally{active--}
 }
 if(path.endsWith("/credentials"))return Response.json({error:"No credentials stored"},{status:404});
 return Response.json({error:"Not found"},{status:404});
}});
const url=hub.url.origin;
const token="agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo";
async function run(args:string[],client:string,safe:boolean){
 calls=[];peak=0;
 const command=client==="bun"?["bun","../src/index.ts"]:["./target/release/agentio"];
 const env={...process.env,HOME:home,AGENTIO_HOME:home+"/"+client,AGENTIO_TOKEN:token,
   AGENTIO_PLUGIN_PATHS:ids.includes("fixture")?plugin:"",AGENTIO_SAFE_MODE:safe?"1":"0",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
 const proc=Bun.spawn([...command,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
 const [status,out,err]=await Promise.all([proc.exited,new Response(proc.stdout).text(),new Response(proc.stderr).text()]);
 assert(status!==null);
 assert.equal(active,0);
 return {status,out,err,calls:calls.sort(),concurrent:peak>1};
}
async function check(args:string[],cold=true,safe=false){
 if(cold)version++;
 const expected=await run(args,"bun",safe),actual=await run(args,"rust",safe);
 assert(peak<=16);
 count++;
 try{
   assert.deepEqual(actual,expected);
   if(cold&&!safe)assert(expected.concurrent);
   if(expected.status===0&&args[0]==="mcp"&&args.includes("--json"))assert.deepEqual(JSON.parse(expected.out).map(r=>r.cmd),ids);
 }catch(e){failures++;console.error(args.join(" "),{cold,safe},expected.calls,actual.calls,expected.concurrent,actual.concurrent,String(e).slice(0,320))}
}
try{
 await check(["mcp","list","--json"]);
 await check(["mcp","list","--json"],false);
 await check(["--help"]);
 for(const args of [["--version"],["secrets","--help"],["profile","--help"],["profile","add","--help"],
    ["logout"],["reauth","--all"],["plugin","verify","--help"],["skill","--list"],["docs","--service","zulu","--format","json"]]){
   await check(args);
 }
 await check(["zulu","--help"]);
 await check(["zulu","profile","list"]);
 await check(["profile","list"]);
 await check(["vault","status","--json"]);
 await check(["status","--json"]);
 await check(["status","--json"],true,true);
 await check(["mcp","list","--json"],true,true);
 down=true;
 await check(["mcp","list","--json"]);
 for(const client of ["bun","rust"])rmSync(home+"/"+client+"/cache",{recursive:true,force:true});
 await check(["alpine","--help"]);
 await check(["mcp","list","--json"]);
 down=false;
 ids.push(...Array.from({length:15},(_,i)=>"demo"+i));
 await check(["mcp","list","--json"]);
 await check(["mcp","list","--json"],false);
 // The management inventory includes stored definitions even if their
 // generated commands conflict with installed plugins or cannot register.
 ids.splice(0,ids.length,"secrets","fixture","sample");
 for(const args of [["mcp","list","--json"],["mcp","list"],["mcp","add","fixture","invalid-url"],
   ["mcp","add","secrets","invalid-url"],["fixture","--help"],["secrets","--help"],["sample","--help"],["--help"]]){
   await check(args);
 }
 ids.push("invalid","badchoices");
 for(const args of [["mcp","list","--json"],["sample","--help"],["invalid","--help"],["badchoices","--help"],["badchoices","lookup","--profile","one"],["unknown","-h"],["profile","add","invalid"],["--help"]]){
   await check(args);
 }
 assert.equal(stalled,false);
 assert.equal(failures,0);
 console.log(count+" ordered multi-service MCP discovery comparisons passed");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
