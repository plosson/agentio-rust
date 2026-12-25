import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
import {createHash} from "node:crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/remote-client-");
const name="dev-team_1.2~!'()* +é";
const token=(url:string)=>"agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo";
let mode="",calls:string[]=[],count=0,failures=0;
const definition={v:1,url:"https://example.test/mcp",displayName:"Example",
  catalog:{fetchedAt:"now",fromProfile:name,hash:"test",tools:[]}};
const hash=createHash("sha256").update(JSON.stringify(definition)).digest("hex");
const hub=Bun.serve({hostname:"127.0.0.1",port:0,idleTimeout:30,async fetch(req){
 const path=new URL(req.url).pathname;
 calls.push(req.method+" "+path);
 if(path==="/v1/profiles"){
   if(mode==="timeout")await Bun.sleep(20000);
   const profiles=["secrets","whatsapp","custom"].map(service=>({service,name,readOnly:false,hasCredentials:true}));
   return Response.json({profiles,...mode==="legacy"?{}:{canManageProfiles:mode!=="denied"},
     services:mode==="dynamic"?[{kind:"mcp",id:"custom",hash}]:[]});
 }
 if(path==="/v1/services/custom")return Response.json({kind:"mcp",hash,definition});
 if(path.endsWith("/credentials"))return Response.json({credentials:{values:{sample:"synthetic"}},readOnly:false});
 if(path.startsWith("/v1/sessions/")&&path.endsWith("/pair"))return Response.json({error:"unexpected pairing attempt"},{status:403});
 if(path.startsWith("/v1/sessions/"))return Response.json({state:"open",account:"+12345678"});
 return Response.json({ok:true});
}});
const reset=Bun.listen({hostname:"127.0.0.1",port:0,socket:{
 data(socket){socket.end()}
}});
async function run(args:string[],reference:boolean){
 calls=[];
 const base=mode==="offline"?"http://127.0.0.1:1":mode==="reset"?"http://127.0.0.1:"+reset.port:hub.url.origin;
 const config=home+(reference?"/bun":"/rust");
 const env={...process.env,HOME:home,AGENTIO_HOME:config,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",
    AGENTIO_TOKEN:args[0]==="login"?"":token(base)};
 const command=reference?["bun","../src/index.ts"]:["./target/release/agentio"];
 const proc=Bun.spawn([...command,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:24000});
 const [status,out,err]=await Promise.all([proc.exited,new Response(proc.stdout).text(),new Response(proc.stderr).text()]);
 assert(status!==null);
 assert(!out.includes("agio1.")&&!err.includes("agio1."));
 return {status,out,err,calls};
}
async function check(...args:string[]){
 const expected=await run(args,true),actual=await run(args,false);
 if(["legacy","denied","timeout"].includes(mode)){
   assert.notEqual(expected.status,0);
   assert.deepEqual(expected.calls,["GET /v1/profiles"]);
 }
 if(mode==="dynamic")assert.equal(expected.calls.filter(c=>c==="GET /v1/profiles").length,1);
 count++;
 try{assert.deepEqual(actual,expected)}
 catch(e){failures++;console.error(mode,args.join(" "),JSON.stringify({expected,actual}).slice(0,900))}
}
try{
 for(mode of ["denied","legacy"]){
   await check("mcp","add","sample","invalid-url");
   await check("mcp","remove","unknown");
   await check("whatsapp","profile","add","--profile","new","--json");
   await check("profile","add","whatsapp","--profile","new");
   await check("secrets","profile","add","--profile","new");
   await check("profile","remove","secrets",name);
 }
 mode="allowed";
 await check("secrets","list","--profile",name,"--json");
 await check("whatsapp","status","--profile",name,"--json");
 await check("whatsapp","status","--profile",name);
 await check("profile","rename","secrets",name,"second");
 await check("profile","remove","secrets",name);
 mode="dynamic";
 await check("custom","profile","list");
 await check("custom","profile","rename","--profile",name,"--to","other");
 await check("custom","profile","remove","--profile",name);
 mode="offline";
 await check("login","http://127.0.0.1:1","--no-browser","--name","test","--json");
 await check("profile","list");
 await check("status","--json");
 mode="reset";
 await check("profile","list");
 mode="timeout";
 await check("profile","list");
 assert.equal(failures,0);
 console.log(count+" remote client request, error and permission comparisons passed");
}finally{reset.stop(true);hub.stop(true);rmSync(home,{recursive:true,force:true})}
