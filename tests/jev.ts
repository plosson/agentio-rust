import {profileDaemons,clientEnv,type RemoteProfile} from "./profile-daemons";
let remote:RemoteProfile|undefined,restricted=false;
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync} from "node:fs";
import {https,listener,providerCli} from "./provider-https";
const home=mkdtempSync("/tmp/jev-"),key="fixtureSecretJev12345";
const calls:any[]=[];
let mode="",count=0,failures=0;
async function capture(req:Request){
  const raw=await req.text();
  const payload=raw?JSON.parse(raw):null;
  calls.push([req.method,req.headers.get("authorization")==="Bearer "+key,req.headers.get("accept"),req.headers.get("content-type"),payload,raw,new URL(req.url).pathname]);
  return payload;
}
const interrupted=await interruptedProvider(async req=>{
  await capture(req);
  const [,framing,status]=mode.split("-");
  return {chunked:framing==="chunked",status:Number(status),data:{
    answers:{answer:{type:"noul",noul:1}},error:"partial "+key
  }};
});
const nested=(depth:number)=>"[".repeat(depth)+'{"value":1e400,"note":"[1e400]"}'+"]".repeat(depth);
const server=Bun.serve({...listener,async fetch(req){
  if(https)assert(["/v1/systemone","/next"].includes(new URL(req.url).pathname));
  const payload=await capture(req);
  if(mode.startsWith("redirect")&&new URL(req.url).pathname===(https?"/v1/systemone":"/"))
    return new Response(null,{status:Number(mode.slice(8)),headers:{location:"/next"}});
  if(mode==="bom-error")return new Response("\ufeff"+JSON.stringify({error:"\ufeff "+key+" rejected \ufeff"}),{status:422});
  if(mode==="whitespace")return Response.json({error:"\ufeff",message:"useful"},{status:500});
  if(mode==="bad-detail")return Response.json({detail:[null,1,{msg:"\ufeffone"},{msg:3},{msg:"two\ufeff"}]},{status:422});
  if(mode==="invalid")return new Response("html");
  if(mode==="empty")return new Response(null,{status:204});
  if(mode==="plain")return new Response("html",{status:502});
  if(Number(mode))return Response.json(mode==="422"?{detail:[{msg:"first"},{msg:"second"}]}:
    mode==="400"?{}:{error:{message:"  rejected "+key+"  "}},{status:Number(mode)});
  const type=payload?.questions.answer.type??"noul";
  const answer=type==="noul"?{type,noul:0.125}:type==="choice"?{type,choice:"a",confidence:0.875}:{type,score:1,confidence:0.125};
  if(mode==="units")return Response.json({
    answers:{answer:{...answer,...(type==="choice"?{choice:"a\ud800"}:{}),other:{"\udfff":"\0d800"}}},
    model:"custom\udc00",usage:["\ud800","📊","\\ud800"]
  });
  if(mode==="units-error")return Response.json({detail:[{msg:"bad \udfff "+key},{msg:"\0d800"}]},{status:422});
  if(mode==="deep-error")return new Response('{"detail":[{"msg":"refused '+key+'","input":'+nested(620)+'}]}',{status:422});
  if(mode.startsWith("extra-")){
    const meta=mode==="extra-large"?'"'+"x".repeat(32*1024*1024)+'"':nested(620);
    const where=mode==="extra-answer"?'{"answer":'+JSON.stringify(answer).slice(0,-1)+',"debug":'+meta+'}}':
      '{"answer":'+JSON.stringify(answer)+'}';
    return new Response('{"answers":'+where+',"debug":'+meta+'}'+(mode==="extra-bad"?"x":""));
  }
  if(mode==="overflow")return new Response('{"answers":{"answer":'+JSON.stringify({...answer,extra:"1e400"})+'},"usage":{"cost":1e400}}');
  if(mode==="nested")return new Response('{"answers":{"answer":'+JSON.stringify(answer)+'},"usage":'+nested(200)+'}');
  if(mode==="overflow-error")return new Response('{"error":"refused '+key+'","extra":1e400}',{status:422});
  if(mode==="nonfinite")return new Response(JSON.stringify({answers:{answer:{...answer,[type==="noul"?"noul":"confidence"]:"bad"}}}).replace('"bad"',"-1e400"));
  if(mode==="bom")return new Response("\ufeff"+JSON.stringify({answers:{answer}}));
  if(mode==="numeric")return Response.json({answers:{answer:{...answer,score:1e-7,confidence:-0.125,noul:1e21,extra:{"12":true,"1":null}}},usage:{cost:1e-6}});
  if(mode==="large")return new Response('{"answers":{"answer":{"type":"score","score":9007199254740993,"confidence":1.0}}}');
  if(mode==="wrong")return Response.json({answers:{answer:{type:"score",score:2}}});
  return Response.json({answers:{answer},...mode==="fallback"?{}:{model:"served",usage:{tokens:12}}});
}});
const owner=(side:string)=>({...process.env,HOME:home,AGENTIO_HOME:home+"/"+side,AGENTIO_PASSPHRASE:"synthetic jev password",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
const env=(side:string)=>remote?{...process.env,NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",...clientEnv(remote,side,restricted)}:owner(side);
for(const side of ["rust","bun"])assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:env(side)}).exitCode,0);
async function run(args:string[],input:string,rust:boolean){
  const cmd=providerCli(rust,args,"jev::tests::fixture","jev");
  const child=Bun.spawn(cmd,{env:https?env(rust?"rust":"bun"):{...env(rust?"rust":"bun"),JEV_CASE:JSON.stringify(args),JEV_FIXTURE:mode==="offline"?"http://127.0.0.1:1":mode.startsWith("cut-")?interrupted.origin:server.url.origin},
    stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,text,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  if(remote)for(const token of [remote.token,remote.restricted])assert(!(text+err).includes(token));
  const out=rust&&!https?text.split("BEGIN OUTPUT\n")[1]:text;
  assert(out!==undefined && !out.includes(key)&&!err.includes(key),err);
  return {code,out,err,calls:calls.splice(0)};
}
async function compare(args:string[],scenario="",input="",status?:number){
  mode=scenario;
  const cmd=["jev",...args];
  const expected=await run(cmd,input,false),actual=await run(cmd,input,true);
  try{assert.deepEqual(actual,expected)}catch(e){console.error("FAILED",args.join(" ").replaceAll(key,"[key]"),scenario,e.message.slice(0,550));failures++}
  if(status!==undefined)assert.equal(expected.code,status,JSON.stringify(expected));
  assert(expected.calls.every(c=>c[1]));
  if(remote)assert.equal(expected.calls.length,1);
  if(scenario.startsWith("extra-")||scenario.startsWith("units")||scenario==="deep-error")
    assert.equal(actual.calls.length,1,"Jev must not repeat a question");
  if(scenario.startsWith("redirect"))assert.equal(expected.calls.length,2);
  if(scenario.startsWith("cut-")){
    assert.equal(actual.calls.length,1,"interrupted Jev request was repeated");
    assert(!(actual.out+actual.err).includes("partial"));
  }
  count++;
}
for(const args of [["yesno"],["yesno","--bad"],["yesno"," "],["yesno","Q","--json"],["yesno","Q","--model"," "],
  ["choice","Q"],["choice","Q","--option","a","--option","b=x"],["choice","Q","--option","a=x","--option","a=y"],
  ["score","Q","--level","a"],["score","Q","--level","a","--level"," "]])await compare(args);
for(const value of ["1.","1.1","1e-1"," 00 ","-1"])await compare(["yesno","Q","--threshold",value,"--json"],"","",6);
const yes=["yesno"," Q ","--state","text"];
await compare(yes,"","",3);
await compare(yes,"","extra",6);
const setup=["profile","add","--api-key",key,"--model"," custom "];
for(const input of ["","abc","\n","\x04","abc\x03",key+"\n","bad\x15"+key+"\r"])await compare(["profile","add","--model","custom"],"401",input);
await compare(["profile","add","--api-key"," "]);
await compare(setup,"401");
await compare([...setup,"--read-only"],"","",0);
const choice=["choice","Q","--option","a=one","--option","b=two","--state","text"];
const score=["score","Q","--level","low","--level","high","--state","text"];
for(const input of ['{"a":[1e400,-1e400,"1e400"]}',nested(200),nested(511),nested(130)+" false",
  '{"\\ud800":["\\u0000d800","\\udfff","\\\\ud800",1e400]}','["\\udc01","\\ud83d\\udcca"]','["\\ud800",]']){
  await compare(["yesno","Q","--json"],"",input,1);
  await compare(["yesno","Q","--state",input],"","",1);
}
await compare([...yes,"--json"],"extra-large","",1);
for(const command of [yes,choice,score]){
  await compare(command,"extra-answer");
  for(const scenario of ["overflow","nested","overflow-error","nonfinite","units","units-error","deep-error","extra-deep","extra-bad"]){
    for(const flags of [[],["--json"]])await compare([...command,...flags],scenario);
  }
}
if(!https)for(const framing of ["length","chunked"])for(const status of [200,401,422,429,503]){
  await compare([...yes,"--json"],"cut-"+framing+"-"+status);
}
interrupted.stop();
for(const flags of [[],["--json"]]){
  await compare([...yes,...flags],"","",1);
  await compare([...yes,"--threshold",".125",...flags],"fallback","",0);
  await compare(["choice","Q","--option"," a = one=two ","--option","b=two","--model"," override ",...flags],"",' {"ok":true} ',0);
  await compare(["score","Q","--level"," low ","--level","high",...flags],"","[1,2]",0);
  for(const scenario of ["wrong","plain","400","401","403","422","429","500",...https?[]:["offline"]])await compare([...yes,...flags],scenario);
}
await compare(["yesno","\ufeff Q \ufeff"],"","\ufeff state \ufeff",1);
for(const input of ["true","1","null","[invalid","  hello  "])await compare(["yesno","Q"],"",input,1);
for(const mode of ["redirect301","redirect302","redirect303","redirect307","redirect308","bom","bom-error","whitespace","bad-detail","invalid","empty","numeric"]){
  await compare(yes,mode);
  await compare([...yes,"--json"],mode);
}
for(const mode of ["numeric","large"])for(const flags of [[],["--json"]])
  await compare(["score","Q","--level","low","--level","high",...flags],mode,"s");
await compare(["choice","Q","--option","__proto__=x","--option","other=y"],"","s");
await compare(["yesno","Q"],"",'{"value":1.0,"7":0.000001,"2":9007199254740993,"data":[-0,1e21]}');
await compare(["profile","add","--profile","other","--api-key",key,"--model"," "],"","",0);
await compare([...yes,"--profile","other"],"","",1);
await compare(["profile","add","--profile","prompt","--api-key",key]);
const local=count;
await profileDaemons(owner,["jev/default","jev/other"],async hub=>{
  remote=hub;
  for(restricted of [false,true]){
    for(const args of [yes,choice,score]){
      await compare([...args,"--profile","default","--json"],"","",args===yes?1:0);
      await compare([...args,"--profile","other","--model","custom"],"","",args===yes?1:0);
    }
    await compare(["yesno","Q","--threshold",".125","--profile","default"],"",'{"value":1}',0);
    await compare([...choice,"--profile","other","--json"],"422");
  }
  remote=undefined;
});
console.log("Matched",count-local,"Jev comparisons through both daemons");
server.stop(true);
assert.equal(failures,0);
console.log("Matched",count,"Jev CLI cases including typed answers, requests and exit codes");
