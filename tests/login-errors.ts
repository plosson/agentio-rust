import {tokenVariants} from "./hub-token";
import {interruptedProvider} from "./interrupted-provider";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,mkdirSync,readFileSync,writeFileSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/login-errors-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
let mode="",seen=0,stored="";
const replacements:unknown[]=[];
const polls:number[]=[];
const peers:number[]=[];
const timing:Record<string,[unknown,number]>={
  quoted:["2",0.01], omitted:[undefined,0.01], invalid:["never",0.01],
  negative:[-30,0.01], nil:[null,0.01],
  reconnect:[2,0.03],
  fractional:[1.5,0.04], delayed:[0.05,0.15], throttle:[2,0.08],
  pending:[2,0.03], unknown:[2,0.03], immediate:[0,0.04], decimal:[2,1], approved:[2,0.04], "approved-old":[2,0.04], empty:[2,0.04],
};
const hub=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req,server){
  const path=new URL(req.url).pathname;
  seen++;
  if(mode==="rotate"&&path==="/v1/profiles"){
    assert.equal(req.headers.get("authorization"),"Bearer "+issued);
    writeFileSync(env.AGENTIO_HOME+"/token",stored);
    return Response.json({profiles:[]});
  }
  assert.equal(req.method,"POST");
  assert(!req.headers.has("authorization"));
  if(mode==="pending"||mode==="reconnect")peers.push(server.requestIP(req)!.port);
  const raw=await req.text(),body=JSON.parse(raw);
  assert.equal(raw,JSON.stringify(body));
  if(mode==="redirect"&&!new URL(req.url).search)
    return new Response(null,{status:308,headers:{location:path+"?next=1"}});
  if(path==="/v1/device/token"){
    assert.deepEqual(body,{deviceCode:"fixture"});
    if(Object.hasOwn(timing,mode)){
      polls.push(performance.now());
      if(mode==="empty")return new Response("<html>sign in</html>");
      if(mode.startsWith("approved")){
        if(polls.length===2)return Response.json({status:"pending"});
        return Response.json({status:"approved",token:issued,key:{id:"fixture",name:"test",readOnly:true,allowedProfiles:"*",canManageProfiles:false,...(mode==="approved"?{requestsPerMinute:120}:{})}});
      }
      if(mode==="throttle" && polls.length===2)return Response.json({code:"RATE_LIMITED",error:"slow down"},{status:429});
      if((mode==="pending"||mode==="reconnect") && polls.length<4){
        const close=mode==="reconnect"&&polls.length===2;
        return Response.json({status:"pending"},close?{headers:{connection:"close"}}:{});
      }
      if(mode==="unknown" && polls.length===2)return Response.json({status:"waiting"});
    }
    if(mode==="expired")return Response.json({code:"NOT_FOUND",error:"expired"},{status:404});
    if(mode==="poll-error")return Response.json({code:"PERMISSION_DENIED",error:"rejected",suggestion:"try later"},{status:403});
    return Response.json({status:"denied"});
  }
  assert.equal(path,"/v1/device");
  assert.equal(body.name,"fixture");
  if(Object.hasOwn(timing,mode)){
    const [expiresIn,interval]=timing[mode];
    polls.push(performance.now());
    const raw=JSON.stringify({userCode:"BCDF-2345",deviceCode:"fixture",interval,expiresIn});
    return new Response(mode==="decimal"?raw.replace('"expiresIn":2','"expiresIn":2.0'):raw,
      {status:201,headers:{"content-type":"application/json"}});
  }
  if(mode==="replace"||mode==="rotate"){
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
const issued="agio1."+Buffer.from(JSON.stringify({v:1,url:origin,kid:"fixture"})).toString("base64url")+".demo";
async function run(reference:boolean,args:string[],override=""){
  const command=reference?["bun","../src/index.ts"]:["./target/release/agentio"];
  const child=Bun.spawn([...command,"login",...args,"--no-browser","--name","fixture"],{env:{...env,AGENTIO_TOKEN:override},stdin:"ignore",stdout:"pipe",stderr:"pipe"});
  const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  if(mode.startsWith("approved")){
    assert.equal(status,0,err);
    assert(!out.includes(issued)&&!err.includes(issued));
    const file=env.AGENTIO_HOME+"/token";
    assert.equal(readFileSync(file,"utf8").trim(),issued);
    rmSync(file);
  }else assert.notEqual(status,0);
  assert(!out.includes("deviceCode"));
  if(stored)assert.equal(readFileSync(env.AGENTIO_HOME+"/token","utf8"),stored);
  else assert(!existsSync(env.AGENTIO_HOME+"/token"));
  return {status,out,err};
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
  for(const kind of Object.keys(timing)){
    mode=kind;
    for(const flags of [[],["--json"]]){
      const results=[];
      for(const reference of [true,false]){
        polls.length=peers.length=0;
        const result=await run(reference,[origin,...flags]);
        if(kind==="pending"||kind==="reconnect"){
          assert.equal(peers.length,4);
          // The hub may close a connection between polls. Reconnect once
          // and keep using the new socket for the rest of the login.
          const first=peers[0],last=peers[3];
          assert.equal(first===last,kind==="pending");
          assert.deepEqual(peers,[first,first,last,last]);
        }
        results.push({...result,requests:polls.length});
        if(kind==="throttle")assert(polls[2]-polls[1]>=145,"retry must double the 80 ms poll interval");
        if(kind==="delayed")assert(polls[1]-polls[0]>=135,"do not shorten an already scheduled poll");
      }
      assert.deepEqual(results[1],results[0],kind+" "+JSON.stringify(results));
      count++;
    }
  }
  mkdirSync(env.AGENTIO_HOME,{recursive:true});
  // A concurrent login writes a different key while the CLI discovers hub services.
  // Never nominate that new key for replacement in the already-running command.
  mode="rotate";
  stored=issued.replace(".demo",".new-secret");
  for(const reference of [true,false]){
    writeFileSync(env.AGENTIO_HOME+"/token",issued);
    const result=await run(reference,[origin]);
    assert(!result.err.includes(stored));
    assert.deepEqual(replacements.splice(0),[issued]);
  }
  count++;
  mode="replace";
  // Skip discovery so the old hub is never contacted during replacement.
  env.AGENTIO_SAFE_MODE="1";
  for(const override of ["env-token",issued," \ufeff "]){
    const expected=await run(true,[origin],override);
    assert.deepEqual(await run(false,[origin],override),expected);
    if(override.trim()){
      assert.match(expected.err,/AGENTIO_TOKEN is set/);
      assert.deepEqual(replacements.splice(0),[]);
    }else{
      assert.deepEqual(replacements.splice(0),[stored,stored]);
    }
    count++;
  }
  for(const [url,same] of [
    [origin+"/agent",true],[origin+"/",true],
    [origin+"/agent?next=https://example.invalid",true],[origin+"/#settings",true],
    [origin+"/a b",true],["http://127.0.0.1:1",false],
    ["http://127.0.0.1:1/?next="+origin,false],["http://127.0.0.1:1/#"+origin,false],
  ] as const){
    stored="agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo";
    writeFileSync(env.AGENTIO_HOME+"/token",stored);
    // A replacement may compare origins even when the URL would hide an appended API route.
    if(url.includes("?")||url.includes("#")){
      const result=Bun.spawnSync(["./target/release/agentio","profile","list"],{env});
      assert.notEqual(result.exitCode,0);
      assert.match(result.stderr.toString(),/Invalid hub URL/);
    }
    for(const reference of [true,false]){
      const result=await run(reference,[origin]);
      assert(!result.err.includes(stored));
      assert.deepEqual(replacements.splice(0),[same?stored:undefined]);
    }
    count++;
  }
  for(const variant of tokenVariants(issued)){
    stored=variant;
    writeFileSync(env.AGENTIO_HOME+"/token",stored);
    for(const reference of [true,false]){
      const result=await run(reference,[origin]);
      assert(!result.err.includes(stored));
      assert.deepEqual(replacements.splice(0),[stored]);
    }
    count++;
  }
  stored="malformed";
  writeFileSync(env.AGENTIO_HOME+"/token",stored);
  const old=await run(true,[origin]), next=await run(false,[origin]);
  assert.deepEqual(next,old);
  assert.deepEqual(replacements.splice(0),[undefined,undefined]);
  count++;
  for(const url of ["127.0.0.1:1/ui?next=https://example.invalid","127.0.0.1:1/#https://example.invalid"]){
    assert.deepEqual(await run(false,[url]),await run(true,[url]));
    count++;
  }
  // Even valid approval JSON cannot replace a login until the entire
  // response has arrived. Exercise both ways an HTTP body can end early.
  mode="interrupted";
  stored=issued+"\n";
  writeFileSync(env.AGENTIO_HOME+"/token",stored);
  for(const chunked of [false,true]){
    const calls:string[]=[];
    const broken=await interruptedProvider(async req=>{
      const {pathname,origin}=new URL(req.url);
      calls.push(pathname);
      const body=await req.json();
      assert(!req.headers.has("authorization")&&!body.replaces);
      if(pathname==="/v1/device")return {status:201,complete:true,
        data:{userCode:"BCDF-2345",deviceCode:"fixture",interval:0.01,expiresIn:2}};
      assert.deepEqual(body,{deviceCode:"fixture"});
      const token="agio1."+Buffer.from(JSON.stringify({v:1,url:origin,kid:"new"})).toString("base64url")+".new-secret";
      return {status:200,chunked,data:{status:"approved",token,key:{id:"new",name:"fixture",allowedProfiles:"*"}}};
    });
    try{
      for(const flags of [[],["--json"]]){
        const args=[broken.origin,...flags];
        const expected=await run(true,args);
        assert.deepEqual(await run(false,args),expected);
        assert(!(expected.out+expected.err).includes("new-secret"));
        assert.deepEqual(calls.splice(0),["/v1/device","/v1/device/token","/v1/device","/v1/device/token"]);
        count++;
      }
    }finally{broken.stop()}
  }
  for(const token of ["","malformed",issued]){
    for(const override of ["","env-token"]){
      function logout(reference:boolean){
        const path=env.AGENTIO_HOME+"/token";
        if(token)writeFileSync(path,token);
        else rmSync(path,{force:true});
        const command=reference?["bun","../src/index.ts"]:["./target/release/agentio"];
        const {exitCode,stdout,stderr}=Bun.spawnSync([...command,"logout"],{env:{...env,AGENTIO_TOKEN:override},timeout:5000});
        assert.equal(exitCode,0);
        assert(!existsSync(path));
        return [stdout.toString(),stderr.toString()];
      }
      assert.deepEqual(logout(false),logout(true));
      count++;
    }
  }
  console.log(count+" device login polling, failure, replacement and logout comparisons passed");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
