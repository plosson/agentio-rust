import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/sdk-grant-"),file=home+"/plugin.ts";
writeFileSync(file,`
const inspect=c=>Object.values(c).map(s=>s.charCodeAt(0)).join(",");
export default {apiVersion:1,id:"example",displayName:"Example",description:"Inspect character codes",
  profile:{
    setup(){},
    reauthenticate(c){return {type:typeof c,codes:c==null?"absent":inspect(c)}},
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
   if(mode==="unit")return Response.json({credentials:"\ud83d",readOnly:false});
   if(mode==="units")return Response.json({credentials:{0:"\ud83d",2:"λ",3:"\ude80"},readOnly:false});
   if(mode==="denied")return Response.json({code:"NOT_FOUND",error:"Sign-in is required",suggestion:"Sign in again"},{status:404});
   if(mode==="omitted")return Response.json({readOnly:true});
   if(mode.startsWith("envelope:"))return new Response(mode.slice(9));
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
 for(mode of ["unit","units","empty","error","missing","malformed","false","0",'""',"denied","omitted","envelope:[]","envelope:false","envelope:null","envelope:42",'envelope:"text"',"envelope:  null ","envelope:{bad"]){
   const cases=[["example","show","--json"],["status","--json"],["profile","reauth","example","demo"]];
   for(const args of cases){
     const expected=await run(["bun","../src/index.ts"],args),actual=await run(["./target/release/agentio"],args);
     if(mode==="units"||mode==="unit"){
       assert.equal(expected.status,0,expected.err);
       assert(JSON.stringify(expected).includes(mode==="unit"?"55357":"55357,955,56960"));
     }else if(args[0]==="example")assert.notEqual(expected.status,0);
     if(args[0]==="profile"){
       assert(expected.events.includes("POST /v1/profiles/example/demo/credentials?refresh=false"));
       const writes=expected.events.filter(e=>e.startsWith("PUT "));
       assert.equal(writes.length,expected.status===0?1:0,mode);
       if(mode==="omitted")assert.equal(JSON.parse(expected.events.at(-1)!).credentials.type,"undefined");
       if(mode==="empty"||mode==="missing")assert.equal(JSON.parse(expected.events.at(-1)!).credentials.type,"object");
     }
     assert.deepEqual(actual,expected,mode+" "+args.join(" "));
     count++;
   }
 }
 console.log(count+" remote SDK command, validation, renewal and error comparisons passed");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
