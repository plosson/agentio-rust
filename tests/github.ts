import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {existsSync} from "node:fs";
import {Command} from "commander";
import sodium from "libsodium-wrappers";
import {decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
await sodium.ready;

const credentials={accessToken:"fixture-bearer",username:"demo",email:null};
const vault={version:1,config:{profiles:{github:[{name:"demo"}],secrets:["tools"]}},
  credentials:{github:{demo:credentials},secrets:{tools:{value:"été 🌻"}}}};
let readOnly=false,remote=false;
mock.module("../../src/config/credentials",()=>({GITHUB_OAUTH_CONFIG:{clientId:"demo-id",clientSecret:"demo-secret"}}));
mock.module("../../src/utils/client-factory",()=>({createClientGetter:({createClient})=>async()=>({client:createClient(credentials),profile:"demo"})}));
mock.module("../../src/utils/profile-commands",()=>({createProfileCommands:cmd=>cmd.command("profile")}));
mock.module("../../src/plugins/profile-host",()=>({addProfileWithSetup:()=>{throw Error("unexpected setup")}}));
mock.module("../../src/config/config-manager",()=>({loadConfig:async()=>vault.config,isProfileReadOnly:async()=>readOnly}));
mock.module("../../src/auth/token-store",()=>({getAllCredentials:async()=>vault.credentials}));
mock.module("../../src/auth/remote",()=>({isRemoteMode:()=>remote}));
mock.module("../../src/utils/command-tree",()=>({addExamples:cmd=>cmd,getExamples:()=>undefined}));
mock.module("../../src/commands/vault-init",()=>({bootstrapVault:()=>{throw Error("unexpected vault init")}}));
const errors=await import("../../src/utils/errors");
mock.module("../../src/utils/errors",()=>({...errors,handleError:e=>{throw e}}));
const {registerGitHubCommands,signInToGitHub}=await import("../../src/plugins/github/commands");
const {registerGitHubVaultSecretCommands}=await import("../../src/commands/github-vault-secrets");

// Only the surrounding result fields matter to these commands. Exercise
// independent decoder depth, number range and transport size limits.
const extras:Record<string,string>={
  deep:"[".repeat(620)+"1"+"]".repeat(620),
  range:"1e400",
  large:JSON.stringify("z".repeat(4*1024*1024+64)),
};
const calls:any[]=[];
let scenario="",failAt=0,status=0;
const keys=sodium.crypto_box_keypair();
const format=sodium.base64_variants.ORIGINAL;
let key="";
let foreignRequests=0;
const foreign=Bun.serve({hostname:"127.0.0.1",port:0,fetch(){
  foreignRequests++;
  return new Response(null,{status:403});
}});
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const route=new URL(req.url).pathname;
  const path=route.replace(/^\/moved\//,"/");
  const headers=["accept","authorization","x-github-api-version","content-type"].map(k=>req.headers.get(k));
  let data;
  if(req.method==="POST")data=await req.json();
  if(req.method==="PUT"){
    const value=await req.json();
    assert.equal(value.key_id,"fixture");
    const plain=sodium.to_string(sodium.crypto_box_seal_open(
      sodium.from_base64(value.encrypted_value,format),keys.publicKey,keys.privateKey));
    if(path.endsWith("AGENTIO_KEY")){
      assert.match(plain,/^[a-f0-9]{64}$/);
      key=plain;
      data="valid export key";
    }else{
      data=JSON.parse(await decryptVault(plain,key));
      assert.deepEqual(data,vault);
    }
  }
  calls.push([route,req.method,headers,data]);
  const [kind,size]=scenario.split(":");
  if(kind==="broken"&&calls.length===failAt){
    const value={access_token:credentials.accessToken,login:"demo",key_id:"fixture",key:sodium.to_base64(keys.publicKey,format)};
    const prefix=JSON.stringify(value).slice(0,-1)+',"metadata":'+extras[size];
    return new Response(prefix+(size==="large"?"} trailing":""),{status:200});
  }
  if(size&&extras[size]){
    const reply=(fields:object,code=200)=>new Response("\ufeff "+JSON.stringify(fields).slice(0,-1)+',"metadata":'+extras[size]+'}',{status:code});
    if(kind==="grant"&&req.method==="POST")return reply({access_token:credentials.accessToken});
    if(kind==="user"&&path==="/user")return reply({login:"demo",email:null});
    if(kind==="lookup"&&path.endsWith("/public-key"))return reply({key_id:"fixture",key:sodium.to_base64(keys.publicKey,format)});
    if(kind==="write"&&["PUT","DELETE"].includes(req.method))return reply({ok:true},req.method==="PUT"?201:200);
    if(kind==="error"&&calls.length===failAt)return reply({message:"Fixture denied"},status);
  }
  if(calls.length===failAt && scenario==="bom-only")return new Response("\ufeff");
  if(calls.length===failAt && scenario==="reset-content")return new Response(null,{status:205});
  if(scenario==="loop")return new Response(null,{status:307,headers:{location:"/again"}});
  if(scenario==="foreign" && calls.length===failAt){
    return new Response(null,{status,headers:{location:foreign.url.origin+"/untrusted"}});
  }
  if(scenario.startsWith("redirect-")&&route===path){
    return new Response(null,{status:Number(scenario.slice(9)),headers:{location:"/moved"+path}});
  }
  if(scenario==="late-denial"&&calls.length===2)return new Response(null,{status:307,headers:{location:"/moved"+path}});
  if(scenario==="bom-error")return new Response('\ufeff{"message":"Fixture denied"}',{status:403});
  if(scenario==="typed-error")return Response.json({message:["denied","fixture"]},{status:403});
  if(scenario==="bad-json")return new Response("<html>",{status:500});
  if(calls.length===failAt)return Response.json(scenario==="empty"?{}:{message:"Fixture denied"},{status});
  if(path==="/login/oauth/access_token"){
    if(scenario==="description")return Response.json({error:"expired",error_description:"Expired code"},{status:400});
    if(scenario==="error")return Response.json({error:"access_denied"});
    if(scenario==="missing")return Response.json({});
    if(scenario==="bom")return new Response("\ufeff"+JSON.stringify({access_token:credentials.accessToken}));
    return Response.json({access_token:credentials.accessToken});
  }
  if(path==="/user"&&scenario==="user-bom")return new Response('\ufeff{"login":"demo","email":null}');
  if(path==="/user")return Response.json({login:"demo",email:scenario==="email"?"user@example.org":null});
  if(path.endsWith("/public-key"))return Response.json({key_id:"fixture",key:sodium.to_base64(keys.publicKey,format)});
  if(req.method==="PUT"&&scenario==="created-empty")return new Response("",{status:201});
  if(req.method==="PUT"&&scenario==="created")return Response.json({},{status:201});
  return new Response(null,{status:204});
}});
const originalFetch=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  const u=new URL(String(input));
  assert.equal(u.origin,u.pathname==="/login/oauth/access_token"?"https://github.com":"https://api.github.com");
  return originalFetch(server.url.origin+u.pathname,init);
}) as typeof fetch;
let count=0;
async function rust(op:string,repo:string){
  const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","github::comparison::fixture","--ignored","--nocapture"],{
    env:{...process.env,GH_OPERATION:op,GH_FIXTURE:server.url.origin,GH_REPO:repo,GH_DATA:JSON.stringify(vault),
      ...(readOnly?{GH_READ_ONLY:"1"}:{}),...(remote?{GH_REMOTE:"1"}:{})},stdout:"pipe",stderr:"pipe",stdin:"ignore"
  });
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  const actual=out.split("BEGIN OUTPUT\n")[1]?.split("END OUTPUT")[0];
  assert.equal(code,0,err);
  const actualTrace=calls.splice(0);
  return {actualTrace,err,actual};
}
async function check(op:string,mode="",at=0,http=0,repo="owner/repo"){
  scenario=mode; failAt=at; status=http; readOnly=mode==="reader"||mode==="hub"; remote=mode==="hub";
  key="";
  const program=new Command();
  registerGitHubCommands(program);
  registerGitHubVaultSecretCommands(program);
  const log=console.log,error=console.error;
  let expected="",diagnostics="";
  console.log=(s="")=>{expected+=s+"\n"};
  console.error=(s="")=>{diagnostics+=s+"\n"};
  try{
    if(op==="signin"){
      const result=await signInToGitHub({oauth:async()=>({code:"fixture-code",redirectUri:"http://localhost:3000/callback"}),fetch:globalThis.fetch} as any);
      expected=JSON.stringify(result.credentials);
    }else await program.parseAsync(["github",op,repo],{from:"user"});
  }catch(e){
    const oauthLoop=op==="signin"&&scenario==="loop";
    const oauthParse=op==="signin"&&at===1&&e instanceof SyntaxError;
    if(!e.code&&!oauthLoop&&!oauthParse)throw e;
    diagnostics+=(oauthLoop||oauthParse?"UNKNOWN_ERROR":e.code)+": "+e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")+"\n";
  }
  finally{console.log=log;console.error=error}
  const reference=calls.splice(0);
  key="";
  const {actualTrace,err,actual}=await rust(op,repo);
  assert.deepEqual(actualTrace,reference);
  if(mode.startsWith("redirect-"))assert.equal(actualTrace.length,op==="install"?8:4);
  if(mode==="loop")assert.equal(actualTrace.length,127);
  assert.equal(err,diagnostics);
  if(op==="signin"&&expected)assert.deepEqual(JSON.parse(actual!),JSON.parse(expected));
  else assert.equal(actual,expected);
  if(at)assert.equal(reference.length,at);
  if((!mode||mode.includes(":"))&&!at&&repo==="owner/repo")assert.equal(reference.length,op==="install"?4:2);
  count++;
}
for(const size of Object.keys(extras)){
  for(const kind of ["grant","user"])await check("signin",kind+":"+size);
  for(const kind of ["write","lookup"])await check("install",kind+":"+size);
  await check("uninstall","write:"+size);
  await check("install","error:"+size,2,403);
}
// Even after all requested fields, an unfinished object or trailing data
// must prevent the next call. In particular, never repeat a completed PUT.
for(const size of ["deep","large"]){
  scenario="broken:"+size;
  for(const [op,at] of [["signin",1],["signin",2],["install",1],["install",2],["uninstall",1]] as const){
    failAt=at;
    const {actualTrace,err,actual}=await rust(op,"owner/repo");
    assert.equal(actualTrace.length,at);
    assert.equal(actual,"");
    assert.match(err,op==="signin"&&at===1?/UNKNOWN_ERROR:/ : /NETWORK_ERROR:/);
    assert.doesNotMatch(err,/fixture-bearer|demo-secret|fixture-code/);
  }
}
console.log("10 malformed GitHub responses rejected without further calls");
for(const mode of ["bom-only","reset-content"]){
  for(const [op,at] of [["signin",1],["signin",2],["install",1],["install",2],["uninstall",1]] as const){
    await check(op,mode,at);
  }
}
for(const mode of ["","email","description","error","missing"])await check("signin",mode);
for(const op of ["install","uninstall"]){
  for(const mode of ["","reader","hub"])await check(op,mode);
  for(const repo of ["bad","/repo","owner/","a/b/c"])await check(op,"",0,0,repo);
}
await check("install","created-empty");
await check("install","created",0,0,"sample-org/example.js");
for(let at=1;at<=4;at++)await check("install","",at,403);
for(const http of [400,401,403,404,422,429,500]){
  await check("signin","",2,http);
  await check("uninstall","",1,http);
  await check("uninstall","empty",2,http);
}
let failures=0;
for(const op of ["signin","uninstall","install"]){
  const cases=["redirect-301","redirect-302","redirect-303","redirect-307","redirect-308"];
  if(op==="signin")cases.push("bom","user-bom");
  else cases.push("bom-error","typed-error","bad-json");
  if(op!=="install")cases.push("loop");
  for(const mode of cases){
    try{await check(op,mode)}
    catch(e){failures++;console.error("Mismatch",op,mode,e.message.slice(0,480))}
  }
}
await check("install","late-denial",3,403);
// Do not accept an identity, repository public key or mutation result from
// another origin, even after a redirect that would convert the method to GET.
scenario="foreign";
let guards=0;
for(const [op,at] of [["signin",1],["signin",2],["install",1],["install",2],["uninstall",1]] as const){
  for(status of [303,307]){
    failAt=at;
    const {actualTrace,err,actual}=await rust(op,"owner/repo");
    assert.equal(foreignRequests,0);
    assert.equal(actualTrace.length,at);
    assert.equal(actual,"");
    assert.match(err,op==="signin"&&at===1?/UNKNOWN_ERROR:/ : /NETWORK_ERROR:/);
    assert.doesNotMatch(err,/fixture-bearer|demo-secret|fixture-code/);
    guards++;
  }
}
server.stop(true);foreign.stop(true);
console.log(guards+" cross-origin GitHub redirects stopped at the original endpoint");
assert.equal(failures,0);
console.log("Matched "+count+" GitHub sign-in and Actions cases, including Bun decryption of Rust exports");
