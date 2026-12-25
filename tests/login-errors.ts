import assert from "node:assert/strict";
import {existsSync,mkdtempSync,mkdirSync,readFileSync,writeFileSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/login-errors-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
let mode="",seen=0,stored="";
const replacements:unknown[]=[];
const hub=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=new URL(req.url).pathname;
  seen++;
  assert.equal(req.method,"POST");
  assert(!req.headers.has("authorization"));
  const raw=await req.text(),body=JSON.parse(raw);
  assert.equal(raw,JSON.stringify(body));
  if(mode==="redirect"&&!new URL(req.url).search)
    return new Response(null,{status:308,headers:{location:path+"?next=1"}});
  if(path==="/v1/device/token"){
    assert.deepEqual(body,{deviceCode:"fixture"});
    if(mode==="expired")return Response.json({code:"NOT_FOUND",error:"expired"},{status:404});
    if(mode==="poll-error")return Response.json({code:"PERMISSION_DENIED",error:"rejected",suggestion:"try later"},{status:403});
    return Response.json({status:"denied"});
  }
  assert.equal(path,"/v1/device");
  assert.equal(body.name,"fixture");
  if(mode==="replace"){
    replacements.push(body.replaces);
    return Response.json({code:"PERMISSION_DENIED",error:"Cancelled"},{status:403});
  }
  if(mode==="html")return new Response("<html>sign in</html>");
  if(mode==="missing")return new Response("",{status:404});
  if(mode==="auth")return new Response("",{status:401});
  if(mode==="typed")return Response.json({code:"INVALID_PARAMS",error:"name declined",suggestion:"choose another"},{status:400});
  if(mode==="limit")return Response.json({code:"RATE_LIMITED",error:"slow down"},{status:429});
  if(mode==="locked")return Response.json({code:"VAULT_LOCKED",error:"locked"},{status:423});
  return Response.json({userCode:"BCDF-2345",deviceCode:"fixture",interval:1,expiresIn:15,
    ...(mode==="old"?{}:{scopes:body.scopes})},{status:201});
}});
const origin=hub.url.origin;
async function run(reference:boolean,args:string[]){
  const command=reference?["bun","../src/index.ts"]:["./target/release/agentio"];
  const child=Bun.spawn([...command,"login",...args,"--no-browser","--name","fixture"],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe"});
  const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert.notEqual(status,0);
  assert(!out.includes("deviceCode"));
  if(stored)assert.equal(readFileSync(env.AGENTIO_HOME+"/token","utf8"),stored);
  else assert(!existsSync(env.AGENTIO_HOME+"/token"));
  return {status,out:args.includes("--json")?out.trim().split("\n").map(v=>JSON.parse(v)):out,err};
}
let count=0;
try{
  for(const kind of ["unknown","too-many","invalid-url","scheme","html","auth","missing","typed","locked","limit","old","redirect","denied","expired","poll-error"]){
    mode=kind;
    const url=kind==="invalid-url"?"http://[":kind==="scheme"?"ftp://example.invalid":origin+"/ui";
    const scopes=kind==="unknown"?["bad","another","bad"]:kind==="too-many"?Array(17).fill("profiles:read"):["profiles:read"];
    for(const flags of [[],["--json"]]){
      seen=0;
      const args=[url,...scopes.flatMap(scope=>["--scope",scope]),...flags];
      const [expected,actual]=await Promise.all([run(true,args),run(false,args)]);
      assert.deepEqual(actual,expected,kind+" "+JSON.stringify({actual,expected}));
      assert.equal(seen,["unknown","too-many","invalid-url","scheme"].includes(kind)?0:kind==="redirect"?8:["denied","expired","poll-error"].includes(kind)?4:2);
      count++;
    }
  }
  mode="replace";
  mkdirSync(env.AGENTIO_HOME,{recursive:true});
  // Skip discovery so the old hub is never contacted during replacement.
  env.AGENTIO_SAFE_MODE="1";
  for(const [url,same] of [[origin+"/agent",true],[origin+"/",true],["http://127.0.0.1:1",false]] as const){
    stored="agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo";
    writeFileSync(env.AGENTIO_HOME+"/token",stored);
    for(const reference of [true,false]){
      const result=await run(reference,[origin]);
      assert(!result.err.includes(stored));
      assert.deepEqual(replacements.splice(0),[same?stored:undefined]);
    }
    count++;
  }
  console.log(count+" device login failure and replacement comparisons passed");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
