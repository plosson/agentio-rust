import {refusedOrigin as refused} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {createHash} from "node:crypto";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {https,listener,providerCli} from "./provider-https";
const home=mkdtempSync("/tmp/dbx-signin-"),phrase="temporary Dropbox fixture passphrase";
const app="fixture+key",code="fixture+code/123",access="synthetic-access",refresh="synthetic-refresh";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
function nested(depth:number){return JSON.parse("[".repeat(depth)+"0"+"]".repeat(depth))}
let scenario="",calls:any[]=[],challenge="";
const server=Bun.serve({...listener,async fetch(req){
  const path=new URL(req.url).pathname;
  const raw=await req.text();
  if(path==="/oauth2/token"){
    const fields=Object.fromEntries(new URLSearchParams(raw));
    assert.match(fields.code_verifier,/^[\w-]{43,128}$/);
    challenge=createHash("sha256").update(fields.code_verifier).digest("base64url");
    delete fields.code_verifier;
    calls.push([path,req.method,fields]);
    if(scenario==="truncated")return new Response(JSON.stringify({access_token:access,refresh_token:refresh}).slice(0,-1));
    if(scenario==="rejected-grant")return Response.json({error:"failed",access_token:access,refresh_token:refresh},{status:400});
    if(scenario==="too-deep")return Response.json({access_token:access,refresh_token:refresh,expires_in:"600.5",extra:nested(512)});
    if(scenario==="deep-token")return Response.json({access_token:access,refresh_token:nested(540)});
    if(scenario==="nested")return Response.json({access_token:access,refresh_token:refresh,expires_in:"600.5",extra:nested(200)});
    if(scenario==="echo")return new Response(raw,{status:400});
    if(scenario==="null-token")return Response.json(null);
    if(scenario==="expired")return Response.json({error:"invalid_grant"},{status:400});
    if(scenario==="missing")return Response.json({access_token:access});
    return Response.json({access_token:access,refresh_token:refresh,account_id:"initial",expires_in:"600.5"});
  }
  assert.equal(path,"/2/users/get_current_account");
  assert.equal(req.headers.get("authorization"),"Bearer "+access);
  calls.push([path,req.method,raw]);
  if(scenario==="sparse")return Response.json({});
  if(scenario==="nullable")return Response.json({account_id:null,email:null,name:null});
  if(scenario==="deep-account")return Response.json({account_id:"replacement",email:"account@example.org",name:{display_name:"Test Person",extra:nested(540)}});
  if(scenario==="invalid-name")return Response.json({email:"reader@example.org",name:{display_name:["reader",{toString:false}]}});
  if(scenario==="invalid-email")return Response.json({email:{toString:null}});
  if(scenario==="numeric")return Response.json({email:123});
  if(scenario==="typed")return Response.json({account_id:"replacement",email:"account@example.org",name:{display_name:["test","user"]}});
  if(scenario==="denied")return Response.json({error_summary:"insufficient_scope"},{status:403});
  return Response.json({account_id:"replacement",email:"account@example.org",name:{display_name:"Test Person"}});
}});
const reset=Bun.listen({hostname:"127.0.0.1",port:0,socket:{data(socket){socket.end()}}});
try{
  assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
  const vault=readFileSync(home+"/vault.path","utf8").trim(),empty=readFileSync(vault,"utf8");
  const original={appKey:app,accessToken:"old-access",refreshToken:"old-refresh",custom:123,accountId:"old",email:"old@example.org",name:"Old User"};
  const profile={name:"demo",readOnly:true,description:"preserved"};
  const seed=(appKey:unknown)=>encryptVault(JSON.stringify({version:1,config:{profiles:{dropbox:[profile]}},
    credentials:{dropbox:{demo:{...original,appKey}}}}),phrase);
  const standard=await seed(app);
  async function run(native:boolean,renew:boolean,named=false,storedKey:unknown=app){
    calls=[];challenge="";
    const before=!renew?empty:storedKey===app?standard:await seed(storedKey);
    writeFileSync(vault,before);
    const args=renew?["profile","reauth","dropbox","demo","--no-browser"]:
      ["dropbox","profile","add","--app-key"," "+app+" ","--read-only"];
    if(named)args.push("--profile","explicit");
    const cmd=providerCli(native,args,"dropbox::comparison::signin_cli","dropbox-signin");
    const start=Date.now();
    const child=Bun.spawn(cmd,{env:https?env:{...env,DROPBOX_ARGS:JSON.stringify(args),
      DROPBOX_FIXTURE:scenario==="refused"?refused:scenario==="reset"?"http://127.0.0.1:"+reset.port:server.url.origin},
      stdout:"pipe",stderr:"pipe",stdin:Buffer.from(scenario==="blank"?"  \n":" "+code+" \n"),timeout:10000});
    const [status,stdout,stderr]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
    const out=native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
    assert(out.includes("? Code Dropbox shows after you allow access"));
    assert(out.includes("\x1b[?25h"));
    const link=stderr.match(/https:\/\/www\.dropbox\.com\/oauth2\/authorize\?\S+/)?.[0];
    assert(link,stderr);
    const url=new URL(link);
    if(calls.length){
      assert.equal(url.searchParams.get("code_challenge"),challenge);
      assert.deepEqual(calls[0][2],{code,client_id:renew?String(storedKey):app,grant_type:"authorization_code"});
    }
    url.searchParams.delete("code_challenge");
    const err=stderr.replace(link,url.href);
    assert(![code,encodeURIComponent(code),access,refresh,"old-refresh"].some(s=>(stdout+stderr).includes(s)));
    const after=readFileSync(vault,"utf8");
    const succeeds=["success","typed","nested","too-deep","deep-account"].includes(scenario)
      || (renew&&scenario==="invalid-name")
      || ((renew||named)&&["sparse","nullable","numeric"].includes(scenario));
    if(!succeeds){
      if(scenario.startsWith("invalid-"))assert.match(err,/No default value/);
      assert.notEqual(status,0);
      assert(after===before,"failed sign-in changed the vault");
      return {out,err,status,calls};
    }
    assert.equal(status,0,err);
    const data=JSON.parse(await decryptVault(after,phrase));
    const profiles=data.config.profiles.dropbox;
    if(renew)assert.deepEqual(profiles,[profile]);
    const grant=data.credentials.dropbox[profiles[0].name];
    assert.deepEqual(grant.appKey,renew?storedKey:app);
    if(scenario==="success")assert.equal(grant.accountId,"replacement");
    assert(grant.expiryDate>=start+600500&&grant.expiryDate<=Date.now()+600500);
    delete grant.expiryDate;
    return {out,err,status,calls,profiles,grant};
  }
  let count=0;
  scenario="success";
  for(const key of [" "+app+" ","   ",42,[app]]){
    const expected=await run(false,true,false,key);
    assert.deepEqual(await run(true,true,false,key),expected);
    count++;
  }
  for(const renew of [false,true])for(scenario of ["too-deep","nested","deep-account","success","sparse","nullable","numeric","typed","invalid-name","invalid-email","blank","null-token","expired","missing","denied","refused","reset"]){
    if(https&&["refused","reset"].includes(scenario))continue;
    const expected=await run(false,renew);
    assert.deepEqual(await run(true,renew),expected,scenario+" renewal="+renew);
    count++;
  }
  for(scenario of ["sparse","nullable","numeric","invalid-name","invalid-email"]){
    const expected=await run(false,false,true);
    assert.deepEqual(await run(true,false,true),expected,scenario+" explicit profile");
    count++;
  }
  for(scenario of ["truncated","deep-token","rejected-grant"]){
    const failure=await run(true,true);
    assert.match(failure.err,/\[redacted\]/);
    assert.equal(failure.calls.length,1);
  }
  scenario="echo";
  assert.match((await run(true,true)).err,/code=\[redacted\]/);
  console.log(count+" Dropbox CLI sign-in and vault comparisons passed");
}finally{reset.stop(true);server.stop(true);rmSync(home,{recursive:true,force:true})}
