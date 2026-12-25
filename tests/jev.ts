import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync} from "node:fs";
assert(existsSync("/.dockerenv") && process.env.RUST_TEST_BIN);
const home=mkdtempSync("/tmp/jev-"),key="fixtureSecretJev12345";
const calls:any[]=[];
let mode="",count=0;
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const payload=await req.json();
  calls.push([req.method,req.headers.get("authorization")==="Bearer "+key,req.headers.get("accept"),req.headers.get("content-type"),payload]);
  if(mode==="plain")return new Response("html",{status:502});
  if(Number(mode))return Response.json(mode==="422"?{detail:[{msg:"first"},{msg:"second"}]}:
    mode==="400"?{}:{error:{message:"  rejected "+key+"  "}},{status:Number(mode)});
  const type=payload.questions.answer.type;
  const answer=type==="noul"?{type,noul:0.125}:type==="choice"?{type,choice:"a",confidence:0.875}:{type,score:1,confidence:0.125};
  if(mode==="wrong")return Response.json({answers:{answer:{type:"score",score:2}}});
  return Response.json({answers:{answer},...mode==="fallback"?{}:{model:"served",usage:{tokens:12}}});
}});
const env=(side:string)=>({...process.env,HOME:home,AGENTIO_HOME:home+"/"+side,AGENTIO_PASSPHRASE:"synthetic jev password",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
for(const side of ["rust","bun"])assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:env(side)}).exitCode,0);
async function run(args:string[],input:string,rust:boolean){
  const cmd=rust?[process.env.RUST_TEST_BIN!,"--exact","jev::tests::fixture","--ignored","--nocapture"]:
    ["bun","--preload","./tests/jev-preload.ts","../src/index.ts",...args];
  const child=Bun.spawn(cmd,{env:{...env(rust?"rust":"bun"),JEV_CASE:JSON.stringify(args),JEV_FIXTURE:mode==="offline"?"http://127.0.0.1:1":server.url.origin},
    stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,text,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  const out=rust?text.split("BEGIN OUTPUT\n")[1]:text;
  assert(out!==undefined && !out.includes(key)&&!err.includes(key),err);
  return {code,out,err,calls:calls.splice(0)};
}
async function compare(args:string[],scenario="",input="",status?:number){
  mode=scenario;
  const cmd=["jev",...args];
  const expected=await run(cmd,input,false),actual=await run(cmd,input,true);
  try{assert.deepEqual(actual,expected)}catch(e){console.error(args,scenario,expected,actual);throw e}
  if(status!==undefined)assert.equal(expected.code,status,JSON.stringify(expected));
  assert(expected.calls.every(c=>c[1]));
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
await compare(["profile","add","--api-key"," "]);
await compare(setup,"401");
await compare([...setup,"--read-only"],"","",0);
for(const flags of [[],["--json"]]){
  await compare([...yes,...flags],"","",1);
  await compare([...yes,"--threshold",".125",...flags],"fallback","",0);
  await compare(["choice","Q","--option"," a = one=two ","--option","b=two","--model"," override ",...flags],"",' {"ok":true} ',0);
  await compare(["score","Q","--level"," low ","--level","high",...flags],"","[1,2]",0);
  for(const scenario of ["wrong","plain","400","401","403","422","429","500","offline"])await compare([...yes,...flags],scenario);
}
await compare(["yesno","\ufeff Q \ufeff"],"","\ufeff state \ufeff",1);
for(const input of ["true","1","null","[invalid","  hello  "])await compare(["yesno","Q"],"",input,1);
await compare(["profile","add","--profile","other","--api-key",key,"--model"," "],"","",0);
await compare([...yes,"--profile","other"],"","",1);
await compare(["profile","add","--profile","prompt","--api-key",key]);
server.stop(true);
console.log("Matched",count,"Jev CLI cases including typed answers, requests and exit codes");
