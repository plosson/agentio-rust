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

const calls:any[]=[];
let scenario="",failAt=0,status=0;
const keys=sodium.crypto_box_keypair();
const format=sodium.base64_variants.ORIGINAL;
let key="";
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=new URL(req.url).pathname;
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
  calls.push([path,req.method,headers,data]);
  if(calls.length===failAt)return Response.json(scenario==="empty"?{}:{message:"Fixture denied"},{status});
  if(path==="/login/oauth/access_token"){
    if(scenario==="description")return Response.json({error:"expired",error_description:"Expired code"},{status:400});
    if(scenario==="error")return Response.json({error:"access_denied"});
    if(scenario==="missing")return Response.json({});
    return Response.json({access_token:credentials.accessToken});
  }
  if(path==="/user")return Response.json({login:"demo",email:scenario==="email"?"user@example.org":null});
  if(path.endsWith("/public-key"))return Response.json({key_id:"fixture",key:sodium.to_base64(keys.publicKey,format)});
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
  }catch(e){if(!e.code)throw e;diagnostics+=e.code+": "+e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")+"\n"}
  finally{console.log=log;console.error=error}
  const reference=calls.splice(0);
  key="";
  const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","github::comparison::fixture","--ignored","--nocapture"],{
    env:{...process.env,GH_OPERATION:op,GH_FIXTURE:server.url.origin,GH_REPO:repo,GH_DATA:JSON.stringify(vault),
      ...(readOnly?{GH_READ_ONLY:"1"}:{}),...(remote?{GH_REMOTE:"1"}:{})},stdout:"pipe",stderr:"pipe",stdin:"ignore"
  });
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  const actual=out.split("BEGIN OUTPUT\n")[1]?.split("END OUTPUT")[0];
  assert.equal(code,0,err);
  assert.deepEqual(calls.splice(0),reference);
  assert.equal(err,diagnostics);
  if(op==="signin"&&expected)assert.deepEqual(JSON.parse(actual!),JSON.parse(expected));
  else assert.equal(actual,expected);
  if(at)assert.equal(reference.length,at);
  if(!mode&&!at&&repo==="owner/repo")assert.equal(reference.length,op==="install"?4:2);
  count++;
}
for(const mode of ["","email","description","error","missing"])await check("signin",mode);
for(const op of ["install","uninstall"]){
  for(const mode of ["","reader","hub"])await check(op,mode);
  for(const repo of ["bad","/repo","owner/","a/b/c"])await check(op,"",0,0,repo);
}
await check("install","created",0,0,"sample-org/example.js");
for(let at=1;at<=4;at++)await check("install","",at,403);
for(const http of [400,401,403,404,422,429,500]){
  await check("signin","",2,http);
  await check("uninstall","",1,http);
  await check("uninstall","empty",2,http);
}
server.stop(true);
console.log("Matched "+count+" GitHub sign-in and Actions cases, including Bun decryption of Rust exports");
