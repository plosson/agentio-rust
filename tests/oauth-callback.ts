import assert from "node:assert/strict";
import {decryptVault} from "../../src/vault/crypto";
import {readFileSync,existsSync,mkdtempSync,writeFileSync,rmSync} from "node:fs";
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
  async reauthenticate(previous,name,ctx){
   const {credentials}=await this.setup({},ctx);
   return {...credentials,previous:previous.code,name};
  },
  async setup(options,ctx){
   if(process.env.RETRY){
     try{
       await ctx.oauth({serviceName:"Example",port:3000,authorizationUrl(){return "https://example.test/authorize"}});
       throw Error("busy port accepted");
     }catch(e){if(e.code!=="CONFIG_ERROR")throw e}
     for(let i=0;i<12;i++){
       try{
         await ctx.oauth({serviceName:"Example",host:"127.0.0.1",port:3002,
           authorizationUrl(){throw Error("provider cancelled")}});
       }catch(e){if(e.message!=="provider cancelled")throw e}
     }
   }
   const answer=await ctx.oauth({serviceName:"Example",expectedState:process.env.EMPTY_STATE?"":"expected",
    path:"/auth/return",host:"127.0.0.1",port:process.env.FIXED?3000:undefined,
    authorizationUrl(redirect){const url=new URL("https://example.test/authorize");
     url.searchParams.set("redirect_uri",redirect);url.searchParams.set("state","expected");return url.href}
   });
   return {credentials:answer,suggestedProfileName:"demo",info:JSON.stringify(Object.entries(answer),(_,v)=>v===undefined?"<undefined>":v)}
  },validate(){return {valid:true}}
 },commands:[{path:"info",description:"Show input",examples:["agentio example info"],run(_,ctx){return ctx.credentials}}]
};
`);
let count=0,expectedPort=3002;
const held:Bun.Server[]=[];
function occupy(port:number,hostname="127.0.0.1"){
 held.push(Bun.serve({port,hostname,fetch(){return new Response("occupied",{status:409})}}));
}
async function run(cmd:string[],service:string,scenario:string,paste:boolean,renew=false){
 const external=service==="example";
 const args=renew?["profile","reauth",service,"demo"]:[service,"profile","add","--profile","demo"];
 if(external&&paste)args.push("--no-browser");
 async function grant(){
  const config=env(cmd);
  const path=readFileSync(config.AGENTIO_HOME+"/vault.path","utf8").trim();
  const data=JSON.parse(await decryptVault(readFileSync(path,"utf8"),config.AGENTIO_PASSPHRASE));
  return data.credentials.example.demo;
 }
 const before=renew?await grant():null;
 const proc=Bun.spawn([...cmd,...args],{env:{...env(cmd),EMPTY_STATE:scenario==="empty-state"?"1":"",RETRY:scenario==="retry"?"1":"",FIXED:scenario==="fixed"?"1":""},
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
   assert.equal(redirect,external?"http://127.0.0.1:3002/auth/return":"http://localhost:"+expectedPort+"/callback");
   const url=new URL(redirect);
   if(!["empty-state","missing-state"].includes(scenario))url.searchParams.set("state",scenario==="state"?"wrong":state);
   if(scenario==="denied"||scenario==="ipv6"){
    url.searchParams.set("error","access_denied");
    url.searchParams.set("error_description","No consent");
   }else if(scenario!=="missing"){
    url.searchParams.set("code","demo+code");
    if(scenario!=="empty-state")url.searchParams.set("iss","https://example.test");
   }
   if(paste){
    const value=scenario==="bare"?"demo-code":scenario==="malformed"?"http://[":url.href;
    if(scenario==="cr"){
     proc.stdin.write("renewed-code\r");
     await proc.stdin.flush();
    }else{
     proc.stdin.write(scenario==="bom"?"\ufeff"+value+"\r\n":value+"\n");
     proc.stdin.end();
    }
   }else{
    url.hostname=scenario==="ipv6"?"[::1]":"127.0.0.1";
    const noise=await fetch(new URL("/favicon.ico",url));
    assert.equal(noise.status,404);
    const res=await fetch(url,{method:renew?"POST":"GET"});
    page=[res.status,res.headers.get("content-type"),await res.text()];
   }
  }
  const status=await proc.exited;
  assert.equal(sent,!["fixed","exhausted"].includes(scenario),err);
  assert.equal(status===0,["success","empty-state","bare","retry","cr","bom"].includes(scenario),err);
  const after=renew?await grant():null;
  if(renew){
   if(status!==0)assert.deepEqual(after,before);
   else{
    assert.equal(after.previous,before.code);
    assert.equal(after.name,"demo");
    assert.equal(after.code,scenario==="cr"?"renewed-code":"demo+code");
   }
  }
  return {status,err,page,redirect,after,out:await new Response(proc.stdout).text()};
 }finally{proc.kill()}
}
async function check(service:string,scenario:string,paste=false,renew=false){
 const expected=await run(reference,service,scenario,paste,renew);
 const actual=await run(rust,service,scenario,paste,renew);
 assert.deepEqual(actual,expected);
 count++;
}
try{
 for(const cmd of [reference,rust])assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env:env(cmd)}).exitCode,0);
 occupy(3000);occupy(3001);
 // Localhost must reserve a port usable by both browser address families.
 // The provider refusal ends the flow without contacting GitHub.
 occupy(3002,"::1");
 expectedPort=3003;
 await check("github","ipv6");
 await check("github","denied");
 held.pop()!.stop(true);
 expectedPort=3002;
 for(const service of ["github","example"]){
  for(const scenario of ["denied","missing","state"]){
   await check(service,scenario);
   await check(service,scenario,true);
  }
  await check(service,"malformed",true);
 }
 for(const paste of [false,true]){
  await check("example","empty-state",paste);
  await check("example","missing-state",paste);
 }
 await check("example","success");await check("example","success",true);
 await check("example","retry",true);await check("example","bare",true);await check("example","fixed");
 for(const scenario of ["denied","missing","state","success"])await check("example",scenario,false,true);
 for(const scenario of ["bom","cr"])await check("example",scenario,true,true);
 for(let port=3002;port<=3010;port++)occupy(port);
 await check("github","exhausted");
 console.log(count+" OAuth listener, callback page, CLI and pasted redirect comparisons passed");
}finally{
 for(const server of held)server.stop(true);
 rmSync(home,{recursive:true,force:true});
}
