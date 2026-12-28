import {hostname} from "node:os";
import { strict as assert } from "node:assert";
import { mkdtempSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { decryptVault, encryptVault } from "../../src/vault/crypto";
if(!await Bun.file('/.dockerenv').exists())throw Error('Docker only');
const home=mkdtempSync('/tmp/kite-cli-');
const env={...process.env,HOSTNAME:"ignored-override",HOME:home,AGENTIO_HOME:home+'/config',AGENTIO_PASSPHRASE:'docker kite fixture passphrase'};
const doc={id:"art_a",type:"markdown",version:2,title:"Sample",url:"https://example.test",description:"A note",summary:"An\nexample",summaryVersion:1,updatedAt:"today",content:"hello",workspaceId:"ws"};
const accounts:Record<string,unknown>={absent:{},nullable:{email:null},empty:{email:""},typed:{email:["reader",42]},invalid:null,
 invalidEmail:{email:["reader",{toString:null}]},nestedAccount:{email:"demo@example.org",unused:JSON.parse("[".repeat(540)+"1"+"]".repeat(540))}};
let requests:string[]=[];
let polls=0,mode="normal",history=0;
const fixture=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const {origin,pathname,search}=new URL(req.url);
 requests.push(req.method+" "+pathname);
 if(pathname==="/api/auth/device") {
   if((await req.json()).label!=="agentio on "+hostname())return new Response(null,{status:400});
   if(mode==="truncated-device")return new Response(JSON.stringify({deviceCode:"code",userCode:"sign-in",
     verificationUrl:origin+"/verify",expiresInSeconds:15,intervalSeconds:1,unused:[1]}).slice(0,-2));
   if(mode==="extra-device")return Response.json({deviceCode:"code",userCode:"sign-in",unused:"\ud800",
     verificationUrl:origin+"/verify",expiresInSeconds:15,intervalSeconds:1});
   if(mode==="unusable-interval")return Response.json({deviceCode:"code",userCode:"sign-in",
     verificationUrl:origin+"/verify",expiresInSeconds:15,intervalSeconds:[{toString:null}]});
   if(mode==="invalid-interval")return Response.json({deviceCode:"code",userCode:"sign-in",
     verificationUrl:origin+"/verify",expiresInSeconds:0.75,intervalSeconds:"unknown"});
   return Response.json({deviceCode:"code",userCode:"sign-in",verificationUrl:mode==="bad"?"https://example.test/":(mode==="uppercase"?origin.replace("http:", "HTTP:"):origin)+"/verify",expiresInSeconds:mode==="short"?0.25:mode==="string-interval"?2.75:15,intervalSeconds:mode==="string-interval"?"3":1});
 }
 if(pathname==="/api/auth/device/token"){
   if((await req.json()).deviceCode!=="code")return new Response(null,{status:400});
   if(mode==="extra-token")return Response.json({state:"approved",token:"fixture-secret",unused:"\ud800"});
   if(mode==="unavailable")return Response.json({error:{message:"offline"}},{status:503});
   if(mode==="throttle"&&requests.length===2)return new Response(null,{status:429});
   if(mode==="consumed")return new Response(null,{status:401});
   if(mode==="denied")return Response.json({state:"denied"},{status:403});
   if(mode==="expired")return Response.json({state:"expired"},{status:410});
   if(mode==="missing")return Response.json({state:"approved"});
   if(++polls===1)return new Response(null,{status:503});
   if(polls===2)return Response.json({state:"pending"},{status:202});
   return Response.json({state:"approved",token:"fixture-secret",expiresAt:"2099-01-01T00:00:00Z"});
 }
 if(req.headers.get("authorization")!=="Bearer fixture-secret")return new Response(null,{status:401});
 const ok=Response.json.bind(Response);
 switch(pathname){
   case "/api/auth/me":return ok(Object.hasOwn(accounts,mode)?accounts[mode]:{email:"reader@example.test"});
   case "/api/workspaces":return ok({workspaces:[{id:"ws",name:"Team",description:"Notes",count:1}]});
   case "/api/artifacts":return ok({artifacts:[doc]});
   case "/api/artifacts/art_a":return ok(doc);
   case "/api/artifacts/art_a/sharing":return ok({artifactId:doc.id,isPublic:false,people:[{email:"a@example.test",pending:true}],domains:[]});
   case "/api/artifacts/art_a/comments":return ok({threads:[{id:"t",status:"open",anchor:null,comments:[{body:"hello",createdAt:"now",author:null}]}]});
   case "/api/artifacts/art_a/versions/1":
     if(search!=="?record=false")return new Response(null,{status:400});
     history++;return ok({...doc,version:1,isCurrent:false,currentVersion:2});
   case "/api/artifacts/art_missing":return ok({error:{code:"not_found",message:"Artifact fixture-secret disappeared"}},{status:404});
   case "/api/artifacts/art_a/canvas/ops":return ok({error:{code:"version_conflict",details:{currentVersion:4,baseVersion:2}}},{status:409});
   default:return new Response(null,{status:404});
 }
}});
async function run(args:string[],bun=false,input="") {
 const p=Bun.spawn([...(bun?["bun","../src/index.ts"]:["./target/release/agentio"]),...args],{env,timeout:14000,stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe"});
 const [status,out,err]=await Promise.all([p.exited,new Response(p.stdout).text(),new Response(p.stderr).text()]);
 return {status,out,err};
}
try{
 assert.equal((await run(["vault","init","--no-migrate"])).status,0);
 const add=["kite","profile","add","--url",fixture.url.origin,"--no-browser"];
 const vault=readFileSync(env.AGENTIO_HOME+"/vault.path","utf8").trim();
 const initial=readFileSync(vault);
 let differences=0,setupCount=0;
 async function checkSetup(args:string[],input=""){
   const before=readFileSync(vault);
   async function observe(bun:boolean){
     requests=[];
     writeFileSync(vault,before);
     const started=performance.now();
     const result=await run(args,bun,input);
     if(mode==="short"||mode==="string-interval"){
       assert(performance.now()-started>=(mode==="short"?1000:3000));
       assert.deepEqual(requests,["POST /api/auth/device"]);
     }
     if(mode==="invalid-interval"){
       assert.equal(result.status,0,result.err);
       assert.deepEqual(requests,["POST /api/auth/device","POST /api/auth/device/token","GET /api/auth/me"]);
       // The runtime reports its own process ID and stack tracing option.
       // Keep every line emitted by the application itself.
       if(bun)result.err=result.err.replace(/^\(node:\d+\) TimeoutNaNWarning: NaN is not a number\.\nTimeout duration was set to 1\.\n\(Use .*--trace-warnings .*\)\n/m,"");
     }
     if(mode==="truncated-device"||mode==="unusable-interval"){
       assert.notEqual(result.status,0);
       assert.deepEqual(requests,["POST /api/auth/device"]);
     }
     if(mode==="invalidEmail"){
       assert.notEqual(result.status,0,"unusable account label accepted");
       assert.match(result.err+result.out,/No default value/);
     }
     const after=readFileSync(vault);
     if(result.status!==0)assert(after.equals(before),"failed sign-in changed the vault");
     const data=JSON.parse(await decryptVault(after.toString(),env.AGENTIO_PASSPHRASE));
     return {...result,requests,profiles:data.config.profiles?.kite,grants:data.credentials?.kite};
   }
   const expected=await observe(true),actual=await observe(false);
   assert(![expected,actual].some(r=>r.err.includes("fixture-secret")||r.out.includes("fixture-secret")));
   try {assert.deepEqual(actual,expected)}catch(e){differences++;console.error(mode,args.slice(-2),e.message.replaceAll("fixture-secret","[token]").replaceAll("previous-token","[token]").slice(0,640))}
   setupCount++;
 }
 const login=await run([...add,"--profile","demo"]);
 assert.equal(login.status,0,login.err);
 assert.equal(polls,3);
 const failures=["get art_missing","canvas delete art_a n --base-version 2","share expiry art_a 4000d","share expiry art_a 0h","share show invalid","comments list art_a --status strange","comments list art_a --since rubbish","versions get art_a zero","get wrong/link"];
 const comparisons=["list","list --json","get art_a","get art_a --json","workspaces list","organize","organize --json","share show art_a","share show art_a --json","comments list art_a","comments list art_a --json","versions get art_a 1","versions get art_a 1 --json",...failures];
 for(const cmd of comparisons){
   const args=["kite",...cmd.split(" ")];
   const rust=await run(args),bun=await run(args,true);
   assert.equal(bun.status===0,!failures.includes(cmd),JSON.stringify({cmd,bun}));
   assert(!rust.err.includes("fixture-secret"));
   assert.deepEqual(rust,bun,JSON.stringify({cmd,rust,bun}));
 }
 assert.equal(history,4);
 for(const [state,error] of [["consumed","no longer knows"],["bad","another site"],["expired","expired before"],["denied","refused in the browser"],["missing","sent no token"]]){
   mode=state;
   await checkSetup([...add,"--profile",state,"--json"]);
   const bad=await run([...add,"--profile",state]);
   assert.notEqual(bad.status,0);
   assert(bad.err.includes(error),bad.err);
 }
 for(const value of ["","   ","ftp://invalid.test","https://name@invalid.test","bad url","http://[bad"]){
   await checkSetup(["kite","profile","add","--url",value,"--no-browser"]);
   await checkSetup(["profile","add","kite","--no-browser"],value+"\n");
 }
 for(const state of ["uppercase","short","string-interval","invalid-interval","unavailable","throttle","truncated-device","unusable-interval","extra-device","extra-token"]){
   mode=state;
   await checkSetup([...add,"--profile",state,"--json","--read-only"]);
 }
 mode="normal";
 await checkSetup(["kite","profile","add","--no-browser","--profile","piped"],"  "+fixture.url.origin+"///?ignored#anchor  \n");
 await checkSetup([...add,"--profile","events","--json","--url",fixture.url.origin+"//?discard#ignored"]);
 await checkSetup(["profile","reauth","kite","demo"]);
 const stored=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),env.AGENTIO_PASSPHRASE));
 stored.credentials.kite.demo.baseUrl=fixture.url.origin+"///";
 stored.credentials.kite.demo.token="previous-token";
 stored.credentials.kite.demo.email="previous@example.test";
 stored.config.profiles.kite.find(p=>p.name==="demo").description="preserved";
 const existing=await encryptVault(JSON.stringify(stored),env.AGENTIO_PASSPHRASE);
 writeFileSync(vault,existing);
 await checkSetup(["profile","reauth","kite","demo","--no-browser"]);
 for(mode of Object.keys(accounts)){
   writeFileSync(vault,initial);
   await checkSetup(add);
   writeFileSync(vault,initial);
   await checkSetup([...add,"--profile","explicit","--read-only","--json"]);
   writeFileSync(vault,existing);
   await checkSetup(["profile","reauth","kite","demo","--no-browser"]);
 }
 assert.equal(differences,0);
 console.log("Matched "+setupCount+" Kite setup, URL validation, JSON events and renewal comparisons");
 console.log("Kite device approval, retries, rejection, redaction, history and "+comparisons.length+" Bun CLI comparisons passed");
}finally{fixture.stop(true);rmSync(home,{recursive:true,force:true})}
