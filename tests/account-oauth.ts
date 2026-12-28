import {withDashboard} from "./with-dashboard";
import {metadataResponse,nestedMetadata} from "./nested-json";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,writeFileSync,rmSync} from "node:fs";
import {createHash} from "node:crypto";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
import {https,listener,providerCli} from "./provider-https";
const home=mkdtempSync("/tmp/account-auth-"),phrase="temporary account fixture passphrase";
const code="synthetic+code",refresh="synthetic-refresh",old="previous-refresh";
const jwt=(v:object)=>"fixture."+Buffer.from(JSON.stringify(v)).toString("base64url")+".test";
const account={"https://api.openai.com/auth":{chatgpt_account_id:"new-id"},email:"new@example.invalid"};
let mode="",service="",count=0,challenge="",state="";
const calls:any[]=[];
let original:any,written:any;
const provider=Bun.serve({...listener,async fetch(req){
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
    const email=mode==="empty-email"?"":mode==="numeric-email"?42:mode==="bad-email"?{toString:null}:account.email;
    if(service==="claude")tokens.account={email_address:email};
    else tokens.id_token=jwt({...account,email});
  }
  if(mode==="wide"||mode==="truncated"){
    const raw=JSON.stringify({...tokens,metadata:"x".repeat(10*1024*1024)});
    return new Response(mode==="wide"?raw:raw.slice(0,-1),{headers:{"content-type":"application/json"}});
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
async function invoke(native:boolean,args:string[],client:NodeJS.ProcessEnv){
  calls.length=0;challenge=state="";
  const cmd=providerCli(native,args,"oauth::account_cli","account-oauth");
  const start=Date.now();
  const child=Bun.spawn(cmd,{env:{...client,ACCOUNT_ARGS:JSON.stringify(args)},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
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
  const out=native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
  assert(out!==undefined);
  for(const secret of [token,code,encodeURIComponent(code),old,refresh,"sk-ant-oat-fixture"])assert(!(out+err).includes(secret));
  if(client.AGENTIO_TOKEN)assert(!(out+err).includes(client.AGENTIO_TOKEN));
  return {out,err,status,start};
}
async function add(native:boolean,seed:string){
  writeFileSync(vault,seed);
  const args=[service,"profile","add","--method",service==="claude"?"account":"chatgpt","--model","model","--profile","new","--read-only"];
  const {out,err,status,start}=await invoke(native,args,{...env,AGENTIO_TOKEN:""});
  const after=readFileSync(vault,"utf8");
  if(status!==0)assert.equal(after,seed);
  const data=JSON.parse(await decryptVault(after,phrase));
  const grant=data.credentials[service].new;
  if(status===0){
    assert.equal(grant.refreshToken,refresh);
    assert.equal(grant.model,"model");
    assert.equal(data.config.profiles[service].find((p:any)=>p.name==="new").readOnly,true);
    if(service==="claude"){
      assert(grant.expiresAt>=start+3600000&&grant.expiresAt<=Date.now()+3600000);
      delete grant.expiresAt;
    }
  }
  return {out,err,status,calls:calls.slice(),grant,profiles:data.config.profiles[service]};
}
async function run(native:boolean,seed:string,renew:boolean){
  writeFileSync(vault,seed);
  const hub=mode.startsWith("hub-");
  written=null;
  const args=renew?["profile","reauth",service,"demo","--no-browser"]:["status","--json"];
  const {out,err,status,start}=await invoke(native,args,{...env,AGENTIO_TOKEN:hub?token:""});
  const after=readFileSync(vault,"utf8");
  const data=JSON.parse(await decryptVault(after,phrase));
  if(hub){
    assert.equal(after,seed);
    assert.equal(!!written,["hub-ok","hub-deleted","hub-legacy"].includes(mode));
  }
  const grant=hub?written:data.credentials[service].demo;
  if(after!==seed||written){
    assert.deepEqual(grant.model,mode==="hub-legacy"?undefined:original.model||undefined);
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
    for(mode of ["ok","empty-email","numeric-email","bad-email","omit","wide","400"]){
      const expected=await add(false,seed);
      assert.equal(expected.status===0,!(["omit","400"].includes(mode)||service==="claude"&&mode==="bad-email"),expected.err);
      assert.deepEqual(await add(true,seed),expected,service+" setup "+mode);
      count++;
    }
    mode="truncated";
    assert.notEqual((await add(true,seed)).status,0);
    // Imported vaults can hold JSON values outside the current model type.
    // Renewal copies truthy settings without converting them to strings.
    for(const model of [42,["legacy"],{name:"custom"},false,0,""]){
      original.model=model;
      const imported=await encryptVault(JSON.stringify({version:1,config:{profiles:{[service]:["demo"]}},
        credentials:{[service]:{demo:original}}}),phrase);
      mode="ok";
      const expected=await run(false,imported,true);
      assert.equal(expected.status,0,expected.err);
      assert.deepEqual(await run(true,imported,true),expected);
      count++;
    }
    original.model="model";
    // A provider can reflect the encoded form. Rust also redacts the verifier.
    mode="echo-form";
    const failure=await run(true,seed,true);
    assert(!failure.changed&&failure.status!==0);
    assert.match(failure.err,/invalid \[token\] \[token\]/);
    for(const renew of [true,false]){
      for(mode of [...service==="chatgpt"?["nested-claims"]:[],...renew?["hub-ok","hub-reader","hub-deleted","hub-denied","hub-legacy"]:[],"wide","extra-token-data","ok","bom","omit","move301","move302","move307","move308","move303","invalid-byte","malformed","plain","400","401","429","503"]){
        const expected=await run(false,seed,renew),actual=await run(true,seed,renew);
        try{
          assert(expected.calls.length>0);
          assert.deepEqual(actual,expected);
          assert.equal(actual.changed,["wide","extra-token-data","ok","bom","nested-claims"].includes(mode)||mode==="omit"&&!renew||mode.startsWith("move")&&service==="chatgpt");
        }catch(e){console.error(service,mode,{renew});throw e}
        count++;
      }
    }
  }
  await compareHubs();
  console.log("Matched",count,"ChatGPT and Claude setup, status refresh and reauthentication cases");
}finally{provider.stop(true);rmSync(home,{recursive:true,force:true})}

async function compareHubs(){
  const bun=["bun","../src/index.ts"],rust=["./target/release/agentio"];
  const services=["claude","chatgpt"];
  const profiles=Object.fromEntries(services.map(id=>[id,[{name:"demo",readOnly:true,description:"Owner settings"}]]));
  const credentials=Object.fromEntries(services.map(id=>[id,{demo:{
    model:["legacy"],refreshToken:old,expiresAt:1,email:"previous@example.invalid",
    ...(id==="chatgpt"?{kind:"chatgpt",accessToken:"old-access",accountId:"previous"}:{kind:"account",token:"sk-ant-oat-old"})
  }}]));
  const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
  async function exercise(daemon:string[],native:boolean){
    const dir=mkdtempSync(home+"/hub-"),file=dir+"/vault.enc";
    const owner={...env,HOME:dir,AGENTIO_HOME:dir,AGENTIO_TOKEN:""};
    writeFileSync(file,seed,{mode:0o600});
    writeFileSync(dir+"/vault.path",file);
    return withDashboard(daemon,async(base,cookie)=>{
      const url=new URL(base).origin;
      const key=Bun.spawnSync([...daemon,"key","create","fixture","--url",url,"--can-manage-profiles",
        "--profiles","chatgpt/demo,claude/demo","--requests-per-minute","unlimited"],{env:owner,stdin:"ignore",timeout:12000});
      assert.equal(key.exitCode,0,key.stderr.toString());
      const client={...owner,HOME:dir+"/client",AGENTIO_HOME:dir+"/client",AGENTIO_PASSPHRASE:"",
        AGENTIO_TOKEN:key.stdout.toString().trim(),ACCOUNT_HUB_FIXTURE:url};
      const results=[];
      for(service of services){
        // A failed exchange must leave the expired grant intact for retry.
        for(mode of ["400","omit","ok"]){
          const {out,err,status,start}=await invoke(native,["profile","reauth",service,"demo","--no-browser"],client);
          assert.equal(status===0,mode==="ok",service+" "+mode+" "+err);
          assert.equal(calls.length,1);
          assert.equal(calls[0].fields.grant_type,"authorization_code");
          const data=JSON.parse(await decryptVault(readFileSync(file,"utf8"),phrase));
          assert.deepEqual(data.config.profiles[service],profiles[service]);
          const grant=data.credentials[service].demo;
          if(mode!=="ok")assert.deepEqual(grant,credentials[service].demo);
          else{
            assert(err.includes("Stored on the vault hub at "+url));
            assert.equal(grant.refreshToken,refresh);
            assert.deepEqual(grant.model,["legacy"]);
            assert.equal(grant.email,account.email);
            const response=await fetch(url+"/v1/profiles/"+service+"/demo/credentials?refresh=false",
              {method:"POST",headers:{authorization:"Bearer "+client.AGENTIO_TOKEN}});
            assert.equal(response.status,200);
            const row=await response.json();
            const {refreshToken,...visible}=grant;
            assert.equal(row.readOnly,true);
            assert.deepEqual(row.credentials,visible);
            if(service==="claude"){
              assert(grant.expiresAt>=start+3600000&&grant.expiresAt<=Date.now()+3600000);
              delete grant.expiresAt;
            }
          }
          results.push({service,mode,status,out,err:err.replaceAll(url,"HUB"),grant,request:calls[0]});
        }
      }
      const response=await fetch(base+"status?test=false",{headers:{cookie}});
      assert.equal(response.status,200);
      const status=await response.json();
      for(const id of services)assert.deepEqual(status.services[id].map((p:any)=>p.profile),["demo"]);
      assert(!existsSync(client.AGENTIO_HOME+"/vault.path"));
      return results;
    },owner);
  }
  const expected=await exercise(bun,false);
  for(const daemon of [bun,rust])for(const native of [false,true]){
    if(daemon===bun&&!native)continue;
    const actual=await exercise(daemon,native);
    for(const [index,result] of actual.entries())assert.deepEqual(result,expected[index]);
  }
  console.log("24 Claude and ChatGPT renewals matched across both clients and hubs");
}
