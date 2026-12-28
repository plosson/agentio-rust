import {googleCli,terminalGoogle} from "./google-terminal";
import {nestedMetadata} from "./nested-json";
import {strict as assert} from "node:assert";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";

import {https,listener} from "./provider-https";
const home=mkdtempSync("/tmp/google-renewal-");
const phrase="temporary Google renewal passphrase";
const code="fixture+code/123";
let scenario="",calls:string[]=[],issued=0,lookup=0;
const accounts:Record<string,unknown>={"typed-email":{email:["reader",42]},"null-account":null,"empty-email":{email:""},"null-email":{email:null}};
const errors=["rejected","no-token","no-email","empty-email","null-email","null-account","bad-account","empty-account"];
const server=Bun.serve({...listener,async fetch(req){
  const path=new URL(req.url).pathname;
  calls.push(path);
  if(path==="/token"){
    const form=new URLSearchParams(await req.text());
    if(form.get("grant_type")==="refresh_token"){
      assert.equal(form.get("refresh_token"),"new-refresh");
      assert.equal(form.get("client_secret"),"test-secret");
      if(scenario==="chat-rejected")return Response.json({error:"invalid_grant"},{status:400});
      return Response.json({access_token:"probe-access",expires_in:3600});
    }
    assert.equal(form.get("code"),code);
    assert.equal(form.get("client_secret"),"test-secret");
    if(scenario==="typed-grant")return Response.json({access_token:12345,refresh_token:67890});
    if(scenario==="terminal-renew")return Response.json({access_token:"renewed-access",refresh_token:"renewed-refresh"});
    issued=Date.now();
    if(scenario==="chat-short-no-refresh")return Response.json({access_token:"new-access",expires_in:60});
    if(scenario==="chat-short"||scenario==="chat-denied")
      return Response.json({access_token:"new-access",refresh_token:"new-refresh",expires_in:scenario==="chat-short"?60:3600});
    if(scenario==="slow")return Response.json({access_token:"new-access",refresh_token:"new-refresh",expires_in:3600});
    if(scenario==="deep-grant")return Response.json({access_token:"new-access",refresh_token:"new-refresh",extra:JSON.parse("[".repeat(200)+"0"+"]".repeat(200))});
    if(scenario==="no-token")return Response.json({refresh_token:"new-refresh"});
    if(scenario==="rejected")return Response.json({error:"invalid_grant"},{status:400});
    return Response.json({access_token:"new-access",...(["no-refresh","chat-no-refresh"].includes(scenario)?{}:{refresh_token:"new-refresh"})});
  }
  if(path==="/v1/spaces"){
    assert.equal(new URL(req.url).search,"?pageSize=1");
    const renewed=calls.filter(path=>path==="/token").length>1;
    assert.equal(req.headers.get("authorization"),renewed?"Bearer probe-access":"Bearer new-access");
    if(!renewed&&["chat-recover","chat-no-refresh","chat-rejected"].includes(scenario))
      return Response.json({error:{message:"Access expired"}},{status:401});
    if(scenario==="chat-denied")return Response.json({error:{message:"Workspace required"}},{status:403});
    if(scenario==="chat-invalid")return Response.json({error:{message:"invalid_grant"}},{status:403});
    return Response.json({spaces:[]});
  }
  assert.equal(path,"/oauth2/v2/userinfo");
  if(scenario==="terminal-renew"){
    assert.equal(req.headers.get("authorization"),"Bearer renewed-access");
    return Response.json({email:"renewed@example.org"});
  }
  assert.equal(req.headers.get("authorization"),scenario==="typed-grant"?"Bearer 12345":"Bearer new-access");
  lookup=Date.now();
  if(scenario==="slow")await Bun.sleep(400);
  if(scenario==="invalid-email")return Response.json({email:["reader",{toString:null}]});
  if(scenario==="truncated-account")return new Response(JSON.stringify({email:"reader@example.org",extra:"x".repeat(1024*1024)}).slice(0,-1));
  if(scenario==="oversized-email")return Response.json({email:"x".repeat(1024*1024)});
  if(scenario==="wide-account")return Response.json({extra:"x".repeat(1024*1024),email:"replacement@example.org"});
  if(scenario==="overflow-account")return new Response('{"email":"old@example.org","extra":1e400,"email":"replacement@example.org"}');
  if(scenario==="deep-account")return Response.json({email:"replacement@example.org",extra:nestedMetadata});
  if(scenario==="echo-account")return new Response("new-access");
  if(scenario==="bad-account")return new Response("not JSON");
  if(scenario==="empty-account")return new Response("");
  if(Object.hasOwn(accounts,scenario))return Response.json(accounts[scenario]);
  return Response.json(scenario==="no-email"?{}:{email:"replacement@example.org"});
}});
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"test-secret",
  ...(https?{}:{GOOGLE_FIXTURE:server.url.origin}),AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
