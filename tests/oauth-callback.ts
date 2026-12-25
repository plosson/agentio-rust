import assert from "node:assert/strict";
import {existsSync,mkdtempSync,writeFileSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/callback-"),plugin=home+"/fixture.ts";
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const env=(cmd:string[])=>({...process.env,HOME:home,AGENTIO_HOME:home+(cmd===rust?"/rust":"/bun"),
 AGENTIO_PLUGIN_PATHS:plugin,AGENTIO_PASSPHRASE:"offline test vault",AGENTIO_NO_AUTO_UPDATE:"1",
 AGENTIO_GITHUB_CLIENT_ID:"test-id",AGENTIO_GITHUB_CLIENT_SECRET:"test-secret",NODE_ENV:"test"});
writeFileSync(plugin,`
export default {apiVersion:1,id:"example",displayName:"Example",description:"Callback fixture",
 profile:{
  browserSignIn:true,
  async setup(options,ctx){
   if(process.env.RETRY){
     try{
       await ctx.oauth({serviceName:"Example",port:3000,authorizationUrl(){return "https://example.test/authorize"}});
       throw Error("busy port accepted");
     }catch(e){if(e.code!=="CONFIG_ERROR")throw e}
     try{
       await ctx.oauth({serviceName:"Example",authorizationUrl(){throw Error("provider cancelled")}});
     }catch(e){if(e.message!=="provider cancelled")throw e}
   }
   const answer=await ctx.oauth({serviceName:"Example",expectedState:"expected",
    path:"/auth/return",host:"127.0.0.1",port:process.env.FIXED?3000:undefined,
    authorizationUrl(redirect){const url=new URL("https://example.test/authorize");
     url.searchParams.set("redirect_uri",redirect);url.searchParams.set("state","expected");return url.href}
   });
   return {credentials:answer,suggestedProfileName:"demo",info:JSON.stringify(Object.entries(answer).sort())}
  },validate(){return {valid:true}}
 },commands:[{path:"info",description:"Show input",examples:["agentio example info"],run(_,ctx){return ctx.credentials}}]
};
`);
let count=0;
const held:Bun.Server[]=[];
function occupy(port:number){
 held.push(Bun.serve({port,hostname:"127.0.0.1",fetch(){return new Response("occupied",{status:409})}}));
}
async function run(cmd:string[],service:string,scenario:string,paste:boolean){
 const external=service==="example";
 const args=[service,"profile","add","--profile","demo"];
 if(external&&paste)args.push("--no-browser");
 const proc=Bun.spawn([...cmd,...args],{env:{...env(cmd),RETRY:scenario==="retry"?"1":"",FIXED:scenario==="fixed"?"1":""},
  stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:8000});
 let err="",page=null,redirect="",sent=false;
 try{
  for await(const chunk of proc.stderr){
   err+=new TextDecoder().decode(chunk);
   if(sent||!err.includes("Redirect URL (or code):"))continue;
   sent=true;
   const link=err.match(/https:\/\/(?:github\.com|example\.test)\/\S+/)![0];
   const auth=new URL(link);
   redirect=auth.searchParams.get("redirect_uri")!;
   if(!external)assert.equal(auth.searchParams.get("scope"),"repo");
   const state=auth.searchParams.get("state")!;
   assert(state);
   err=err.replace(link,"AUTH-URL");
   assert.equal(redirect,external?"http://127.0.0.1:3002/auth/return":"http://localhost:3002/callback");
   const url=new URL(redirect);
   url.searchParams.set("state",scenario==="state"?"wrong":state);
   if(scenario==="denied"){
    url.searchParams.set("error","access_denied");
    url.searchParams.set("error_description","No consent");
   }else if(scenario!=="missing"){
    url.searchParams.set("code","demo+code");
    url.searchParams.set("iss","https://example.test");
   }
   if(paste){
    const value=scenario==="bare"?"demo-code":scenario==="malformed"?"http://[":url.href;
    proc.stdin.write(value+"\n");proc.stdin.end();
   }else{
    url.hostname="127.0.0.1";
    const noise=await fetch(new URL("/favicon.ico",url));
    assert.equal(noise.status,404);
    const res=await fetch(url);
    page=[res.status,res.headers.get("content-type"),await res.text()];
   }
  }
  const status=await proc.exited;
  assert.equal(sent,!["fixed","exhausted"].includes(scenario),err);
  assert.equal(status===0,["success","bare","retry"].includes(scenario),err);
  return {status,err,page,redirect,out:await new Response(proc.stdout).text()};
 }finally{proc.kill()}
}
async function check(service:string,scenario:string,paste=false){
 const expected=await run(reference,service,scenario,paste);
 const actual=await run(rust,service,scenario,paste);
 assert.deepEqual(actual,expected);
 count++;
}
try{
 for(const cmd of [reference,rust])assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env:env(cmd)}).exitCode,0);
 occupy(3000);occupy(3001);
 for(const service of ["github","example"]){
  for(const scenario of ["denied","missing","state"]){
   await check(service,scenario);
   await check(service,scenario,true);
  }
  await check(service,"malformed",true);
 }
 await check("example","success");await check("example","success",true);
 await check("example","retry",true);await check("example","bare",true);await check("example","fixed");
 for(let port=3002;port<=3010;port++)occupy(port);
 await check("github","exhausted");
 console.log(count+" OAuth listener, callback page, CLI and pasted redirect comparisons passed");
}finally{
 for(const server of held)server.stop(true);
 rmSync(home,{recursive:true,force:true});
}
