import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/sdk-grant-"),file=home+"/plugin.ts";
writeFileSync(file,`
const inspect=c=>Object.values(c).map(s=>s.charCodeAt(0)).join(",");
export default {apiVersion:1,id:"example",displayName:"Example",description:"Inspect character codes",
  profile:{
    setup(){},
    reauthenticate(c){return {codes:inspect(c)}},
    validate({credentials}){return {valid:true,info:inspect(credentials)}}
  },
  commands:[{path:"show",description:"Show",examples:["agentio example show"],
    run(_,ctx){return inspect(ctx.credentials)}}]
};
`);
let events:string[]=[],mode="units";
const hub=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const {pathname,search}=new URL(req.url);
 events.push(req.method+" "+pathname+search);
 if(pathname==="/v1/profiles")return Response.json({profiles:[{service:"example",name:"demo",readOnly:false,hasCredentials:true}],canManageProfiles:true});
 if(pathname.endsWith("/credentials")){
   if(mode==="units")return Response.json({credentials:{0:"\ud83d",2:"λ",3:"\ude80"},readOnly:false});
   if(mode==="empty")return Response.json({credentials:null});
   if(mode==="error")return Response.json({code:"AUTH_EXPIRED",error:"Rejected"},{status:401});
   if(mode==="missing")return Response.json({error:"No credentials stored for example/demo"},{status:404});
   if(mode==="malformed")return new Response("{");
   return Response.json({credentials:JSON.parse(mode)});
 }
 if(req.method==="PUT"){
   events.push(JSON.stringify(await req.json()));
   return new Response(null,{status:204});
 }
 return new Response(null,{status:404});
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:hub.url.origin,kid:"fixture"})).toString("base64url")+".demo";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PLUGIN_PATHS:file,AGENTIO_TOKEN:token,NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
async function run(command:string[],args:string[]){
 events=[];
 const child=Bun.spawn([...command,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
 const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 assert.notEqual(status,null);
 return {status,out,err,events};
}
let count=0;
try{
 for(mode of ["units","empty","error","missing","malformed","false","0",'""']){
   const cases=[["example","show","--json"]];
   if(mode==="units")cases.push(["status","--json"],["profile","reauth","example","demo"]);
   for(const args of cases){
     const expected=await run(["bun","../src/index.ts"],args),actual=await run(["./target/release/agentio"],args);
     if(mode==="units"){
       assert.equal(expected.status,0,expected.err);
       assert(JSON.stringify(expected).includes("55357,955,56960"));
     }else assert.notEqual(expected.status,0);
     assert.deepEqual(actual,expected);
     count++;
   }
 }
 console.log(count+" remote SDK command, validation, renewal and error comparisons passed");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
