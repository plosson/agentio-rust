import {https,listener} from "./provider-https";
import {spotifyCli,spotifyPath} from "./spotify-provider";
import {interruptedProvider,refusedOrigin} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,writeFileSync,rmSync} from "node:fs";
import {createHash} from "node:crypto";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
const home=mkdtempSync("/tmp/spotify-auth-"),phrase="temporary spotify fixture passphrase";
const client="client+id",code="demo+code",access="synthetic-access",refresh="synthetic-refresh";
const original={clientId:client,accessToken:"old-access",refreshToken:"old-refresh",userId:"old",displayName:"Old",
  scopes:["old-scope"],authorizedAt:new Date(Date.now()-86400000).toISOString(),expiryDate:1,readOnly:true,extra:"preserved"};
const {readOnly:oldMode,scopes:oldScopes,...legacy}=original;
let scenario="",calls:any[]=[],count=0;
const provider=Bun.serve({...listener,async fetch(req){
  const path=spotifyPath(req);
  if(path.startsWith("/v1/profiles")){
    assert.equal(req.headers.get("authorization"),"Bearer "+token);
    if(path==="/v1/profiles")return Response.json({canManageProfiles:scenario!=="remote-reader",
      profiles:[{service:"spotify",name:"demo",readOnly:true,hasCredentials:true}]});
    if(path.endsWith("/credentials")){
      assert.equal(req.method,"POST");
      assert.equal(new URL(req.url).search,"?refresh=false");
      assert.equal(req.headers.get("x-agentio-command"),"profile reauth");
      if(scenario==="remote-unavailable")return Response.json({code:"NOT_FOUND",error:"Provider unavailable",suggestion:"Check hub"},{status:404});
      if(scenario==="remote-empty")return Response.json({code:"NOT_FOUND",error:"No credentials stored for spotify/demo"},{status:404});
      if(scenario==="remote-denied")return Response.json({code:"PERMISSION_DENIED",error:"Access refused"},{status:403});
      const {refreshToken,...credentials}=scenario==="remote-legacy"?legacy:original;
      return Response.json({service:"spotify",name:"demo",readOnly:true,credentials});
    }
    assert.equal(req.method,"PUT");
    assert.equal(path,"/v1/profiles/spotify/demo");
    const payload=await req.json();
    assert.equal(payload.replaceOnly,true);
    assert.equal(payload.readOnly,undefined);
    written=payload.credentials;
    if(scenario==="remote-deleted")return Response.json({code:"PROFILE_NOT_FOUND",error:'Profile "demo" no longer exists for spotify',suggestion:"Add it again with: agentio spotify profile add"},{status:404});
    return Response.json({service:"spotify",name:"demo"});
  }
  if(path==="/token"&&scenario==="moved"&&!new URL(req.url).search){
    assert.equal(req.method,"POST");
    return new Response(null,{status:307,headers:{location:new URL(req.url).pathname+"?moved=1"}});
  }
  if(path==="/token"){
    if(scenario==="local-deleted")writeFileSync(vault,empty);
    if(scenario==="local-edit")writeFileSync(vault,edited);
    const fields=Object.fromEntries(new URLSearchParams(await req.text()));
    const verifier=fields.code_verifier;
    delete fields.code_verifier;
    calls.push({path,method:req.method,fields,accept:req.headers.get("accept"),challenge:verifier?createHash("sha256").update(verifier).digest("base64url"):undefined});
    if(verifier)assert.match(verifier,/^[\w-]{86}$/);
    if(scenario==="malformed-token")return new Response(JSON.stringify({access_token:access,refresh_token:refresh}).slice(0,-1));
    if(scenario==="large-truncated")return new Response(JSON.stringify({access_token:access,refresh_token:refresh,extra:"x".repeat(1024*1024)}).slice(0,-1));
    if(scenario==="large-grant")return Response.json({extra:"x".repeat(1024*1024),access_token:access,refresh_token:refresh,expires_in:3600});
    if(scenario==="overflow")return new Response('{"metadata":1e400,'+JSON.stringify({access_token:access,refresh_token:refresh,expires_in:3600}).slice(1));
    if(scenario==="deep-scope")return new Response(JSON.stringify({access_token:access,refresh_token:refresh}).slice(0,-1)+',"scope":'+"[".repeat(540)+"0"+"]".repeat(540)+"}");
    if(scenario.startsWith("nested-")){
      const depth=scenario==="nested-limit"?512:200;
      const fields=scenario==="nested-invalid"?{error:"invalid_grant"}:{access_token:access,refresh_token:refresh,expires_in:3600};
      const metadata="[".repeat(depth)+"null"+"]".repeat(depth);
      return new Response(JSON.stringify(fields).slice(0,-1)+',"extra":'+metadata+'}',{status:scenario==="nested-invalid"?400:200});
    }
    if(scenario==="null-token")return Response.json(null);
    if(scenario==="null-error")return Response.json(null,{status:400});
    if(scenario==="no-grant")return Response.json({});
    if(scenario==="empty-refresh"||scenario==="null-refresh")return Response.json({access_token:access,expires_in:3600,refresh_token:scenario==="empty-refresh"?"":null});
    if(scenario==="numeric-refresh")return Response.json({access_token:access,expires_in:3600,refresh_token:123});
    if(scenario.startsWith("scope-")&&scenario!=="scope-separator"){
      const scope={"scope-list":["read","write"],"scope-object":{},"scope-zero":0,"scope-false":false,"scope-null":null}[scenario];
      return Response.json({access_token:access,refresh_token:refresh,expires_in:3600,scope});
    }
    if(scenario==="invalid"||scenario==="retry-invalid")return Response.json({error:"invalid_grant"},{status:400});
    if(scenario==="bad"||scenario==="retry-bad")return Response.json({error:"invalid_client",error_description:"Denied"},{status:400});
    if(scenario==="echo"){
      const echoed=new URLSearchParams({...fields,code_verifier:verifier}).toString();
      return Response.json({error:"failed",error_description:echoed},{status:400});
    }
    if(scenario==="structured")return Response.json({error:{message:"Rejected"}},{status:403});
    if(scenario==="array")return Response.json({error:"failed",error_description:["Denied",429]},{status:429});
    if(scenario==="number")return Response.json({error:503},{status:503});
    if(scenario==="success-error")return Response.json({error:{message:"Rejected"}});
    if(scenario==="grant-array")return Response.json({error_description:["INVALID_GRANT"]},{status:400});
    if(scenario==="bom-error")return new Response('\ufeff{"error":"invalid_grant"}',{status:400});
    if(scenario==="bom")return new Response("\ufeff"+JSON.stringify({access_token:access,expires_in:3600,token_type:"Bearer",refresh_token:refresh,scope:"user-read-private  playlist-read-private"}));
    if(scenario==="plain")return new Response("Temporarily unavailable",{status:503});
    return Response.json({access_token:access,expires_in:scenario==="short"?"600.5":scenario==="omitted"?undefined:3600,token_type:"Bearer",
      ...scenario==="omit"?{}:{refresh_token:refresh},
      ...scenario==="no-scope"||scenario==="omit"||scenario.endsWith("legacy")?{}:
        {scope:scenario==="spaces"?"  ":scenario==="scope-separator"?"read\tcustom  playlist-read-private":"user-read-private  playlist-read-private"}});
  }
  assert.equal(path,"/me");
  const rejected=scenario.startsWith("retry-")&&!calls.length;
  assert.equal(req.headers.get("authorization"),"Bearer "+(rejected?"old-access":access));
  calls.push({path,method:req.method});
  if(rejected||scenario==="retry-fails"||(scenario==="rotate"&&calls.length===2))return Response.json({error:{status:401,message:"Token rejected"}},{status:401});
  if(scenario==="forbidden")return Response.json({error:{status:403,message:"Workspace denied"}},{status:403});
  if(scenario.endsWith("missing-identity"))return Response.json({});
  if(scenario==="null-id")return Response.json({id:null});
  if(scenario==="number-id")return Response.json({id:42});
  if(scenario.startsWith("identity:")){
    const large="x".repeat(32*1024*1024);
    const data={id:"owner",display_name:"Demo",uri:large};
    if(scenario==="identity:truncated")return new Response(JSON.stringify(data).slice(0,-1),{headers:{"content-type":"application/json"}});
    return Response.json(scenario==="identity:uri"?data:{id:"owner",display_name:"Demo",external_urls:{spotify:large}});
  }
  if(scenario==="split-link")return Response.json({id:"owner",display_name:"Demo",uri:"spotify:user:\ud800",external_urls:{spotify:"https://site.test/\udfff"}});
  if(scenario==="only-name")return Response.json({display_name:"New account"});
  if(scenario==="bad-label")return Response.json({id:"owner",display_name:{toString:null}});
  if(scenario==="bad-owner")return Response.json({id:["owner",{toString:false}],display_name:"Demo"});
  if(scenario==="numeric-name")return Response.json({id:"owner",display_name:42});
  return Response.json({id:"owner",display_name:scenario==="no-scope"?null:"Demo"});
}});
const reset=Bun.listen({hostname:"127.0.0.1",port:0,socket:{data(socket){socket.end()}}});
const broken=await interruptedProvider(async req=>{
  const path=new URL(req.url).pathname;
  assert.equal(path,"/token");
  const fields=Object.fromEntries(new URLSearchParams(await req.text()));
  const verifier=fields.code_verifier;
  delete fields.code_verifier;
  calls.push({path,method:req.method,fields,accept:req.headers.get("accept"),challenge:verifier?createHash("sha256").update(verifier).digest("base64url"):undefined});
  const status=Number(scenario.split(":")[1]);
  return {status,data:status===200?{access_token:access,refresh_token:refresh,expires_in:3600}:{error:"invalid_grant"},chunked:scenario.endsWith(":chunked")};
});
let written:any;
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:provider.url.origin,kid:"fixture"})).toString("base64url")+".demo";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",
  NODE_ENV:"test",SPOTIFY_AUTH_FIXTURE:provider.url.origin};