try{
  assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
  const vault=readFileSync(home+"/vault.path","utf8").trim();
  const entry={name:"demo",readOnly:true,description:"preserved"};
  let count=0,terminal=0;
  for(const id of ["gmail","gdrive","gchat","gtasks","gcal","gdocs","gsheets","gslides","gscript"]){
    const snake=["gmail","gcal","gtasks"].includes(id);
    const original={custom:42,scope:"old",email:"old@example.org",...(snake
      ?{access_token:"old-access",refresh_token:"old-refresh",expiry_date:1}
      :{accessToken:"old-access",refreshToken:"old-refresh",expiryDate:1,
        ...(id==="gdrive"?{accessLevel:"full"}:id==="gchat"?{type:"oauth"}:{})})};
    const vaultWith=(credentials:unknown)=>encryptVault(JSON.stringify({version:1,config:{profiles:{[id]:[entry]}},
      credentials:{[id]:{demo:credentials}}}),phrase);
    const standard=await vaultWith(original);
    async function run(native:boolean,add=false,seed=standard){
      const chatSetup=add&&id==="gchat";
      const args=add?[id,"profile","add","--read-only","--profile","added"]:["profile","reauth",id,"demo","--no-browser"];
      calls=[];
      writeFileSync(vault,seed);
      const cmd=googleCli(native,args);
      const child=Bun.spawn(cmd,{env:{...env,GOOGLE_ARGS:JSON.stringify(args),GOOGLE_CHAT_SETUP:chatSetup?"1":"0"},stdin:Buffer.from(code+"\n"),stdout:"pipe",stderr:"pipe",timeout:12000});
      const [status,stdout,stderr]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
      const out=native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
      const err=stderr.replace(/https:\/\/accounts\.google\.com\/\S+/,"AUTH-URL");
      assert(![code,"test-secret","old-refresh","new-access","new-refresh","probe-access"].some(s=>(out+err).includes(s)));
      const expectedCalls=["/token"];
      if(!["rejected","no-token"].includes(scenario))expectedCalls.push("/oauth2/v2/userinfo");
      if(chatSetup&&scenario!=="chat-short-no-refresh"){
        if(scenario==="chat-short")expectedCalls.push("/token");
        expectedCalls.push("/v1/spaces");
        if(["chat-recover","chat-invalid","chat-rejected"].includes(scenario)){
          expectedCalls.push("/token");
          if(scenario!=="chat-rejected")expectedCalls.push("/v1/spaces");
        }
      }
      assert.deepEqual(calls,expectedCalls,scenario+" "+err);
      const after=readFileSync(vault,"utf8");
      if(errors.includes(scenario)||["invalid-email","invalid-level","echo-account","truncated-account","oversized-email"].includes(scenario)||["chat-invalid","chat-denied","chat-rejected","chat-no-refresh","chat-short-no-refresh"].includes(scenario)){
        assert.notEqual(status,0,scenario);
        if(scenario.startsWith("invalid-"))assert.match(err,/No default value/);
        assert(after===seed,"failed sign-in changed the vault");
        return {status,out,err};
      }
      assert.equal(status,0,err);
      const data=JSON.parse(await decryptVault(after,phrase));
      assert.deepEqual(data.config.profiles[id],add?[entry,{name:"added",readOnly:true}]:[entry]);
      if(add)assert.deepEqual(data.credentials[id].demo,original);
      const grant=data.credentials[id][add?"added":"demo"];
      assert.deepEqual(grant.email,scenario==="typed-email"?["reader",42]:"replacement@example.org");
      if(scenario==="slow"||scenario==="chat-short"){
        const expiry=snake?"expiry_date":"expiryDate";
        const timestamp=grant[expiry]-(scenario==="slow"?3600000:60000);
        assert(timestamp>=issued&&timestamp<=lookup,"expiry should start at token exchange before userinfo");
        delete grant[expiry];
      }
      assert.equal(grant.custom,add?undefined:42);
      if(scenario==="typed-grant"){
        assert.equal(grant[snake?"access_token":"accessToken"],12345);
        assert.equal(grant[snake?"refresh_token":"refreshToken"],67890);
      }else assert.equal(grant[snake?"refresh_token":"refreshToken"],scenario==="no-refresh"?undefined:"new-refresh");
      return {status,out,err,grant};
    }
    terminal+=await terminalGoogle(id,env,vault,standard,code,renew=>{
      scenario=renew?"terminal-renew":"success";
      return calls=[];
    });
    const cases=["gmail","gdrive","gchat"].includes(id)?[...errors,"success","no-refresh","slow","typed-email","deep-account","deep-grant"]:["success","no-refresh"];
    for(scenario of [...cases,"typed-grant","invalid-email","overflow-account","wide-account"]){
      const expected=await run(false);
      assert.deepEqual(await run(true),expected,id+" "+scenario);
      count++;
    }
    for(scenario of ["success","typed-email","invalid-email",...(id==="gchat"?["chat-denied","chat-invalid","chat-recover","chat-short","chat-no-refresh","chat-rejected","chat-short-no-refresh"]:[])]){
      const expected=await run(false,true);
      assert.deepEqual(await run(true,true),expected,id+" add "+scenario);
      count++;
    }
    if(id==="gdrive"){
      scenario="invalid-level";
      const invalid=await vaultWith({...original,accessLevel:{toString:null}});
      const rejected=await run(false,false,invalid);
      assert.deepEqual(await run(true,false,invalid),rejected);
      count++;
      scenario="success";
      for(const accessLevel of ["legacy",null]){
        const seed=await vaultWith({...original,accessLevel});
        const expected=await run(false,false,seed);
        assert.equal(expected.grant.accessLevel,accessLevel||"readonly");
        assert.deepEqual(await run(true,false,seed),expected);
        count++;
      }
    }
    if(id==="gmail"){
      for(scenario of ["echo-account","truncated-account","oversized-email"]){
        const result=await run(true);
        assert.match(result.err,/Invalid userinfo response/);
      }
    }
  }
  console.log(terminal+" Google terminal callback and encrypted vault comparisons passed");
  console.log(count+" Google CLI setup, renewal and encrypted vault comparisons passed");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
