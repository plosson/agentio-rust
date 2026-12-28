import {metadataResponse} from "./nested-json";
import {interruptedProvider,refusedOrigin as refused} from "./interrupted-provider";
import assert from "node:assert/strict";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {https,listener} from "./provider-https";
const home=mkdtempSync("/tmp/github-signin-"),phrase="temporary GitHub fixture passphrase";
const code="fixture+code/123",access="synthetic-access";
const callbackSuccess=["pasted","paste-first","browser-first","ipv6","partial","closed-input",
  "unterminated","split-paste","cr-paste"];
const callbackFailure=["paste-denied","browser-denied","paste-missing","browser-missing",
  "blank-paste","malformed-paste"];
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_GITHUB_CLIENT_ID:"demo-id",AGENTIO_GITHUB_CLIENT_SECRET:"demo-secret",
  AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
let scenario="",calls:string[]=[],redirect="";
const server=Bun.serve({...listener,async fetch(req){
  const route=new URL(req.url).pathname;
  const path=route.replace(/^\/moved\//,"/");
  calls.push(route);
  if(https){
    const token=path==="/login/oauth/access_token";
    assert.equal(new URL(req.url).host,token?"github.com":"api.github.com");
    assert.equal(req.method,token?"POST":"GET");
  }
  if(scenario==="moved"&&path===route){
    return new Response(null,{status:path==="/user"?302:307,headers:{location:"/moved"+path}});
  }
  if(path==="/login/oauth/access_token"){
    const grant=await req.json();
    redirect=grant.redirect_uri;
    assert.deepEqual(grant,{client_id:"demo-id",client_secret:"demo-secret",code,redirect_uri:redirect});
    if(scenario==="extra-token-data")return metadataResponse({access_token:access,metadata:"@extra@"});
    if(scenario==="nested")return Response.json({access_token:access,extra:JSON.parse("[".repeat(200)+"0"+"]".repeat(200))});
    if(scenario==="encoded-error")return Response.json({error:"rejected",error_description:"Rejected "+encodeURIComponent(grant.code)});
    if(scenario==="conflict")return Response.json({error:true,error_description:"Denied",access_token:access});
    if(scenario==="typed-error")return Response.json({error:{message:"Denied"}});
    if(scenario==="numeric-description")return Response.json({error:"failed",error_description:42});
    if(scenario==="expired")return Response.json({error:"bad_verification_code",error_description:"Code expired"},{status:400});
    if(scenario==="echo-code")return new Response(grant.code);
    if(scenario==="html")return new Response("<html>Unavailable</html>",{status:503});
    if(scenario==="zero-token")return new Response("");
    if(scenario==="null-token")return Response.json(null);
    if(scenario==="empty")return new Response(null,{status:204});
    if(scenario==="bad-token")return new Response("not JSON");
    return Response.json({access_token:access});
  }
  assert.equal(path,"/user");
  assert.equal(req.headers.get("authorization"),"Bearer "+access);
  if(scenario==="denied-after-move"&&path===route)return new Response(null,{status:301,headers:{location:"/moved/user"}});
  if(scenario==="denied-after-move"||scenario==="denied")return Response.json({message:"Forbidden"},{status:403});
  if(scenario==="echo-access")return new Response(access);
  if(scenario==="extra-user-data")return metadataResponse({login:"tester",email:"owner@example.org",metadata:"@extra@"});
  if(scenario==="extra-denial-data")return metadataResponse({message:"Forbidden",metadata:"@extra@"},403);
  if(scenario==="no-login")return Response.json({});
  if(scenario==="blank-login")return Response.json({login:""});
  if(scenario==="null-login")return Response.json({login:null});
  if(scenario==="numeric-login")return Response.json({login:123});
  if(scenario==="invalid-login")return Response.json({login:["tester",{toString:null}]});
  if(scenario==="invalid-email")return Response.json({login:"tester",email:{toString:false}});
  if(scenario==="numeric-email")return Response.json({login:"tester",email:42});
  if(scenario==="zero-user")return new Response("");
  if(scenario==="null-user")return Response.json(null);
  if(scenario==="bad-user")return new Response("not JSON");
  return Response.json({login:"tester",email:scenario==="absent"?undefined:"owner@example.org"});
}});
const broken=await interruptedProvider(async req=>{
  const path=new URL(req.url).pathname;
  calls.push(path);
  const grant=path==="/login/oauth/access_token";
  if(grant){
    redirect=(await req.json()).redirect_uri;
    if(scenario.includes(":user"))return {status:200,data:{access_token:access},complete:true};
  }else{
    assert.equal(path,"/user");
    assert.equal(req.headers.get("authorization"),"Bearer "+access);
  }
  const status=Number(scenario.split(":")[1]);
  return {status,data:status!==200?{message:"Denied"}:grant?{access_token:access}:{login:"tester"},chunked:scenario.endsWith(":chunked")};
});
const reset=Bun.listen({hostname:"127.0.0.1",port:0,socket:{data(socket){socket.end()}}});
try{
  assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
  const vault=readFileSync(home+"/vault.path","utf8").trim(),empty=readFileSync(vault,"utf8");
  const profile={name:"demo",readOnly:true,description:"preserved"};
  const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{github:[profile]}},
    credentials:{github:{demo:{accessToken:"old-access",username:"old",email:"old@example.org"}}}}),phrase);
  async function run(native:boolean,renew:boolean,named=false){
    calls=[];redirect="";
    const before=renew?seed:empty;
    writeFileSync(vault,before);
    const args=renew?["profile","reauth","github","demo","--no-browser"]:
      ["github","profile","add","--read-only"];
    if(named)args.push("--profile","work");
    const preload=https?"github-registration":"github-signin-preload";
    const cmd=!native?["bun","--preload","./tests/"+preload+".ts","../src/index.ts",...args]:
      https?["./target/release/agentio",...args]:
      [process.env.RUST_TEST_BIN!,"--exact","github::comparison::signin_cli","--ignored","--nocapture"];
    const pasted=callbackSuccess.includes(scenario)||callbackFailure.includes(scenario);
    const child=Bun.spawn(cmd,{env:https?env:{...env,GH_ARGS:JSON.stringify(args),GH_FIXTURE:scenario.startsWith("cut:")?broken.origin:scenario==="refused"?refused:scenario==="reset"?"http://127.0.0.1:"+reset.port:server.url.origin},
      stdout:"pipe",stderr:"pipe",stdin:pasted?"pipe":Buffer.from(code+"\n"),timeout:10000});
    async function readPrompts(){
      let log="",answered=false;
      const decoder=new TextDecoder();
      for await(const part of child.stderr){
        log+=decoder.decode(part,{stream:true});
        if(pasted&&!answered&&log.includes("Redirect URL (or code)")){
          const auth=new URL(log.match(/https:\/\/github\.com\/login\/oauth\/authorize\?\S+/)![0]);
          const reply=new URL(auth.searchParams.get("redirect_uri")!);
          const paste=(line:string)=>{
            child.stdin.write(line);
            child.stdin.end();
          };
          reply.searchParams.set("state",auth.searchParams.get("state")!);
          reply.searchParams.set("code",code);
          if(scenario==="blank-paste"){
            paste(" \t\r\n");
          }else if(scenario==="malformed-paste"){
            paste("http://[\n");
          }else if(callbackFailure.includes(scenario)){
            reply.searchParams.delete("code");
            const denied=scenario.endsWith("-denied");
            if(denied){
              reply.searchParams.set("error","access_denied");
              reply.searchParams.set("error_description","Accès refusé");
            }
            if(scenario.startsWith("paste-")){
              paste(reply.href+"\r\n");
            }else{
              reply.hostname="127.0.0.1";
              const result=await fetch(reply);
              assert.equal(result.status,denied?200:400);
              assert.match(await result.text(),denied?/Authorization Failed/:/Missing Authorization Code/);
            }
          }else if(scenario==="split-paste"){
            // Split the encoded authorization code and span several stdin reads.
            const prefix=reply.href.replace("?","?extra="+"x".repeat(12000)+"&");
            const split=prefix.indexOf("%2B")+2;
            assert(split>12000);
            child.stdin.write(prefix.slice(0,split));
            await child.stdin.flush();
            await Bun.sleep(20);
            paste(prefix.slice(split)+"\r\n");
          }else if(scenario==="cr-paste"){
            paste(reply.href+"\r");
          }else if(scenario==="paste-first"){
            // Send a complete answer while the callback listener is idle.
            // A later denial must not override an already submitted grant.
            await Bun.sleep(10);
            child.stdin.write(reply.href+"\n");
            await child.stdin.flush();
            await Bun.sleep(45);
            const late=new URL(reply);
            late.hostname="127.0.0.1";
            late.searchParams.delete("code");
            late.searchParams.set("error","late_denial");
            await fetch(late,{signal:AbortSignal.timeout(1000)}).catch(()=>{});
          }else if(scenario!=="pasted"){
            if(scenario==="closed-input"||scenario==="unterminated"){
              if(scenario==="unterminated"){
                child.stdin.write("unfinished");
                await child.stdin.flush();
              }
              child.stdin.end();
              await Bun.sleep(30);
            }else if(scenario==="partial"){
              child.stdin.write("unfinished");
              await child.stdin.flush();
              await Bun.sleep(30);
            }
            reply.hostname=scenario==="ipv6"?"[::1]":"127.0.0.1";
            const result=await fetch(reply);
            assert.equal(result.status,200);
            assert.match(await result.text(),/Authorization Successful/);
          }else{
            paste(reply.href+"\n");
          }
          answered=true;
        }
      }
      return log+decoder.decode();
    }
    const [status,stdout,stderr]=await Promise.all([child.exited,new Response(child.stdout).text(),readPrompts()]);
    const out=native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
    const link=stderr.match(/https:\/\/github\.com\/login\/oauth\/authorize\?\S+/)?.[0];
    assert(link,stderr);
    const url=new URL(link);
    const callback=url.searchParams.get("redirect_uri")!;
    assert.match(callback,/^http:\/\/localhost:30(?:0\d|10)\/callback$/);
    if(calls.length)assert.equal(redirect,callback);
    assert(url.searchParams.get("state"));
    url.searchParams.delete("state");url.searchParams.delete("redirect_uri");
    const err=stderr.replace(link,url.href);
    assert(![code,access,"demo-secret","old-access"].some(s=>(out+err).includes(s)));
    const after=readFileSync(vault,"utf8");
    if(callbackFailure.includes(scenario)){
      assert.notEqual(status,0);
      assert.deepEqual(calls,[]);
      if(scenario.endsWith("-denied"))assert.match(err,/access_denied - Accès refusé/);
    }
    if(status!==0){
      assert(after===before,"failed sign-in changed the vault");
      return {out,err,status,calls};
    }
    const data=JSON.parse(await decryptVault(after,phrase));
    const profiles=data.config.profiles.github;
    if(renew)assert.deepEqual(profiles,[profile]);
    const grant=data.credentials.github[profiles[0].name];
    assert.equal(grant.accessToken,access);
    return {out,err,status,calls,profiles,grant};
  }
  let count=0,failed=0;
  for(const renew of [false,true])for(scenario of ["cut:200","cut:400","cut:200:chunked","cut:200:user","cut:403:user","cut:200:user:chunked","extra-token-data","extra-user-data","nested","success",...callbackSuccess,...callbackFailure,"absent","moved","denied-after-move","extra-denial-data","expired","conflict","typed-error","numeric-description","denied","bad-token","bad-user","refused","reset","html","empty","zero-token","null-token","zero-user","null-user"]){
    // Socket failures need a raw HTTP server and the injected test transport.
    if(https&&(scenario.startsWith("cut:")||["refused","reset"].includes(scenario)))continue;
    const expected=await run(false,renew);
    if(scenario.startsWith("cut:")){
      assert.match(expected.err,/ECONNRESET/);
      assert.equal(expected.calls.length,scenario.includes(":user")?2:1);
    }
    assert.equal(expected.status===0,["extra-token-data","extra-user-data","nested","success",...callbackSuccess,"absent","moved"].includes(scenario));
    try{assert.deepEqual(await run(true,renew),expected);count++}
    catch(e){failed++;console.error(scenario,renew,e.message.slice(0,900))}
  }
  for(scenario of ["echo-code","echo-access"]){
    const result=await run(true,true);
    assert.notEqual(result.status,0);
    assert.match(result.err,/Invalid JSON response/);
  }
  for(const [renew,named] of [[false,false],[false,true],[true,false]])for(scenario of ["no-login","blank-login","null-login","numeric-login","numeric-email","invalid-login","invalid-email"]){
    const expected=await run(false,renew,named);
    if(scenario.startsWith("invalid-")){
      const succeeds=renew&&scenario==="invalid-email";
      assert.equal(expected.status===0,succeeds);
      if(!succeeds)assert.match(expected.err,/No default value/);
    }
    try{assert.deepEqual(await run(true,renew,named),expected);count++}
    catch(e){failed++;console.error(scenario,renew,named,e.message.slice(0,900))}
  }
  scenario="encoded-error";
  const rejected=await run(true,true);
  assert.notEqual(rejected.status,0);
  assert.match(rejected.err,/Rejected \[redacted\]/);
  assert(!rejected.err.includes(encodeURIComponent(code)));
  assert.equal(failed,0);
  console.log(count+" GitHub CLI sign-in and vault comparisons passed");
}finally{broken.stop();reset.stop(true);server.stop(true);rmSync(home,{recursive:true,force:true})}
