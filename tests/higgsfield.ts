import {profileDaemons,clientEnv,type RemoteProfile} from "./profile-daemons";
let remote:RemoteProfile|undefined,restricted=false;
import {nestedJson,nestedMetadata} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,readdirSync,rmSync,statSync,writeFileSync,mkdirSync} from "node:fs";
import {createHash} from "node:crypto";
import {https,listener,providerCli} from "./provider-https";
const home=mkdtempSync("/tmp/hf-"),key="fixture:syntheticSecret",dest=home+"/download";
const calls:any[]=[];
let mode="",count=0,id="",ticket=0,poll=0,submission=0;
const ids:string[]=[];
async function capture(req:Request){
  const u=new URL(req.url),path=u.pathname.replace(/^\/moved/,"");
  const raw=await req.text(),storage=path.startsWith("/storage/");
  const auth=req.headers.get("authorization");
  assert.equal(auth,storage?null:"Key "+key);
  const once=req.headers.get("idempotency-key");
  if(once)ids.push(once);
  calls.push([req.method,u.pathname+u.search,!!once,req.headers.get("content-type"),req.headers.get("x-upload"),raw&&!storage?JSON.parse(raw):raw]);
  return {u,path,storage};
}
const broken=await interruptedProvider(async req=>{
  const {path}=await capture(req);
  const [,phase,code,framing]=mode.split("-");
  if(phase==="storage"){
    if(path.endsWith("/status"))return {status:200,complete:true,data:{
      request_id:"job",status:"completed",images:["first","second","third"].map(name=>({url:broken.origin+"/storage/"+name+".png"}))
    }};
    return {status:200,data:new Response(path),complete:path.endsWith("first.png"),chunked:framing==="chunked"&&path.endsWith("second.png")};
  }
  const submit=path==="/demo/model";
  if(submit)submission++;
  if(phase==="poll"&&submit)return {status:200,data:{request_id:id,status:"queued"},complete:true};
  if(phase==="retry"&&submission===1)return {status:429,data:{detail:"busy"},complete:true};
  return {status:Number(code),data:{request_id:id,status:"completed",detail:"partial",usd:0.25},chunked:framing==="chunked"};
});
const server=Bun.serve({...listener,async fetch(req){
  const {u,path,storage}=await capture(req);
  const json=(data:any,status=200)=>Response.json(data,{status,headers:{"retry-after":"0"}});
  if(mode.startsWith("apiMove")&&!storage&&!u.pathname.startsWith("/moved/")){
    return new Response(null,{status:Number(mode.slice(7)),headers:{location:"/moved"+path}});
  }
  if(storage){
    if(mode.startsWith("putMove")&&!u.pathname.startsWith("/moved/")){
      return new Response(null,{status:Number(mode.slice(7)),headers:{location:"/moved"+path}});
    }
    if(mode==="secondFailed"&&path.endsWith("clip.mp4"))return new Response(null,{status:404});
    if(mode==="noContent")return new Response(null,{status:204});
    if(mode==="chain"&&Number(u.searchParams.get("n"))<23){
      return new Response(null,{status:307,headers:{location:"?n="+(Number(u.searchParams.get("n"))+1)}});
    }
    if(req.method==="PUT")return new Response(null,{status:mode==="putFailed"?403:200});
    if(mode==="redirect"&&!path.endsWith("final"))return new Response(null,{status:302,headers:{location:path+"/final"}});
    return new Response("bytes:"+path,{status:mode==="getFailed"?404:200});
  }
  if(mode==="bom")return new Response("\ufeff"+JSON.stringify({usd:0.25}));
  if(Number(mode)){
    const status=Number(mode);
    if(status===502)return new Response("<html>",{status});
    return json({detail:status===422?[{loc:["body","images",1],msg:"missing"},{msg:"bad"}]:status===429?{message:"later"}:"reason"},status);
  }
  if(mode==="nestedError")return json({extra:nestedMetadata,detail:[{loc:["body","prompt"],msg:"required"}]},422);
  if(mode==="fieldErrors")return json({detail:[{loc:["body",null,"video",2],msg:"missing"},{loc:["body","options"],value:2.0}]},422);
  if(mode==="plain")return new Response(" plain failure ",{status:400});
  if(mode==="invalid")return new Response("not JSON");
  if(path.includes("00000000-0000-0000-0000-000000000000"))return json({},404);
  if(path==="/files/generate-upload-url"){
    if(mode==="missingTicket")return json({});
    ticket++;
    return json({upload_url:server.url.origin+"/storage/put/"+ticket,public_url:"https://cdn.invalid/"+ticket,
      ...ticket===1?{}:{upload_headers:{"x-upload":"signed","Content-Type":"application/octet-stream"}}});
  }
  if(path.startsWith("/estimate/"))return json(mode==="price"?{pricing_description:"variable"}:mode==="other"?{extra:1}:{usd:0.25});
  if(path.endsWith("/cancel"))return new Response(null,{status:204});
  if(req.method==="DELETE"||u.pathname==="/moved/requests/job")return json({deleted:true});
  if(path.endsWith("/status")){
    const request_id=decodeURIComponent(path.split("/")[2]);
    poll++;
    if(mode==="numbered")return new Response('{"request_id":"job","status":"completed","10":{"url":"'+server.url.origin+'/storage/b.png"},"2":{"url":"'+server.url.origin+'/storage/a.png"}}');
    if(mode==="nestedFailure")return json({request_id,status:"failed",error:{message:"invalid input",fields:nestedMetadata}});
    if(mode==="structured")return json({request_id,status:"failed",error:{message:"invalid input",fields:["image"]}});
    if(mode==="noStatusId")return json({status:"queued"});
    if(mode==="recovered"&&poll!==5&&poll<10)return json({detail:"unavailable"},503);
    if(mode==="recovered"&&poll===5)return json({request_id,status:"queued"});
    if(mode==="transient"&&poll===1)return json({detail:"unavailable"},503);
    if(mode==="transient"&&poll<5)return json({request_id,status:poll===4?"in_progress":"queued"});
    if(["queued","in_progress","failed","canceled","nsfw","unknown"].includes(mode))return json({request_id,status:mode,error:"explanation"});
    if(mode==="empty")return json({request_id,status:"completed"});
    const image={url:server.url.origin+"/storage/output.png?token=synthetic"};
    return json({request_id,status:"completed",images:[image,image],...mode==="one"?{}:{video:{url:server.url.origin+"/storage/clip.mp4"}},
      cancel_url:{url:"unused"},expires_at:"tomorrow"});
  }
  submission++;
  if(mode==="retryBody"&&submission===1)return new Response(JSON.stringify({detail:{message:"busy",retry_after_seconds:0.01}}),{status:429,headers:{"retry-after":"invalid"}});
  if(mode==="retry"&&submission<=2)return json({detail:"busy"},submission===1?429:503);
  if(mode==="nestedJob")return json({extra:nestedMetadata,request_id:id,status:"queued"});
  if(mode==="typedState")return json({request_id:id,status:7});
  if(mode==="noState")return json({request_id:id});
  if(mode==="missingId")return json({status:"queued"});
  return json({request_id:id,status:"queued"});
}});
const owner=(side:string)=>({...process.env,HOME:home,AGENTIO_HOME:home+"/"+side,AGENTIO_PASSPHRASE:"synthetic hf comparison fixture",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"});
const env=(side:string)=>remote?{...process.env,NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",...clientEnv(remote,side,restricted)}:owner(side);
for(const side of ["rust","bun"])assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:env(side)}).exitCode,0);
const normalize=(s:string)=>s.replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g,"<timestamp>");
async function run(args:string[],input:string|Buffer,rust:boolean){
  id="job-"+count;ticket=poll=submission=0;ids.length=0;calls.length=0;
  rmSync(dest,{recursive:true,force:true});mkdirSync(dest);
  if(mode==="exists")writeFileSync(dest+"/job-2.png","original");
  const side=rust?"rust":"bun";
  const cmd=providerCli(rust,args,"higgsfield::fixture","higgsfield");
  // Production polling starts at 2s and backs off to 10s plus jitter.
  // The ten-poll recovery case can take over a minute per client.
  const timeout=https&&args.includes("--follow")?90000:15000;
  const child=Bun.spawn(cmd,{env:https?env(side):{...env(side),HF_CASE:JSON.stringify(args),HF_TEST_ORIGIN:mode.startsWith("broken-")?broken.origin:server.url.origin},
    stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout});
  const [code,text,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  if(remote)for(const token of [remote.token,remote.restricted])assert(!(text+err).includes(token));
  assert.equal(child.signalCode,null,"Higgsfield subprocess interrupted");
  const out=rust&&!https?text.split("BEGIN OUTPUT\n")[1]:text;
  assert(out!==undefined&&!out.includes(key)&&!err.includes(key),err);
  assert(new Set(ids).size<=1);
  if(submission)assert.equal(ids.length,submission*(mode.startsWith("apiMove")?2:1));
  const folder=env(side).AGENTIO_HOME+"/cache/higgsfield/"+createHash("sha256").update("demo").digest("hex").slice(0,24);
  const cache=folder+"/requests.json";
  if(existsSync(cache)){assert.equal(statSync(cache).mode&0o777,0o600);assert.equal(statSync(folder).mode&0o777,0o700)}
  return {code,out:normalize(out),err,calls:calls.slice(),saved:readdirSync(dest).sort().map(p=>[p,readFileSync(dest+"/"+p,"utf8"),statSync(dest+"/"+p).mode&0o777]),
    records:existsSync(cache)?JSON.parse(normalize(readFileSync(cache,"utf8"))):[]};
}
async function compare(args:string[],scenario="",ok=true,input:string|Buffer="",profile="demo"){
  mode=scenario;
  const cmd=["higgsfield",...args,"--profile",profile];
  const expected=await run(cmd,input,false),actual=await run(cmd,input,true);
  try{assert.deepEqual(actual,expected);assert.equal(expected.code===0,ok)}
  catch(e){console.error(cmd,scenario,expected,actual);throw e}
  if(remote){
    if(!ok){
      assert.match(expected.err,/read-only/);
      assert.equal(expected.calls.length,0);
    }else if(args[0]==="list"){
      assert.equal(expected.calls.length,0);
      if(profile==="demo")assert(expected.records.length>0);
    }else{
      assert(expected.calls.length>0);
      if(args[0]==="fetch")assert(expected.saved.length>0);
    }
  }
  if(scenario.startsWith("broken-")){
    const phase=scenario.split("-")[1];
    assert.equal(expected.calls.length,["retry","poll"].includes(phase)?2:1,scenario);
    assert.equal(expected.saved.length,0);
  }
  count++;
}
for(const args of [["list","--limit","0"],["run","invalid"],["estimate","a//b"],["upload","test.pdf"]])await compare(args,"",false);
const setup=["profile","add","--key"];
for(const v of [" ","bad",":missing","key:has space","key:has\ufeffspace"])await compare([...setup,v],"",false);
for(const s of ["401","403"])await compare([...setup,key],s,false);
await compare([...setup," "+key+" "]);
await compare([...setup,"\ufeff"+key+"\ufeff"]);
await compare([...setup,key,"--read-only"],"",true,"","reader");
const estimate=["estimate","demo/model"],submit=["run","demo/model","--no-wait"];
await compare(["list","--json"]);
for(const arg of ["bad","=v","[]=v","a=[bad"])await compare([...estimate,"--arg",arg,"--json"],"",false);
for(const input of ["[1]","bad"])await compare([...estimate,"--json-body","-"],"",false,input);
const damaged=Buffer.concat([Buffer.from('{"text":"café '),Buffer.from([255]),Buffer.from('"}')]);
for(const input of [damaged,'\ufeff{"text":"ok"}']){
  writeFileSync(home+"/body.json",input);
  const valid=Buffer.isBuffer(input);
  await compare([...estimate,"--json-body","-","--json"],"",valid,input);
  await compare([...estimate,"--json-body","~/body.json","--json"],"",valid);
}
for(const path of ["absent.json","~/absent.json","."])await compare([...estimate,"--json-body",path,"--json"],"",false);
writeFileSync(home+"/body.json",'{"count":3,"flag":false}');
await compare([...estimate,"--json-body","~/body.json","--arg","flag=true"]);
for(const scenario of ["price","other",""])await compare(estimate,scenario);
for(const scenario of ["400","401","403","404","409","422","423","429","500","502","503","plain","invalid"])await compare([...estimate,"--json"],scenario,false);
await compare([...estimate,"--arg","a[]=one","--arg","b=true","--arg","c=001","--arg","b=null","--arg","nested=[1,2]","--json-body","-"],"",true,'{"a":"base","n":1}');
const first=home+"/Z.PNG",second=home+"/a.jpg";
writeFileSync(first,"fixture one");writeFileSync(second,"fixture two");
await compare([...estimate,"--arg","z="+first,"--arg","a="+second,"--arg",'nested={"source":"~/Z.PNG"}',"--arg","other=https://example.invalid/p.png","--json"]);
if(!https)for(const framing of ["length","chunked"]){
  for(const [args,status] of [
    [submit,200],[submit,503],[estimate,422],[["status","job","--follow"],429],
    [["fetch","job","--wait","-o",dest],200],[["cancel","job"],200],
    [["delete","job"],200],[["upload",first],200]
  ] as const)await compare([...args,"--json"],"broken-api-"+status+"-"+framing,false);
  await compare(submit,"broken-retry-200-"+framing,false);
  await compare(["run","demo/model","--json"],"broken-poll-503-"+framing,false);
}
// Both clients stop at the interrupted file. The Rust writer keeps its
// temporary file private and never installs incomplete downloads.
if(!https)for(const flags of [[],["--json"]]){
  for(const framing of ["length","chunked"]){
    mode="broken-storage-200-"+framing;
    const cmd=["higgsfield","fetch","job","-o",dest,...flags,"--profile","demo"];
    const expected=await run(cmd,"",false),actual=await run(cmd,"",true);
    assert.equal(expected.code,1);
    assert.equal(expected.calls.length,3);
    assert.deepEqual(expected.saved.map(row=>row.slice(0,2)),[["job-1.png","/storage/first.png"],["job-2.png","/storage/second.png"]]);
    assert.deepEqual(actual,{...expected,saved:[expected.saved[0]]});
    count++;
  }
}
broken.stop();
await compare(["upload",first,second,first,"--json"]);
await compare(["upload","~/a.jpg"]);
await compare(["upload","missing.png"],"",false);
for(const scenario of ["putFailed","missingTicket"])await compare(["upload",first],scenario,false);
for(const args of [submit,["upload",first],["cancel","job"],["delete","job"]])await compare(args,"",false,"","reader");
await compare([...estimate,"--json"],"",true,"","reader");
await compare([...submit,"--json"],"nestedJob");
assert.equal(submission,1);
await compare([...estimate,"--json"],"nestedError",false);
await compare([...submit,"--json"],"missingId",false);
await compare(submit,"429",false);
await compare(submit,"retry");
const previous="job-"+(count-1);
await compare(["status",previous,"--follow"],"transient");
await compare(["fetch",previous,"--output",dest,"--json"]);
await compare(["list"]);
await compare(["cancel",previous,"--json"]);
await compare(["delete",previous,"--json"]);
await compare(["list","--limit","1e1","--json"]);
await compare(["run"," /demo/model/ ","--output",dest+"/new.png","--json"]);
await compare([...submit,"--json"]);
await compare(["status","a/b ?#!"]);
await compare(["fetch","job","-o",dest+"/","--json"],"redirect");
await compare(["status","job","--follow","--json"],"503",false);
await compare(["delete","job","--json"],"409",false);
await compare(["cancel","job","--json"],"400",false);
await compare(["list","--limit","0x02","--json"]);
await compare(["status","job"],"unknown",false);
await compare(["fetch","job"],"queued",false);
for(const flags of [[],["--json"]]){
  await compare(["cancel","job",...flags]);
  await compare(["delete","job",...flags]);
  await compare(["status","job",...flags],"failed");
  for(const s of ["nsfw","canceled","failed"]){
    await compare(["status","job","--follow",...flags],s,false);
    await compare(["fetch","job",...flags],s,false);
  }
  await compare(["fetch","job","--wait","-o",dest+"/single",...flags],"one");
  await compare(["fetch","job","-o",dest+"/job.png",...flags],"exists",false);
  for(const scenario of ["empty","getFailed"])await compare(["fetch","job","-o",dest,...flags],scenario,false);
}
for(const status of [301,302,303,307,308]){
  await compare([...estimate,"--arg","a=1","--json"],"apiMove"+status);
  await compare(["upload",first,second],"putMove"+status);
}
await compare(estimate,"bom");
await compare(submit,"apiMove307");
await compare(["cancel","job"],"apiMove308");
await compare(["delete","job"],"apiMove303");
await compare(["status","job"],"apiMove301");
await compare(["fetch","job","-o",dest+"/"],"chain");
await compare(["fetch","job","-o",dest+"/"],"noContent",false);
await compare(["run","demo/model","--json"],"failed",false);
await compare(["list","--json"]);
// Network order matters when one of the nested media files is missing.
await compare([...estimate,"--json-body","-"],"",true,'{"images":{"10":"~/Z.PNG","2":"~/a.jpg","01":"~/Z.PNG"}}');
await compare([...estimate,"--json-body","-"],"",false,'{"images":{"10":"~/Z.PNG","2":"~/missing.jpg"}}');
await compare([...estimate,"--arg","\ufeffprompt\ufeff=test","--json"],"fieldErrors",false);
await compare(["fetch","job","-o",dest,"--json"],"numbered");
await compare(["estimate","\ufeffdemo/model\ufeff","--arg","seed=9007199254740993","--json"]);
await compare(["fetch","job","-o",dest+"/missing/../clip.png","--json"],"one");
await compare(["status","job","--follow","--json"],"recovered");
await compare(submit,"retryBody");
const tracked="job-"+(count-1);
await compare(["fetch",tracked,"-o",dest,"--json"],"secondFailed",false);
// A fresh CLI invocation must still be able to read and update the history.
await compare(["status",tracked,"--json"],"nestedFailure");
await compare(["list","--json"]);
await compare(["status",tracked,"--json"],"structured");
await compare(["status",tracked,"--json"],"noStatusId");
await compare(["status",tracked,"--follow"],"structured",false);
await compare(["fetch",tracked,"--json"],"structured",false);
await compare(["list","--limit","1"]);
await compare(["list","--limit","1","--json"]);
await compare([...estimate,"--json-body","-"],"",true,nestedJson);
await compare([...estimate,"--arg","settings="+nestedJson]);
await compare([...estimate,"--arg","seed=1e309","--arg","settings=[1e309,-1e999,1e-500]","--json-body","-"],"",true,'{"limit":1e309,"name":"1e309"}');
await compare([...estimate,"--arg","images=[1e309,]"],"",false);
await compare([...submit,"--json"],"noState");
await compare([...submit,"--json"],"typedState");
await compare(["list","--limit","1"]);
const local=count;
await profileDaemons(owner,["higgsfield/demo","higgsfield/reader"],async hub=>{
  remote=hub;
  restricted=false;
  await compare([...submit,"--json"]);
  const job="job-"+(count-1);
  await compare(["status",job,"--follow"],"transient");
  await compare(["fetch",job,"--output",dest,"--json"]);
  await compare(["list","--json"]);
  await compare(["upload",first,second,"--json"]);
  await compare(["cancel",job,"--json"]);
  await compare(["delete",job,"--json"]);
  for(restricted of [false,true]){
    const profile=restricted?"demo":"reader";
    await compare([...estimate,"--json-body","-","--json"],"",true,'{"seed":1}',profile);
    await compare(["status",job,"--json"],"",true,"",profile);
    await compare(["fetch",job,"--output",dest,"--json"],"",true,"",profile);
    await compare(["list","--json"],"",true,"",profile);
    for(const args of [submit,["upload",first],["cancel",job],["delete",job]]){
      await compare(args,"",false,"",profile);
    }
  }
  remote=undefined;
});
console.log("Matched",count-local,"Higgsfield comparisons through both daemons");
server.stop(true);
console.log("Matched",count,"Higgsfield CLI cases including requests, retries, transfer bytes and cache records");
