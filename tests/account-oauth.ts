import {metadataResponse,nestedMetadata} from "./nested-json";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,writeFileSync,rmSync} from "node:fs";
import {createHash} from "node:crypto";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
const home=mkdtempSync("/tmp/account-auth-"),phrase="temporary account fixture passphrase";
const code="synthetic+code",refresh="synthetic-refresh",old="previous-refresh";
const jwt=(v:object)=>"fixture."+Buffer.from(JSON.stringify(v)).toString("base64url")+".test";
const account={"https://api.openai.com/auth":{chatgpt_account_id:"new-id"},email:"new@example.invalid"};
let mode="",service="",count=0,challenge="",state="";
const calls:any[]=[];
let original:any,written:any;
const provider=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=new URL(req.url).pathname;
  if(path.startsWith("/v1/profiles")){
    assert.equal(req.headers.get("authorization"),"Bearer "+token);
    calls.push({path,method:req.method,query:new URL(req.url).search});
    if(path==="/v1/profiles")return Response.json({canManageProfiles:mode!=="hub-reader",
      profiles:[{service,name:"demo",readOnly:true,hasCredentials:true}]});
    if(path.endsWith("/credentials")){
      assert.equal(req.method,"POST");
      assert.equal(new URL(req.url).search,"?refresh=false");
      assert.equal(req.headers.get("x-agentio-command"),"profile reauth");
      if(mode==="hub-denied")return Response.json({code:"PERMISSION_DENIED",error:"Access refused"},{status:403});
      const {refreshToken,...credentials}=original;
      if(mode==="hub-legacy")credentials.model="";
      return Response.json({service,name:"demo",readOnly:true,credentials});
    }
    assert.equal(req.method,"PUT");
    assert.equal(path,"/v1/profiles/"+service+"/demo");
    const payload=await req.json();
    assert.equal(payload.replaceOnly,true);
    assert.equal(payload.readOnly,undefined);
    written=payload.credentials;
    if(mode==="hub-deleted")return Response.json({code:"PROFILE_NOT_FOUND",error:"Profile removed during sign-in"},{status:404});
    return Response.json({service,name:"demo"});
  }
  assert.equal(req.headers.get("authorization"),null);
  const type=req.headers.get("content-type");
  const fields=req.method==="GET"?{}:type==="application/json"?await req.json():Object.fromEntries(new URLSearchParams(await req.text()));
  const verifier=fields.code_verifier;
  if(verifier){
    assert.equal(createHash("sha256").update(fields.code_verifier).digest("base64url"),challenge);
    delete fields.code_verifier;
    if(service==="claude"){assert.equal(fields.state,state);delete fields.state}
    assert.equal(fields.code,code);
  }
  calls.push({path,method:req.method,accept:req.headers.get("accept"),type,fields});
  if(mode.startsWith("move")&&calls.length===1)return new Response(null,{status:Number(mode.slice(4)),headers:{location:"/next"}});
  if(mode==="echo-form")return Response.json({error_description:"invalid "+encodeURIComponent(fields.code)+" "+verifier},{status:400});
  if(mode==="plain")return new Response("maintenance",{status:503});
  if(mode==="malformed")return new Response("not JSON");
  if(mode==="invalid-byte")return new Response(new Blob(['{"error":"invalid ',new Uint8Array([255]),'"}']),{status:401});
  if(Number(mode))return Response.json({error_description:"invalid "+(fields.code??fields.refresh_token)},{status:Number(mode)});
  const tokens:any=service==="claude"?{access_token:"sk-ant-oat-fixture",expires_in:3600}:{access_token:jwt({exp:2100000000})};
  if(mode!=="omit"){
    tokens.refresh_token=refresh;
    if(service==="claude")tokens.account={email_address:account.email};
    else tokens.id_token=jwt(account);
  }
  if(mode==="extra-token-data")return metadataResponse({...tokens,metadata:"@extra@"});
  if(mode==="nested-claims"){
    tokens.access_token=jwt({metadata:nestedMetadata,exp:2100000001});
    tokens.id_token=jwt({metadata:nestedMetadata,...account});
  }
  return new Response((mode==="bom"?"\ufeff":"")+JSON.stringify(tokens),{headers:{"content-type":"application/json"}});
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:provider.url.origin,kid:"fixture"})).toString("base64url")+".demo";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",
  NODE_ENV:"test",ACCOUNT_FIXTURE:provider.url.origin};
assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
const vault=readFileSync(home+"/vault.path","utf8").trim();
async function run(native:boolean,seed:string,renew:boolean){
  writeFileSync(vault,seed);
  const hub=mode.startsWith("hub-");
  written=null;
  calls.length=0;challenge=state="";
  const args=renew?["profile","reauth",service,"demo","--no-browser"]:["status","--json"];
  const cmd=native?[process.env.RUST_TEST_BIN!,"--exact","oauth::account_cli","--ignored","--nocapture"]:
    ["bun","--preload","./tests/account-oauth-preload.ts","../src/index.ts",...args];
  const start=Date.now();
  const child=Bun.spawn(cmd,{env:{...env,AGENTIO_TOKEN:hub?token:"",ACCOUNT_ARGS:JSON.stringify(args)},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
  let err="",stdout="";
  function answer(){
      const address=err.match(/https:\/\/(?:auth.openai.com|claude.com)\/\S+/)?.[0];
      if(state||!address||!(err+stdout).includes(service==="claude"?"Code shown after signing in":"Redirect URL (or code)"))return;
      const params=new URL(address).searchParams;
      state=params.get("state")!;
      challenge=params.get("code_challenge")!;
      assert(state&&challenge);
      params.set("state","dynamic");params.set("code_challenge","dynamic");
      params.sort();
      err=err.replace(address,params.toString());
      child.stdin.write(code+(service==="claude"?"#"+state:"")+"\n");
      child.stdin.end();
  }
  const stderr=(async()=>{
    for await(const part of child.stderr){
      err+=new TextDecoder().decode(part);
      answer();
    }
  })();
  const output=(async()=>{
    for await(const part of child.stdout){
      stdout+=new TextDecoder().decode(part);
      answer();
    }
  })();
  const [status]=await Promise.all([child.exited,output,stderr]);
  assert(status!==null&&status>=0&&status<128,"unexpected exit "+status+" "+err);
  const out=native?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
  assert(out!==undefined);
  for(const secret of [token,code,encodeURIComponent(code),old,refresh,"sk-ant-oat-fixture"])assert(!(out+err).includes(secret));
  const after=readFileSync(vault,"utf8");
  const data=JSON.parse(await decryptVault(after,phrase));
  if(hub){
    assert.equal(after,seed);
    assert.equal(!!written,["hub-ok","hub-deleted","hub-legacy"].includes(mode));
  }
  const grant=hub?written:data.credentials[service].demo;
  if(after!==seed||written){
    assert.equal(grant.model,mode==="hub-legacy"?undefined:"model");
    assert.equal(grant.refreshToken,mode==="omit"?old:refresh);
    if(service==="claude"){
      assert(grant.expiresAt>=start+3600000&&grant.expiresAt<=Date.now()+3600000);
      delete grant.expiresAt;
    }
  }
  return {out,err,status,calls:calls.slice(),changed:after!==seed,grant,profiles:data.config.profiles[service]};
}
try{
  for(service of ["claude","chatgpt"]){
    original={model:"model",refreshToken:old,email:"old@example.invalid",expiresAt:1,
      ...service==="chatgpt"?{kind:"chatgpt",accessToken:"old-access",accountId:"old-id"}:{kind:"account",token:"sk-ant-oat-old"}};
    const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{[service]:[{name:"demo",readOnly:true,description:"keep"}]}},
      credentials:{[service]:{demo:original}}}),phrase);
    // A provider can reflect the encoded form. Rust also redacts the verifier.
    mode="echo-form";
    const failure=await run(true,seed,true);
    assert(!failure.changed&&failure.status!==0);
    assert.match(failure.err,/invalid \[token\] \[token\]/);
    for(const renew of [true,false]){
      for(mode of [...service==="chatgpt"?["nested-claims"]:[],...renew?["hub-ok","hub-reader","hub-deleted","hub-denied","hub-legacy"]:[],"extra-token-data","ok","bom","omit","move301","move302","move307","move308","move303","invalid-byte","malformed","plain","400","401","429","503"]){
        const expected=await run(false,seed,renew),actual=await run(true,seed,renew);
        try{
          assert(expected.calls.length>0);
          assert.deepEqual(actual,expected);
          assert.equal(actual.changed,["extra-token-data","ok","bom","nested-claims"].includes(mode)||mode==="omit"&&!renew||mode.startsWith("move")&&service==="chatgpt");
        }catch(e){console.error(service,mode,{renew});throw e}
        count++;
      }
    }
  }
  console.log("Matched",count,"ChatGPT and Claude status refresh and reauthentication cases");
}finally{provider.stop(true);rmSync(home,{recursive:true,force:true})}
