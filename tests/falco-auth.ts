import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
const home=mkdtempSync("/tmp/falco-"),token="xoxp-synthetic-falco";
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PASSPHRASE:"synthetic falco fixture password",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
const init=Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:{...process.env}});
assert.equal(init.exitCode,0,init.stderr.toString());
const {updateVault,clearVaultCache,loadVault}=await import("../../src/vault/vault");
let mode="",calls:any[]=[],count=0,failures=0;
const original={userEmail:"user@example.test",userId:"u1",organizationId:"org",organizationName:"Old name",accessToken:"old-access",refreshToken:"old-refresh",expiryDate:1,refreshExpiryDate:4102444800000};
const tokens={access_token:"new-access",refresh_token:"new-refresh",expires_in:3600,refresh_token_expires_in:7200};
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const path=new URL(req.url).pathname;
 const body=req.method==="GET"?null:path==="/oauth2/token"?Object.fromEntries(await req.formData()):await req.json();
 calls.push([path,req.method,body,req.headers.get("authorization")]);
 const json=Response.json,fail=(error:string)=>json({error},{status:401});
 if(path==="/login"||path==="/oauth2/token"){
   if(mode==="fail")return fail("invalid_credentials");
   if(mode==="repeat"||(["two","badcode"].includes(mode)&&!body.twoFaCode))return fail("two_factor_required");
   if(mode==="badcode")return fail("invalid_two_factor_code");
   if(mode==="unexpected")return new Response("denied",{status:400});
   if(mode==="malformed")return new Response("malformed "+tokens.access_token);
   if(mode==="missing")return json({access_token:tokens.access_token});
   return json(tokens);
 }
 if(path==="/user/me"){
   if(mode==="forbidden")return new Response("lost access",{status:403});
   const organizations=mode==="none"?[]:[{name:"Été & Co",id:"org",vatNumber:"BE123"}];
   if(mode==="choice")organizations.push({name:"Other",id:"org2",vatNumber:"BE777"});
   return json({email:"user@example.test",firstName:"Demo",lastName:"User",id:"u1",organizations});
 }
 if(path==="/revoke-refresh-token")return new Response(null,{status:mode==="revoke-error"?500:204});
 if(path==="/peppol/documents/org")return json([]);
 return new Response("unexpected",{status:404});
}});
process.env.FALCO_FIXTURE=server.url.origin;
const setup=["falco","profile","add"],renew=["profile","reauth","falco","demo"],refresh=["falco","peppol","list","--profile","demo"];
async function run(args:string[],rust:boolean){
 calls=[];
 clearVaultCache();
 await updateVault(v=>{
   v.config.profiles.falco=[{name:"demo"}];
   const overrides={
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
 const cmd=rust?[process.env.RUST_TEST_BIN!,"--exact","falco::comparison::fixture","--ignored","--nocapture"]:
 ["bun","--preload","./tests/falco-preload.ts","../src/index.ts",...args];
 const child=Bun.spawn(cmd,{env:{...process.env,FALCO_CASE:JSON.stringify(args)},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:10000});
 // The line reader and masked editor own stdin in turn. Answer each only
 // once it has actually displayed the prompt, just as a user would.
 async function capture(stream:ReadableStream<Uint8Array>){
   let transcript="";
   for await(const part of stream){
     transcript+=Buffer.from(part).toString();
     for(const [prompt,answer] of answers){
       if(!transcript.includes(prompt))continue;
       answers.delete(prompt);
       child.stdin.write(answer+"\n");
       await child.stdin.flush();
     }
   }
   return transcript;
 }
 const [status,text,stderr]=await Promise.all([child.exited,capture(child.stdout),capture(child.stderr)]);
 const stdout=rust?text.split("BEGIN OUTPUT\n")[1]:text;
 assert(stdout!==undefined&&![tokens.access_token,tokens.refresh_token,"fixture-secret","478291"].some(s=>stdout.includes(s)||stderr.includes(s)));
 clearVaultCache();
 const v=await loadVault(),credentials=v.credentials.falco;
 for(const c of Object.values(credentials) as any[]){
   if(c.accessToken===tokens.access_token){
     for(const [k,seconds] of [["expiryDate",3600],["refreshExpiryDate",7200]] as const){
       assert(Math.abs(Date.now()+seconds*1000-c[k])<10000);
       c[k]=seconds;
     }
   }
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
  if(ok&&args===renew)assert.equal(actual.calls.at(-1)[0],"/revoke-refresh-token");
 }catch(e){failures++;console.error(args.join(" "),mode,(e as Error).message.slice(0,950))}
 count++;
}
for(const s of ["","two","badcode","repeat","invalid","bom","fail","unexpected","malformed","missing","none","choice","forbidden"])await check(setup,s,["","two"].includes(s));
await check([...setup,"--profile","reader","--read-only"],"",true);
for(const s of ["","two","none","forbidden","revoke-error","fail","missing"])await check(renew,s,["","two","revoke-error"].includes(s));
for(const s of ["","fresh","fail","missing","expired"])await check(refresh,s,["","fresh"].includes(s));
for(const s of ["expired-string","expired-null","fresh-string","malformed-date"])await check(refresh,s,["fresh-string","malformed-date"].includes(s));
server.stop(true);rmSync(home,{recursive:true,force:true});
assert.equal(failures,0);
console.log("Matched "+count+" Falco setup, sign-in and token rotation cases");