const binary="./target/release/agentio";
assert.equal(Bun.spawnSync([binary,"vault","init","--no-migrate"],{env}).exitCode,0);
const vault=readFileSync(home+"/vault.path","utf8").trim();
const seeded=await encryptVault(JSON.stringify({version:1,config:{profiles:{spotify:[{name:"demo",readOnly:true,description:"saved"}]}},
  credentials:{spotify:{demo:original}}}),phrase);
async function seed(credentials:any){
  return encryptVault(JSON.stringify({version:1,config:{profiles:{spotify:[{name:"demo"}]}},
    credentials:{spotify:{demo:credentials}}}),phrase);
}
const imported=await seed(legacy);
let importedMode="";
const importedIds=await seed({...original,clientId:42,refreshToken:123});
const unexpired=await seed({...original,expiryDate:Date.now()+86400000});
const empty=readFileSync(vault,"utf8");
const edited=await encryptVault(JSON.stringify({version:1,config:{profiles:{spotify:[{name:"demo",readOnly:true,description:"changed"}]}},
  credentials:{spotify:{demo:original}}}),phrase);
const setup=["spotify","profile","add","--no-browser"];
const renew=["profile","reauth","spotify","demo","--no-browser"];
const browserAdd=["spotify","profile","add"];
const browserRenew=["profile","reauth","spotify","demo"];
const opened=home+"/opened";
writeFileSync(home+"/xdg-open",'#!/bin/sh\nprintf "%s" "$1" > "$HOME/opened"\n',{mode:0o700});
const check=["status","--json"];
const account=["spotify","account","--json"];
let accountSeed="";
async function run(rust:boolean,args:string[],input:string){
  calls=[];
  written=null;
  const remote=scenario.startsWith("remote-");
  const browser=args===browserAdd||args===browserRenew;
  rmSync(opened,{force:true});
  const before=scenario==="imported-mode"?importedMode:scenario==="imported-ids"?importedIds:
    accountSeed?accountSeed:scenario==="rotate"?seeded:args===check?unexpired:
    scenario==="legacy"?imported:args===account||args===renew||args===browserRenew?seeded:empty;
  writeFileSync(vault,before);
  const cmd=spotifyCli(rust,args);
  const start=Date.now();
  const endpoint=scenario.startsWith("cut:")?broken.origin:scenario==="refused"?refusedOrigin:scenario==="reset"?"http://127.0.0.1:"+reset.port:provider.url.origin;
  const child=Bun.spawn(cmd,{env:{...env,PATH:home+":"+env.PATH,SPOTIFY_AUTH_FIXTURE:endpoint,AGENTIO_TOKEN:remote?token:"",SPOTIFY_ARGS:JSON.stringify(args)},stdout:"pipe",stderr:"pipe",
    stdin:browser||scenario==="callback"||args===setup?"pipe":input?Buffer.from(input):"ignore",timeout:14000});
  let err="",answered=false,identified=false;
  const stderr=(async()=>{
    for await(const part of child.stderr){
      err+=new TextDecoder().decode(part);
      if((args===setup||args===browserAdd)&&!identified&&err.includes("? Client ID: ")){
        identified=true;
        child.stdin.write(client+"\n");child.stdin.flush();
      }
      if(args===setup&&!answered&&err.includes("(or just the code): ")){
        answered=true;
        child.stdin.write(code+"\n");child.stdin.end();
      }
      if((browser||scenario==="callback")&&!answered&&err.includes("Redirect URL (or code)")){
        answered=true;
        const address=err.match(/https:\/\/accounts\.spotify\.com\/authorize\?\S+/)![0];
        if(browser){
          for(let i=0;i<200&&(!existsSync(opened)||!readFileSync(opened,"utf8"));i++)await Bun.sleep(5);
          assert.equal(readFileSync(opened,"utf8"),address);
        }
        const params=new URL(address).searchParams;
        const url=new URL(params.get("redirect_uri")!);
        assert.equal(url.href,"http://127.0.0.1:3010/callback");
        url.searchParams.set("state",params.get("state")!);
        if(scenario==="browser-denied"){
          url.searchParams.set("error","access_denied");
          url.searchParams.set("error_description","User declined");
        }else if(scenario!=="browser-empty")url.searchParams.set("code",code);
        if(scenario==="browser-eof"){
          // A pipe closed mid-line must not win the race with a real callback.
          child.stdin.write("unfinished");
          await child.stdin.end();
          await Bun.sleep(100);
          assert.deepEqual(calls,[],"partial input triggered an exchange");
        }
        const page=await fetch(url);
        assert.equal(page.status,scenario==="browser-empty"?400:200);
        assert.match(page.headers.get("content-type")!,/^text\/html/);
        const title=scenario==="browser-denied"?"Authorization Failed":
          scenario==="browser-empty"?"Missing Authorization Code":"Authorization Successful!";
        assert((await page.text()).includes("<h1>"+title+"</h1>"));
      }
    }
  })();
  const [status,stdout]=await Promise.all([child.exited,new Response(child.stdout).text(),stderr]);
  assert(status!==143&&status!==137,"timeout");
  if(browser){
    assert(answered,err);
    assert.deepEqual(calls.map(c=>c.path),["browser-ok","browser-eof"].includes(scenario)?["/token","/me"]:[]);
  }else assert(!existsSync(opened));
  const out=rust&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
  assert(out!==undefined);
  assert(![access,refresh,"old-refresh","old-access",code].some(v=>(out+err).includes(v)));
  const address=err.match(/https:\/\/accounts\.spotify\.com\/authorize\?\S+/)?.[0];
  if(address){
    const params=new URL(address).searchParams;
    assert.equal(params.get("client_id"),scenario==="imported-ids"?"42":client);
    if(scenario==="imported-mode")assert(!params.get("scope")!.includes("user-library-modify"));
    assert.equal(params.get("redirect_uri"),"http://127.0.0.1:3010/callback");
    assert.equal(params.get("code_challenge_method"),"S256");
    assert.match(params.get("state")!,/^[a-f0-9]{32}$/);
    if(calls.length){
      assert.equal(calls[0].challenge,params.get("code_challenge"));
      assert.equal(calls[0].fields.code,code);
      delete calls[0].challenge;
    }
    for(const k of ["code_challenge","state"])params.set(k,"dynamic");
    err=err.replace(address,params.toString());
  }
  const after=readFileSync(vault,"utf8");
  if(accountSeed){
    assert.equal(after,before,"account read changed the stored credentials");
    assert.deepEqual(calls.map(c=>c.path),["/me"]);
    return {status,out,err,calls};
  }
  if(scenario==="local-deleted")assert(after===empty,"profile was recreated");
  else if(status!==0||remote)assert.equal(after===before,true,"unexpected local vault change");
  if(remote){
    assert.equal(!!written,["remote-success","remote-deleted","remote-legacy","remote-missing-identity"].includes(scenario));
    if(written){
      assert.equal(written.refreshToken,refresh);
      assert.equal(written.extra,"preserved");
      assert.equal(written.readOnly,scenario==="remote-legacy"?undefined:true);
      delete written.expiryDate;
      delete written.authorizedAt;
    }
    return {status,out,err,calls,written};
  }
  const data=JSON.parse(await decryptVault(after,phrase));
  const saved=data.credentials.spotify??{};
  if(args===check&&["retry-invalid","retry-bad"].includes(scenario)){
    assert.equal(after===before,true,"failed refresh changed stored grant");
    assert.deepEqual(calls.map(c=>c.path),["/me","/token"]);
    assert.equal(JSON.parse(out).services.spotify[0].status,"invalid");
  }else if(!status){
    if(scenario==="local-edit")assert.equal(data.config.profiles.spotify[0].description,"changed");
    const c=saved.demo??saved.owner;
    assert.equal(c.accessToken,access);
    assert.equal(c.refreshToken,["omit","null-refresh"].includes(scenario)?"old-refresh":scenario==="empty-refresh"?"":scenario==="numeric-refresh"?123:refresh);
    const lifetime=scenario==="short"?600500:3600000;
    if(scenario==="omitted")assert.equal(c.expiryDate,null);
    else assert(c.expiryDate>=start+lifetime&&c.expiryDate<=Date.now()+lifetime);
    delete c.expiryDate;
    if(args===check) {
      if(scenario==="rotate"){
        assert.deepEqual(calls.map(c=>c.path),["/token","/me","/token","/me"]);
        assert.equal(calls[0].fields.refresh_token,"old-refresh");
        assert.equal(calls[2].fields.refresh_token,refresh);
      }else assert.deepEqual(calls.map(c=>c.path),["/me","/token","/me"]);
      assert.equal(JSON.parse(out).services.spotify[0].status,scenario==="retry-fails"?"invalid":"ok");
    }
    if(args===account||args===check)assert.equal(c.authorizedAt,original.authorizedAt);
    else assert(Date.parse(c.authorizedAt)>=start);
    delete c.authorizedAt;
  }
  return {status,out:out.replace(/Sign-in expires: .*/,"Sign-in expires: <time>"),err,calls,profiles:data.config.profiles.spotify,saved};
}
async function compare(args:string[],mode:string,ok:boolean,input=code+"\n"){
  // Raw TCP failures use the injected listener in the original suite.
  if(https&&(mode.startsWith("cut:")||mode==="refused"||mode==="reset"))return;
  scenario=mode;
  const expected=await run(false,args,input),actual=await run(true,args,input);
  if(mode.startsWith("cut:")){
    assert.equal(expected.calls.length,1);
    assert.match(args===account?expected.out:expected.err,/ECONNRESET/);
  }
  assert.equal(expected.status===0,ok,mode+" "+expected.err);
  assert.deepEqual(actual,expected);
  count++;
}
try{
  for(const args of [browserAdd,browserRenew]){
    await compare(args,"browser-eof",true);
    for(const mode of ["browser-ok","browser-denied","browser-empty"]){
      await compare(args,mode,mode==="browser-ok");
    }
  }
  for(const readOnly of ["true","false",1]){
    importedMode=await seed({...original,readOnly});
    await compare(renew,"imported-mode",true);
  }
  await compare(renew,"imported-ids",true);
  await compare(account,"imported-ids",true,"");
  // Oversized malformed replies have a size diagnostic in Rust. Both
  // clients must reject the identity without saving or retrying the grant.
  scenario="identity:truncated";
  for(const rust of [false,true]){
    const rejected=await run(rust,renew,code+"\n");
    assert.notEqual(rejected.status,0);
    assert.deepEqual(rejected.calls.map(c=>c.path),["/token","/me"]);
  }
  for(const mode of ["identity:uri","identity:link"]){
    await compare([...setup,"--client-id",client,"--read-only"],mode,true);
    await compare(renew,mode,true);
  }
  for(const mode of ["split-link","large-grant","nested-limit","overflow","nested-success","nested-invalid"]){
    await compare([...setup,"--client-id",client,"--read-only"],mode,mode!=="nested-invalid");
    await compare(renew,mode,mode!=="nested-invalid");
    await compare(account,mode,mode!=="nested-invalid","");
  }
  // Unreadable grant fields and truncated JSON still fail. The runner verifies
  // that a failed exchange neither prints either token nor changes the vault.
  scenario="large-truncated";
  const truncated=await run(true,renew,code+"\n");
  assert.notEqual(truncated.status,0);
  assert.deepEqual(truncated.calls.map(c=>c.path),["/token"]);
  for(const mode of ["deep-scope","malformed-token"]){
    scenario=mode;
    const failure=await run(true,renew,code+"\n");
    assert.notEqual(failure.status,0);
    assert.match(failure.err,/Invalid JSON response/);
  }
  accountSeed=await seed({...legacy,accessToken:access,expiryDate:Date.now()+86400000,scopes:["read",[{toString:null}]]});
  await compare(["spotify","account"],"stored-scopes",false,"");
  await compare(account,"stored-scopes",true,"");
  for(const scopes of [undefined,null,"read write",{},["read",null,false,123,["a","b"],{}],["a\0d800","b\0!",{"\0dfff":"\0d800"}]]){
    accountSeed=await seed({...legacy,accessToken:access,expiryDate:Date.now()+86400000,scopes});
    const mode=Array.isArray(scopes)&&scopes[0]==="a\0d800"?"split-link":"stored-scopes";
    await compare(["spotify","account"],mode,Array.isArray(scopes),"");
    await compare(account,mode,true,"");
    await compare(["spotify","account","--uris-only"],mode,true,"");
  }
  accountSeed="";
  const add=[...setup,"--client-id",client,"--read-only"];
  for(const mode of ["cut:200","cut:400","cut:200:chunked"]){
    for(const args of [add,renew,account])await compare(args,mode,false,args===account?"":code+"\n");
  }
  await compare(add,"bad-label",false);
  await compare(add,"bad-owner",false);
  await compare(renew,"bad-label",false);
  for(const mode of ["missing-identity","null-id","number-id","only-name"]){
    await compare(add,mode,false);
    await compare([...add,"--profile","demo"],mode,true);
  }
  for(const mode of ["null-token","null-error","scope-list","scope-object","scope-false","scope-zero","scope-null","empty-refresh","null-refresh"]){
    for(const args of [add,renew])await compare(args,mode,mode==="scope-null");
    const rotates=["scope-null","scope-false","scope-zero","empty-refresh","null-refresh"].includes(mode);
    await compare(account,mode,rotates,"");
  }
  for(const args of [add,renew])await compare(args,"no-grant",false);
  for(const args of [add,renew,account])await compare(args,"numeric-refresh",true,args===account?"":code+"\n");
  // Check Rust independently when a provider echoes the submitted form.
  scenario="echo";
  const failed=await run(true,renew,code+"\n");
  assert.notEqual(failed.status,0);
  assert.match(failed.err,/code=\[redacted\]/);
  assert.match(failed.err,/code_verifier=\[redacted\]/);
  assert(!failed.err.includes(encodeURIComponent(code)));
  for(const mode of ["bom-error","structured","array","number","success-error","grant-array"]){
    for(const args of [renew,account])await compare(args,mode,false,args===renew?code+"\n":"");
  }
  for(const mode of ["retry-ok","retry-fails","retry-invalid","retry-bad","rotate"])await compare(check,mode,true,"");
  await compare(account,"moved",true,"");
  for(const mode of ["moved","bom","legacy","remote-legacy","spaces","scope-separator","short","omitted"])await compare(renew,mode,true);
  for(const mode of ["success","reader","denied","empty","deleted","unavailable"]){
    await compare(renew,"remote-"+mode,mode==="success");
  }
  await compare(setup,"ok",true);
  for(const mode of ["ok","no-scope","invalid","bad","plain","forbidden","omit","refused","reset"]){
    for(const args of [add,renew])await compare(args,mode,["ok","no-scope"].includes(mode));
  }
  for(const mode of ["missing-identity","remote-missing-identity","only-name","numeric-name"])await compare(renew,mode,true);
  await compare([...add,"--profile","demo"],"numeric-name",true);
  await compare(renew,"callback",true);
  await compare(renew,"local-deleted",false);
  await compare(renew,"local-edit",true);
  for(const mode of ["ok","omit","no-scope","invalid","bad","plain","refused","reset"])await compare(account,mode,["ok","omit","no-scope"].includes(mode),"");
  const busy=Bun.serve({hostname:"127.0.0.1",port:3010,fetch(){return new Response(null,{status:500})}});
  try{await compare(renew,"busy",false);await compare(add,"busy",true)}finally{busy.stop(true)}
  console.log("Matched",count,"Spotify setup, callback, renewal, refresh rotation and failure cases");
}finally{broken.stop();reset.stop(true);provider.stop(true);rmSync(home,{recursive:true,force:true})}
