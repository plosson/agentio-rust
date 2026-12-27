import {nestedJson} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/elastic-");
const key="fixture-elastic-key+/=";
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
let mode="",count=0;
// Scores, sort keys, and geo coordinates must survive a round trip through
// JSON.parse and JSON.stringify without moving the next search page.
const scores=[0.8455124082255701,0.30000000000000004,1000000000000000.25,1.2345678901234567,
  Number.MIN_VALUE,Number.MAX_VALUE,2.2250738585072014e-308,1e-6,1e-7,1e20,1e21,
  ...Array.from({length:256},(_,i)=>(i-127.25)*Math.PI*10**(i%31-15))];
const page=JSON.stringify({search_after:[scores[11],"last"],sort:["score","id"],from:0,size:3,
  query:{geo_distance:{distance:"1km",location:[4.351710300000001,50.850339599999995]}},ext:{scores}});
const overflow='{"limit":1e309,"values":[-2E+500,1e-500,1.7976931348623157e308,'+"9".repeat(400)+'],"text":"1e309"}';
// Indexers may split a UTF-16 pair at a field-length boundary. Include
// real pairs, literal backslashes and NULs alongside those isolated units.
const splitUnits=String.raw`{"\uD83D":"first","\ud83d":"last","text":"abc\uDC00","pair":"\ud83d\ude80","next":"\ud800\uD83D\uDE80\udfff","literal":"\\ud800","slashes":"\\\ud800","nul":"\u0000d800","literalNul":"\\u0000d800","size":9,"score":1e400}`;
const calls:any[]=[];
function record(req:Request,body:string){
  const u=new URL(req.url);
  const target=u.pathname.split("/")[1];
  assert(["es","kb","cloud"].includes(target));
  assert.equal(req.headers.get("authorization"),"ApiKey "+key+"-"+target);
  assert.equal(req.headers.get("accept"),"application/json");
  calls.push([req.method,u.pathname+u.search,req.headers.get("content-type"),req.headers.get("kbn-xsrf"),body]);
  return target;
}
const interrupted=await interruptedProvider(async req=>{
  record(req,await req.text());
  const status=Number(mode.split("-")[1]);
  return {status,data:{message:"incomplete",hits:[{id:"incomplete"}]},chunked:mode.endsWith("chunked")};
});
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const target=record(req,await req.text());
  if(mode==="encodedKey")return Response.json({message:"Refused "+encodeURIComponent(key+"-"+target)},{status:403});
  if(mode==="cutKey")return new Response("x".repeat(280)+" ApiKey "+key+"-"+target+" refused",{status:502});
  if(mode==="redirect")return new Response("",{status:302,headers:{location:server.url.origin+"/unwanted"}});
  if(mode==="units")return new Response(splitUnits);
  if(mode==="unitText")return new Response('"abc\\uD800"');
  if(mode==="unitPreview")return new Response('"'+ "a".repeat(298)+'\\u0000\\uDE00tail"',{status:404});
  if(mode==="emojiPreview")return new Response("a".repeat(299)+"🌱tail",{status:404});
  if(mode==="unitError")return new Response('{"error":{"reason":"oops\\uDE00"}}',{status:400});
  if(mode==="deep")return new Response(nestedJson);
  if(mode==="overflow")return new Response(overflow);
  if(mode==="scores")return new Response(page);
  if(mode==="precision")return new Response('{"z":1.0,"20":-0,"3":9007199254740993,"hits":[{"score":1e-7,"small":1e-6}]}');
  if(mode==="bom")return new Response('\ufeff{"items":[1,2]}');
  if(mode==="badUtf8")return new Response(Uint8Array.from([0x61,0xff,0x62]));
  if(mode==="bomError")return new Response('\ufeff{"error":{"type":"query","reason":"invalid"}}',{status:400});
  if(mode==="echoKey")return Response.json({message:req.headers.get("authorization")},{status:403});
  if(mode==="proxySpace")return new Response('\ufeff\ufeff bad gateway \ufeff',{status:502});
  if(mode==="fail-kb"&&target==="kb")return Response.json({message:"denied"},{status:401});
  if(mode==="found")return Response.json({found:false},{status:404});
  if(mode==="message")return Response.json({message:"missing"},{status:404});
  if(mode==="errors")return Response.json({errors:[{message:"first"},{message:"second"}]},{status:403});
  if(mode==="reason")return Response.json({error:"forbidden"},{status:403});
  if(mode==="proxy")return new Response(" service unavailable\n",{status:503});
  if(Number(mode))return Response.json({error:{type:"fixture",reason:"denied"}},{status:Number(mode)});
  if(mode==="empty")return new Response(null,{status:204});
  if(mode==="text")return new Response("one\ntwo\n\n");
  if(mode==="string")return Response.json("plain");
  return Response.json({status:"green",items:[{name:"sample"}]});
}});
const base=server.url.origin;
async function run(client:string[],args:string[],input="",side=client===rust?"rust":"bun"){
  calls.length=0;
  const env={...process.env,HOME:home,AGENTIO_HOME:home+"/"+side,AGENTIO_PASSPHRASE:"synthetic elastic passphrase",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  const child=Bun.spawn([...client,...args],{env,stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert(!out.includes(key)&&!err.includes(key),"credential exposed");
  return {code,out,err,calls:calls.splice(0)};
}
for(const side of ["rust","bun"])assert.equal((await run(rust,["vault","init","--no-migrate"],"",side)).code,0);
const main=["--profile","main"];
async function compare(args:string[],scenario="",input="",ok=true){
  mode=scenario;
  const cmd=["elastic",...args,...(args.includes("--profile")?[]:main)];
  const expected=await run(bun,cmd,input),actual=await run(rust,cmd,input);
  assert.deepEqual(actual,expected,cmd.join(" ").replaceAll(key,"***")+" "+scenario);
  assert.equal(expected.code===0,ok,JSON.stringify(expected));
  if(scenario.startsWith("interrupted-")){
    assert.equal(expected.calls.length,args.includes("add")&&ok?3:1);
    assert(!expected.out.includes("incomplete")&&!expected.err.includes("incomplete"));
  }
  count++;
}
const setup=["profile","add"];
const es=["--es-url",base+"/es///?ignored#anchor","--es-api-key"," "+key+"-es "];
const kb=["--kibana-url",base+"/kb","--kibana-api-key",key+"-kb"];
const cloud=["--cloud-url",base+"/cloud","--cloud-api-key",key+"-cloud"];
const all=[...setup,...es,...kb,...cloud];
await compare(all);
for(const flags of [[],["--json"]]){
  await compare(["index","logs","doc","--body","-",...flags],"units",splitUnits);
  await compare(["search","logs","--body","-","--size","3","--query","title:🌱",...flags],"units",splitUnits);
  await compare(["es","POST","/logs/_search","--body","-",...flags],"units",splitUnits);
  await compare(["kb","GET","/api/items",...flags],"unitText");
  for(const name of ["unitError","unitPreview","emojiPreview"])
    await compare(["cloud","GET","/api/items",...flags],name,"",false);
}
for(const invalid of ['{"a":"\\ud800",}', '{"a":"\\udfff","b":1} extra', '{"a":"\\uD800\\u00xx"}'])
  await compare(["index","logs","--body","-","--json"],"",invalid,false);
const partial=all.map(arg=>arg.replace(base,interrupted.origin));
const disconnected=["--profile","interrupted"];
await compare([...partial,...disconnected],"interrupted-200");
await compare([...partial,"--profile","unauthorized"],"interrupted-401","",false);
for(const scenario of ["interrupted-200","interrupted-201-chunked","interrupted-302","interrupted-401","interrupted-403-chunked","interrupted-429","interrupted-503"]){
  const ok=Number(scenario.split("-")[1])<300;
  for(const args of [
    ["search","logs","--query","service:app","--json"],
    ["index","logs","--body",'{"value":7}'],
    ["es","POST","/_bulk","--body",'{"delete":{"_id":"42"}}\n'],
    ["kb","GET","/api/status","--json"],
    ["cloud","DELETE","/api/v1/deployments/test","--json"]
  ])await compare([...args,...disconnected],scenario,"",ok);
}
interrupted.stop();
await compare(["index","logs","doc","--body","-"],"deep",nestedJson);
await compare(["search","logs","--body","-","--size","3","--json"],"deep",nestedJson);
await compare(["kb","GET","/api/items","--json"],"deep");
await compare(["search","logs","--body","-","--json"],"overflow",overflow);
await compare(["index","logs","doc","--body","-"],"overflow",overflow);
await compare(["es","POST","/logs/_search","--body","-"],"overflow",overflow);
await compare(["kb","GET","/api/items","--json"],"overflow");
await compare(["index","logs","doc","--body","-"],"",'{"n":1e309,}',false);
await compare(["search","logs","--body","-","--size","5","--json"],"scores",page);
await compare(["index","logs","doc","--body","-"],"scores",page);
await compare(["es","POST","/logs/_search","--body","-"],"scores",page);
await compare(["kb","GET","/api/items","--json"],"scores");
const numeric='{"z":1.0,"10":-0,"3":9007199254740993,"x":[1e-7,1e-6,1e+21]}';
await compare(["index","logs","--body",numeric]);
await compare(["search","logs","--body","-","--size","10"],"",numeric);
await compare(["es","POST","/raw","--body",numeric]);
for(const scenario of ["precision","bom","badUtf8"]){
  await compare(["info"],scenario);
  await compare(["kb","GET","/api/items","--json"],scenario);
}
for(const scenario of ["bomError","proxySpace"])await compare(["cloud","GET","/api/items","--json"],scenario,"",false);
for(const args of [["get","\ufefflogs","\ufeff42 "],["mapping","\u0085"],["es","\ufeffget","\ufeff/path\ufeff"],
    ["search","logs","--size","\ufeff1","--fields","\ufeffname, timestamp\ufeff","--sort","\ufeffts:desc\ufeff"],
    ["esql","\u0085"]])await compare(args);
for(const args of [["get","logs","\ufeff.."],["indices","\ufeff"],["esql","\ufeff"],["search","idx","--query","\ufeff"],
    ["search","logs","--size","\u00851"],["search","logs","--fields","\ufeff"],["search","idx","--sort","\ufeff"]])
  await compare(args,"","",false);
await compare([...all,"--profile","reader","--read-only"]);
await compare([...setup,...kb,"--profile","dashboard"]);
await compare([...all,"--profile","failed"],"fail-kb","",false);
await compare([...setup,...es,"--profile","failed"]);
for(const args of [["--es-api-key","x"],["--es-url","file:///tmp"],["--es-url",""],["--cloud-url",base],["--cloud-api-key"," "],
  ["--kibana-api-key","x"],[...es,"--kibana-api-key","x"],["--kibana-url",base,"--kibana-api-key"," "]])
  await compare([...setup,...args,"--profile","bad"],"","",false);
for(const json of [[],["--json"]]){
  for(const args of [["info"],["health"],["indices"],["indices"," logs-*,abc "],["mapping","foo"],["get"," idx "," a/b !'()~ "],
    ["search","logs-*"],["search","idx","--query"," x ","--sort","time:DESC","--sort"," name ","--fields","a, b,,","--size"," 003 ","--body",'{"query":{},"size":2}'],
    ["esql","FROM logs | LIMIT 2"],["index","idx","--body",'{"x": 1}'],["index","idx","doc","--body","{}"],
    ["delete","idx","d","--force"],["es"," HEAD "," /idx "],["kb","get","/api/items?name=work team"],
    ["cloud","patch","/api/projects","--body","{\"id\": 4}"]])await compare([...args,...json]);
  for(const scenario of ["empty","text","string"])await compare(["es","GET","/_cat/indices",...json],scenario);
}
for(const args of [["delete","idx","d"],["delete","idx","d","--force"],["index","idx","--body","{}"],
  ["kb","POST","/api"],["cloud","DELETE","/project"],["es","PUT","/logs"]])
  await compare([...args,"--profile","reader"],"","",false);
for(const args of [["search","logs"],["esql","FROM logs"],["es","HEAD","/logs"]])await compare([...args,"--profile","reader"]);
for(const input of ["n\n","yes\n","","yes","yes\rno\n","no\ryes\n","yes\r\n"])await compare(["delete","idx","d"],"",input);
for(const path of ["/_bulk","/idx/_msearch?pretty","/_bulk/child","/_bulky","/test/_msearchx","/route?path=/idx/_bulk","/_bulk#fragment"])
  await compare(["es","POST",path,"--body","-"],"",'{}\n{"name":"Sam"}\n');
await compare(["search","idx","--body","-"],"","\ufeff  ",false);
await compare(["search","idx","--body","-"],"",'{"size": 0}\n');
await compare(["index","idx"],"",'{"fld": "test"}\n');
await compare(["esql","-"],"","FROM logs\n");
for(const args of [["info","--profile","dashboard"],["cloud","GET","/v1","--profile","dashboard"],
  ["indices"," "],["mapping","."],["get","idx",".."],["index","a"],["index","a","--body","[]"],["index","b","--body","{"],
  ["esql"," "],["esql","-"],["es","GET","path"],["kb","get","//other"],["es","TRACE","/"],["es","POST","/_bulk","--body","-"]])
  await compare(args,"","",false);
for(const flags of [["--size","10001"],["--size","+1"],["--sort","a:"],["--sort",":desc"],["--sort","a:b:desc"],
  ["--query"," "],["--fields"," , "],["--body","null"],["--body","not json"],["--body","{bad}"],["--body","-"]])
  await compare(["search","idx",...flags],"","",false);
for(const scenario of ["redirect","proxy","found","message","errors","reason","400","401","403","404","429","500"])
  await compare(["es","GET","/test","--json"],scenario,"",false);
for(const method of ["GET","HEAD"]){
  await compare(["es",method,"/api","--body","{}"],"","",false);
  await compare(["es",method,"/api","--body",""]);
}
await compare(["es","DELETE","/api","--body","{}"]);
await compare(["profile","add","--profile","interactive"],"","",false);
// A proxy may include the Authorization header in an error message.
mode="encodedKey";
const encoded=await run(rust,["elastic","info","--json",...main]);
assert.equal(JSON.parse(encoded.out).message,"Elasticsearch answered 403: Refused [api key]");
mode="cutKey";
const truncated=await run(rust,["elastic","info","--json",...main]);
assert.equal(JSON.parse(truncated.out).message,"Elasticsearch answered 502: "+"x".repeat(280)+" ApiKey [api key] re");
mode="echoKey";
const denied=await run(rust,["elastic","info","--json",...main]);
assert.notEqual(denied.code,0);
assert.equal(JSON.parse(denied.out).message,"Elasticsearch answered 403: ApiKey [api key]");
// Drive the native terminal selector and hidden API key prompt in a pseudo-terminal.
mode="";
calls.length=0;
const term=Bun.spawn(["script","-qec","./target/release/agentio elastic profile add --profile terminal","/dev/null"],{
  env:{...process.env,HOME:home,AGENTIO_HOME:home+"/rust",AGENTIO_PASSPHRASE:"synthetic elastic passphrase",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
const answers=[["Enter to select","3\r"],["? Kibana URL: ",base+"/kb\n"],["? Kibana API key: ",key+"-kb\n"]];
let transcript="";
for await(const data of term.stdout){
  transcript+=new TextDecoder().decode(data);
  if(answers.length&&transcript.includes(answers[0][0])){
    const [,reply]=answers.shift()!;
    await Bun.sleep(70);
    term.stdin.write(reply);
    term.stdin.flush();
  }
}
assert(!transcript.includes(key),"API key echoed");
assert.equal(await term.exited,0,transcript);
assert.equal(answers.length,0);
assert.deepEqual(calls.map(c=>c[1]),["/kb/api/status"]);
assert(transcript.includes('Profile "terminal" configured!'),transcript);
server.stop(true);
console.log("Matched "+count+" Elastic CLI cases including endpoint setup, requests, bodies, errors and output");
