import {refusedOrigin as refused} from "./interrupted-provider";
import {metadataResponse} from "./nested-json";
import {falcoProvider} from "./falco-network";
import {strict as assert} from "node:assert";
import {https,providerCli} from "./provider-https";
import {mkdtempSync,rmSync} from "node:fs";
const home=mkdtempSync("/tmp/falco-"),token="xoxp-synthetic-falco";
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PASSPHRASE:"synthetic falco fixture password",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
const init=Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:{...process.env}});
assert.equal(init.exitCode,0,init.stderr.toString());
const {updateVault,clearVaultCache,loadVault}=await import("../../src/vault/vault");
let mode="",calls:any[]=[],count=0,failures=0;
const original={userEmail:"user@example.test",userId:"u1",organizationId:"org",organizationName:"Old name",accessToken:"old-access",refreshToken:"old-refresh",expiryDate:1,refreshExpiryDate:4102444800000};
// The default is the first row unless a choice has an absent ID.
// Selecting malformed provider data must leave the vault untouched.
const pick=new Map<string,[unknown,string,string]>([
  ["choose-branch",["org","\x1b[B","org"]],
  ["choose-default-number",[42,"","other"]],
  ["choose-default-null",[null,"","other"]],
  ["choose-default-missing",[undefined,"",""]],
  ["choose-number",[42,"2",""]],
  ["choose-null",[null,"2",""]],
  ["choose-object",[{},"2",""]],
  ["choose-vat",["org","2","org"]],
]);
const tokens={access_token:"new-access",refresh_token:"new-refresh",expires_in:3600,refresh_token_expires_in:7200};
const lifetimes:Record<string,[string|number,string|number]>={
  strings:["3800","7000"],fractional:[30.125,120.0625],zero:[0,100],negative:[-60,120]
};
const metadata=JSON.parse("[".repeat(200)+"0"+"]".repeat(200));
let foreignCalls=0;
const foreign=Bun.serve({hostname:"127.0.0.1",port:0,fetch(){foreignCalls++;return Response.json(tokens)}});
const server=await falcoProvider(()=>mode,async req=>{
 const route=new URL(req.url).pathname;
 const path=route.replace(/^\/moved\//,"/");
 const body=req.method==="GET"?null:path==="/oauth2/token"?Object.fromEntries(await req.formData()):await req.json();
 calls.push([route,req.method,body,req.headers.get("authorization")]);
 if(["/login","/oauth2/token","/revoke-refresh-token"].includes(path)&&route===path){
   if(mode.startsWith("redirect-"))return new Response(null,{status:Number(mode.slice(9)),headers:{location:"/moved"+path}});
   if(mode.startsWith("foreign-"))return new Response(null,{status:Number(mode.slice(8)),headers:{location:foreign.url.origin+path}});
 }
 const json=Response.json,fail=(error:string)=>json({error},{status:401});
 if(path==="/login"||path==="/oauth2/token"){
   if(mode==="wide-grant"||mode==="wide-two"||mode==="wide-invalid"){
     const extra="x".repeat(4*1024*1024);
     if(mode==="wide-two"&&!body.twoFaCode)return json({extra,error:"two_factor_required"},{status:401});
     if(mode==="wide-invalid")return new Response(JSON.stringify({...tokens,extra}).slice(0,-1));
     return json({extra,...tokens});
   }
   if(mode==="extra-token-data")return metadataResponse({...tokens,metadata:"@extra@"});
   if(mode==="deep-two"&&!body.twoFaCode)return json({metadata,error:"two_factor_required"},{status:401});
   if(mode==="deep-two"||mode==="deep-grant")return json({metadata,...tokens});
   if(mode==="deep-failure")return json({metadata,error:"invalid_credentials"},{status:401});
   if(mode==="null-error")return json(null,{status:401});
   if(mode==="issued-error")return json({error:"failed",...tokens},{status:401});
   if(mode==="truncated-grant")return new Response(JSON.stringify(tokens).slice(0,-1),{status:401});
   if(mode==="response-bom")return new Response("\ufeff"+JSON.stringify(tokens));
   if(mode==="error-bom")return new Response("\ufeff"+JSON.stringify({error:"invalid_credentials"}),{status:401});
   if(mode==="echo")return new Response("Rejected "+(body.password??body.refresh_token),{status:401});
   if(mode==="bad-echo")return new Response(body.refresh_token);
   if(mode==="invalid-json")return new Response("not JSON");
   if(mode==="null")return json(null);
   if(mode==="no-body")return new Response(null,{status:204});
   if(lifetimes[mode]){
     const [expires_in,refresh_token_expires_in]=lifetimes[mode];
     return json({...tokens,expires_in,refresh_token_expires_in});
   }
   if(mode==="fail")return fail("invalid_credentials");
   if(mode==="repeat"||(["two","badcode"].includes(mode)&&!body.twoFaCode))return fail("two_factor_required");
   if(mode==="badcode")return fail("invalid_two_factor_code");
   if(mode==="unexpected")return new Response("denied",{status:400});
   if(mode==="malformed")return new Response("malformed "+tokens.access_token);
   if(mode==="missing")return json({access_token:tokens.access_token});
   return json(tokens);
 }
 if(path==="/user/me"){
   if(mode.startsWith("invalid-")||mode==="unused-vat"){
     const bad=["invalid",{toString:null}];
     const org={id:"org",name:"Branch",vatNumber:"BE123"};
     const account={email:original.userEmail,firstName:"Demo",lastName:"User",organizations:[org]};
     if(mode==="invalid-label"||mode==="invalid-vat")
       return json({...account,organizations:[org,{id:"other",name:mode==="invalid-label"?bad:"Other",vatNumber:mode==="invalid-vat"?bad:"BE222"}]});
     if(mode==="invalid-org")return json({...account,organizations:[{...org,name:bad}]});
     if(mode==="unused-vat")return json({...account,organizations:[{...org,vatNumber:bad}]});
     return json({...account,[mode.slice(8)]:bad});
   }
   if(pick.has(mode)){
     const branch={name:"Branch",vatNumber:mode==="choose-vat"?123456:"BE123",extra:"@extra@"};
     return metadataResponse({email:original.userEmail,firstName:"Demo",lastName:"User",id:"u1",
       organizations:[{...branch,id:"other"},{...branch,id:pick.get(mode)![0]}]});
   }
   if(mode.startsWith("account-")){
     const extra=mode==="account-wide"?"x".repeat(32*1024*1024):
       mode==="account-split"?"\ud800":mode==="account-deep"?JSON.parse("[".repeat(620)+"0"+"]".repeat(620)):"@extra@";
     const organization={id:"org",extra,name:"Bruxelles",vatNumber:"BE123"};
     const profile={id:"u1",email:original.userEmail,firstName:"Demo",lastName:"User",
       organizations:mode==="account-revoked"?[{...organization,id:"other"}]:[organization]};
     if(mode.startsWith("account-truncated")&&calls.filter(c=>c[0]===path).length===(mode==="account-truncated-renew"?2:1))
       return new Response(JSON.stringify(profile).slice(0,-1));
     return metadataResponse(profile);
   }
   if(mode==="null-choice")return json({organizations:[{id:"org",name:"Branch"},null]});
   if(mode==="deep-user")return json({metadata,email:original.userEmail,organizations:[{id:"org",name:"Branch"}]});
   if(mode==="missing-account")return json(null);
   if(mode==="missing-user")return json({organizations:[{id:"org",name:"Branch"}]});
   if(mode==="numeric-name")return json({organizations:[{id:"org",name:42}]});
   if(mode==="null-name")return json({organizations:[{id:"org",name:null}]});
   if(mode==="missing-name")return json({organizations:[{id:"org"}]});
   if(mode==="no-orgs")return json({email:"user@example.test"});
   if(mode==="nameless")return json({email:"user@example.test",organizations:[{id:"org"},null]});
   if(mode==="null-org"||(mode==="broken-update"&&calls.filter(c=>c[0]==="/user/me").length===2))return json({organizations:[null]});
   if(mode==="forbidden")return new Response("lost access",{status:403});
   const organizations=mode==="none"?[]:[{name:"Été & Co",id:"org",vatNumber:"BE123"}];
   if(mode==="choice")organizations.push({name:"Other",id:"org2",vatNumber:"BE777"});
   return json({email:"user@example.test",firstName:"Demo",lastName:"User",id:"u1",organizations});
 }
 if(path==="/revoke-refresh-token")return new Response(null,{status:mode==="revoke-error"?500:204});
 if(path==="/peppol/documents/org")return json([]);
 return new Response("unexpected",{status:404});
});
const setup=["falco","profile","add"],renew=["profile","reauth","falco","demo"],refresh=["falco","peppol","list","--profile","demo"];
async function run(args:string[],rust:boolean){
 calls=[];
 clearVaultCache();
 await updateVault(v=>{
   v.config.profiles.falco=[{name:"demo"}];
   const overrides={
     "broken-email":{userEmail:{toString:null}},
     "absent-email":{userEmail:undefined},"null-email":{userEmail:null},"typed-email":{userEmail:123},
     "array-expiry":{expiryDate:["0"]},"empty-array":{expiryDate:[]},
     "expired-array":{refreshExpiryDate:[["0"]]},
     expired:{refreshExpiryDate:2},fresh:{expiryDate:4102444800000},
     "expired-string":{refreshExpiryDate:"2"},"expired-null":{refreshExpiryDate:null},
     "fresh-string":{expiryDate:"4102444800000"},"malformed-date":{expiryDate:"invalid"}
   };
   v.credentials.falco={demo:{...original,...overrides[mode]}};
 });
 const answers=new Map([
   ["? Email: ",mode==="invalid"?"bad":mode==="bom"?"user@exa\ufeffmple.test":"user@example.test"],
   ["? Password","fixture-secret"],["? Two-factor code: ","478291"],
 ]);
 const tty=pick.has(mode);
 if(tty){
   answers.delete("? Two-factor code: ");
   answers.set(mode==="choose-vat"?"123456":"BE123",pick.get(mode)![1]);
 }
 const cmd=providerCli(rust,args,"falco::comparison::fixture","falco");
 const start=Date.now();
 const child=Bun.spawn(tty?["script","-qec",cmd.join(" "),"/dev/null"]:cmd,{env:{...process.env,FALCO_FIXTURE:mode==="offline"?refused:server.origin,FALCO_CASE:JSON.stringify(args)},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:10000});
 // The line reader and masked editor own stdin in turn. Answer each only
 // once it has actually displayed the prompt, just as a user would.
 async function capture(stream:ReadableStream<Uint8Array>){
   let transcript="";
   for await(const part of stream){
     transcript+=Buffer.from(part).toString();
     for(const [prompt,answer] of answers){
       if(!transcript.includes(prompt))continue;
       answers.delete(prompt);
       child.stdin.write(answer+(tty?"\r":"\n"));
       await child.stdin.flush();
     }
   }
   return transcript;
 }
 const [status,text,stderr]=await Promise.all([child.exited,capture(child.stdout),capture(child.stderr)]);
 const stdout=tty?text:rust&&!https?text.split("BEGIN OUTPUT\n")[1]:text;
 assert(stdout!==undefined&&![tokens.access_token,tokens.refresh_token,original.accessToken,original.refreshToken,"fixture-secret","478291"].some(s=>stdout.includes(s)||stderr.includes(s)));
 clearVaultCache();
 const v=await loadVault(),credentials=v.credentials.falco;
 for(const c of Object.values(credentials) as any[]){
   if(c.accessToken===tokens.access_token){
     const [access,refresh]=(lifetimes[mode]??[3600,7200]).map(Number);
     const issued=c.expiryDate-access*1000;
     assert(issued>=start&&issued<=Date.now());
     assert.equal(c.refreshExpiryDate,issued+refresh*1000);
     c.expiryDate=access;
     c.refreshExpiryDate=refresh;
   }
 }
 if(tty){
   const expected=pick.get(mode)![2];
   assert.equal(answers.size,0);
   assert.equal(status,expected?0:1,mode);
   if(expected){
     assert(stdout.includes("Organization: Branch ("+expected+")"));
     assert.equal(credentials.branch.organizationId,expected);
   }else{
     assert.deepEqual(credentials,{demo:original});
     assert.deepEqual(v.config.profiles.falco,[{name:"demo"}]);
     const failure=stdout.match(/Error: [^\r\n]+/)?.[0];
     assert(failure?.includes("answer.trim"),mode);
     return {status,stdout:failure,err:stderr,calls,credentials,profiles:v.config.profiles.falco};
   }
   // Cursor controls differ between the two terminal renderers.
   return {status,stdout:"",err:stderr,calls,credentials,profiles:v.config.profiles.falco};
 }
 return {status,stdout,err:stderr,calls,credentials,profiles:v.config.profiles.falco};
}
async function check(args:string[],scenario:string,ok:boolean){
 mode=scenario;
 const expected=await run(args,false),actual=await run(args,true);
 try{
  assert.deepEqual(actual,expected);
  assert.equal(expected.status===0,ok,expected.err);
  if(!ok)assert(!actual.calls.some(c=>c[0]==="/revoke-refresh-token"));
  if(!ok&&args===renew)assert.deepEqual(actual.credentials.demo,original);
  if(ok&&args===renew)assert(actual.calls.at(-1)[0].endsWith("/revoke-refresh-token"));
 }catch(e){failures++;console.error(args.join(" "),mode,(e as Error).message.slice(0,950))}
 count++;
}
for(const s of ["firstName","lastName","email","label","vat"])await check(setup,"invalid-"+s,false);
for(const s of ["email","org"])await check(renew,"invalid-"+s,false);
await check(setup,"unused-vat",true);
mode="broken-email";
for(const rust of [false,true]){
 const rejected=await run(renew,rust);
 assert.equal(rejected.status,1);
 assert.match(rejected.err,/No default value/);
 assert.deepEqual(rejected.calls,[]);
 assert.deepEqual(rejected.credentials.demo,{...original,userEmail:{toString:null}});
}
for(const args of [setup,renew]){
  for(const s of ["account-overflow","account-deep","account-split","account-wide","wide-grant","wide-two"])
    await check(args,s,true);
}
for(const [scenario,[,,id]] of pick)await check(setup,scenario,!!id);
await check(renew,"account-revoked",false);
await check(refresh,"wide-grant",true);
for(const args of [setup,renew,refresh]){
  for(mode of args===refresh?["wide-invalid"]:["wide-invalid",args===renew?"account-truncated-renew":"account-truncated"]){
    const rejected=await run(args,true);
    assert.notEqual(rejected.status,0);
    assert.deepEqual(rejected.credentials,{demo:original});
    assert.deepEqual(rejected.profiles,[{name:"demo"}]);
    assert.deepEqual(rejected.calls.map(c=>c[0]),mode==="wide-invalid"
      ?[args===refresh?"/oauth2/token":"/login"]
      :args===renew?["/login","/user/me","/user/me"]:["/login","/user/me"]);
  }
}
for(const args of [setup,renew]){
  for(const s of ["extra-token-data","deep-two","deep-grant","deep-user","deep-failure","null-error"])
    await check(args,s,!["deep-failure","null-error"].includes(s));
}
for(const s of ["absent-email","null-email","typed-email"])await check(renew,s,true);
await check(setup,"null-choice",false);
await check(refresh,"deep-grant",true);
await check(refresh,"extra-token-data",true);
if(!https){
for(const code of [200,401]){
  for(const args of [setup,renew]){
    for(const path of ["/login","/user/me"])await check(args,"cut:"+code+":"+path,false);
  }
  await check(refresh,"cut:"+code+":/oauth2/token",false);
}
await check(refresh,"cut:200:/oauth2/token:chunked",false);
}
for(const s of ["missing-account","numeric-name","null-name","missing-name","no-orgs","null-org","missing-user"])await check(setup,s,s==="missing-user");
for(const s of ["","two","badcode","repeat","invalid","bom","fail","unexpected","malformed","missing","none","choice","forbidden"])await check(setup,s,["","two"].includes(s));
await check([...setup,"--profile","reader","--read-only"],"",true);
for(const s of ["no-orgs","null-org","broken-update","nameless"])await check(renew,s,s==="nameless");
for(const s of ["","two","none","forbidden","revoke-error","fail","missing"])await check(renew,s,["","two","revoke-error"].includes(s));
for(const s of ["","fresh","fail","missing","expired"])await check(refresh,s,["","fresh"].includes(s));
for(const s of ["expired-string","expired-null","fresh-string","malformed-date"])await check(refresh,s,["fresh-string","malformed-date"].includes(s));
for(const s of ["array-expiry","empty-array","expired-array"])await check(refresh,s,s!=="expired-array");
for(const args of [setup,refresh]){
  for(const s of [...Object.keys(lifetimes),"response-bom"])await check(args,s,true);
  for(const s of ["error-bom","invalid-json","null","no-body",...(https?[]:["offline"])])await check(args,s,false);
}
for(const status of [301,302,303,307,308]){
  for(const args of [renew,refresh]){
    await check(args,"redirect-"+status,true);
    mode="foreign-"+status;
    const rejected=await run(args,true);
    assert.notEqual(rejected.status,0);
    assert.equal(rejected.calls.length,1);
    assert.deepEqual(rejected.credentials.demo,original);
  }
}
mode="echo";
for(const args of [setup,refresh]){
  const rejected=await run(args,true);
  assert.notEqual(rejected.status,0);
  assert.match(rejected.err,/Rejected \[redacted\]/);
  assert.deepEqual(rejected.credentials.demo,original);
}
for(mode of ["issued-error","truncated-grant"]){
  for(const args of [setup,renew,refresh]){
    const rejected=await run(args,true);
    assert.notEqual(rejected.status,0);
    assert.match(rejected.err,/\[redacted\]/);
    assert.deepEqual(rejected.credentials.demo,original);
    assert.equal(rejected.calls.length,1);
  }
}
mode="bad-echo";
assert.match((await run(refresh,true)).err,/Unexpected Falco response/);
assert.equal(foreignCalls,0);
foreign.stop(true);
server.stop();rmSync(home,{recursive:true,force:true});
assert.equal(failures,0);
console.log("Matched "+count+" Falco setup, sign-in and token rotation cases");
