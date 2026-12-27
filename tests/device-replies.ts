import {strict as assert} from "node:assert";
import {existsSync,mkdirSync,mkdtempSync,readFileSync,readdirSync,rmSync,statSync,writeFileSync} from "node:fs";
import {nestedJson} from "./nested-json";
import {tokenVariants} from "./hub-token";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/device-replies-"),config=home+"/config",file=config+"/token";
mkdirSync(config);
let stage="",extra="",calls:string[]=[],issued="",failures=0,count=0;
const hub=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=new URL(req.url).pathname;
  calls.push(path);
  const input=await req.json();
  assert.equal(req.method,"POST");
  assert(!req.headers.has("authorization"));
  const append=(data:object)=>JSON.stringify(data).slice(0,-1)+',"other":'+extra+'}';
  if(path==="/v1/device"){
    assert.deepEqual(input,{name:"fixture",nameIsDefault:false,scopes:["profiles:read"]});
    const start={userCode:"BCDF-2345",deviceCode:"private-device",interval:0.01,expiresIn:5,scopes:input.scopes};
    if(stage==="start")return new Response(append(start));
    if(stage==="bad-start")return new Response(append(start)+"!");
    return Response.json(start);
  }
  assert.equal(path,"/v1/device/token");
  assert.deepEqual(input,{deviceCode:"private-device"});
  if(stage==="pending"&&calls.length===2)return new Response(append({status:"pending"}));
  if(stage==="denied")return new Response(append({status:"denied"}));
  const key={name:"fixture",id:"demo",readOnly:true,allowedProfiles:["secrets/test"],canManageProfiles:false,requestsPerMinute:120};
  const approval={status:"approved",token:issued,key};
  if(stage==="approval")return new Response(append(approval));
  if(stage==="bad-approval")return new Response(append(approval)+"{}");
  if(stage==="key")return new Response(JSON.stringify(approval).replace(JSON.stringify(key),append(key)));
  return Response.json(approval);
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:hub.url.origin,kid:"demo"})).toString("base64url")+".private-fixture";
const previous="previous-login";
async function run(reference:boolean,json:boolean){
  rmSync(file,{recursive:true,force:true});
  if(stage==="directory")mkdirSync(file);
  else writeFileSync(file,previous);
  calls=[];
  const child=Bun.spawn([...(reference?["bun","../src/index.ts"]:["./target/release/agentio"]),
    "login",hub.url.origin,"--name","fixture","--no-browser","--scope","profiles:read",...json?["--json"]:[]],
    {env:{...process.env,HOME:home,AGENTIO_HOME:config,AGENTIO_SAFE_MODE:"1",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_TOKEN:"",NODE_ENV:"test"},
      stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  for(const value of ["private-device","private-fixture",previous])assert(!(out+err).includes(value));
  assert.deepEqual(readdirSync(config),["token"]);
  const saved=statSync(file).isDirectory()?"directory":readFileSync(file,"utf8")===issued+"\n"?"issued":readFileSync(file,"utf8")===previous?"previous":"unexpected";
  if(saved==="issued")assert.equal(statSync(file).mode&0o777,0o600);
  // The random suffix differs on every attempt. Keep the operation, both
  // paths and the exit code in the comparison.
  const normalize=(text:string)=>text.replace(/token\.tmp-[a-zA-Z0-9]{12}'/g,"token.tmp-RANDOM'");
  return {code,out:normalize(out),err:normalize(err),calls,saved};
}
async function check(){
  for(const json of [false,true]){
    const expected=await run(true,json),actual=await run(false,json);
    const failed=["bad-start","bad-approval","denied","directory"].includes(stage);
    assert.equal(expected.code===0,!failed);
    assert.equal(expected.saved,stage==="directory"?"directory":failed?"previous":"issued");
    assert.equal(expected.calls.length,stage==="bad-start"?1:stage==="pending"?3:2);
    try{assert.deepEqual(actual,expected)}
    catch(e){failures++;console.error(stage,json,(e as Error).message.slice(0,800))}
    count++;
  }
}
try{
  issued=token;
  for(extra of [nestedJson,'"\\ud800"', "[".repeat(540)+"0"+"]".repeat(540)]){
    for(stage of ["start","pending","denied","approval","key"])await check();
  }
  for(stage of ["bad-start","bad-approval","directory"])await check();
  stage="token";
  for(issued of tokenVariants(token))await check();
  assert.equal(failures,0);
  console.log(count+" device reply, approval, storage and token compatibility comparisons passed");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
