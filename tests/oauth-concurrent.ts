import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/parallel-oauth-"),plugin=home+"/plugin.ts";
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const phrase="temporary OAuth vault";
writeFileSync(plugin,`
export default {apiVersion:1,id:"example",displayName:"Example",description:"Concurrent callbacks",
 profile:{browserSignIn:true,async setup(options,ctx){
   const start=(id,port)=>ctx.oauth({
     serviceName:id,host:"127.0.0.1",port,path:"/"+id,expectedState:id,
     authorizationUrl(redirect){
       if(id==="cancel")throw Error("cancelled");
       return "https://example.test/"+id+"?redirect="+encodeURIComponent(redirect);
     }
   });
   const first=start("first",3111);
   const cancel=start("cancel",3113).catch(e=>e.message);
   const second=start("second",3112).catch(e=>({code:e.code}));
   const order=[];
   first.then(()=>order.push("first"));
   second.then(()=>order.push("second"));
   const helper=await ctx.runInTerminal(["sh","-c","sleep 0.1; exit 7"]);
   const label=process.env.ASK ? ctx.prompt("Account label:") : undefined;
   ctx.log("helper finished",helper);
   const b=await second;
   ctx.log("second finished");
   return {credentials:{first:await first,second:b,cancel:await cancel,helper,order,label:await label}};
 },async reauthenticate(previous,name,ctx){
   const {credentials}=await this.setup({},ctx);
   return {...credentials,previous:previous.second.code,name};
 },validate(){return {valid:true}}},
 commands:[{path:"info",description:"Profile info",examples:["agentio example info"],run(){return {}}}]
};
`);
async function run(binary:string[],scenario:string){
 const dir=home+(binary===rust?"/rust":"/bun");
 const env={...process.env,HOME:dir,ASK:scenario==="paste"?"yes":"",AGENTIO_HOME:dir,AGENTIO_PLUGIN_PATHS:plugin,
   AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
 if(!existsSync(dir+"/vault.path"))
  assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env}).exitCode,0);
 const profile=scenario==="renew"?"mismatch":scenario;
 const args=scenario==="renew"?["profile","reauth","example",profile]:["example","profile","add","--profile",profile,"--no-browser"];
 const proc=Bun.spawn([...binary,...args],
  {env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:6000});
 let err="",stage=0;
 const callback=async(id:string,port:number,state=id)=>{
   const base="http://127.0.0.1:"+port+"/"+id;
   assert(err.includes(encodeURIComponent(base)),err);
   const url=base+"?code="+id+"-code&state="+state;
   if(scenario==="paste"&&id==="second"){
     proc.stdin.write(url+"\n");
     await proc.stdin.flush();
     return;
   }
   const r=await fetch(url,{signal:AbortSignal.timeout(2000)});
   assert.equal(r.status,id===state?200:400);
   await r.text();
 };
 try{
   for await(const chunk of proc.stderr){
     err+=new TextDecoder().decode(chunk);
     if(!stage&&err.includes("helper finished 7")&&err.includes("example.test/second?")&&err.includes("example.test/first?")){
       stage++;
       await callback("second",3112,scenario==="mismatch"?"first":"second");
     }
     if(stage===1&&err.includes("second finished")){
       stage++;
       await callback("first",3111);
     }
     if(stage===2&&err.includes("Account label:")){
       stage++;
       proc.stdin.write("account\n");
       await proc.stdin.flush();
     }
   }
   assert.equal(await proc.exited,0,err);
   assert.equal(stage,scenario==="paste"?3:2);
   const path=readFileSync(dir+"/vault.path","utf8").trim();
   const vault=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
   const result=vault.credentials.example[profile];
   if(scenario==="renew"){
     assert.equal(result.name,profile);
     assert.equal(result.previous,"AUTH_FAILED");
   }
   assert.deepEqual(result.order,["second","first"]);
   assert.equal(result.first.code,"first-code");
   assert.equal(result.second.code,scenario==="mismatch"?"AUTH_FAILED":"second-code");
   assert.equal(result.cancel,"cancelled");
   assert.equal(result.helper,7);
   if(scenario==="paste")assert.equal(result.label,"account");
   return result;
 }finally{proc.kill()}
}
try{
 for(const scenario of ["success","mismatch","renew"]){
   const expected=await run(reference,scenario);
   assert.deepEqual(await run(rust,scenario),expected);
 }
 // Deliver a pasted URL only to its matching listener, never both promises.
 await run(rust,"paste");
 console.log("Concurrent OAuth callbacks, cancellation, helper progress and isolated paste passed");
}finally{rmSync(home,{recursive:true,force:true})}
