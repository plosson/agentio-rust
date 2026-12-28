import {profileDaemons,clientEnv,type RemoteProfile} from "./profile-daemons";
import {metadataResponse,nestedJson} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
import {existsSync,mkdtempSync,writeFileSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/memory-");
const token="fixture-key-for-graphiti";
const rust=["./target/release/agentio"], bun=["bun","../src/index.ts"];
const ep={uuid:"e-1",group_id:"work",name:"Document",content:"Sam(user): first\n  line",created_at:"today",valid_at:"yesterday",
  source_description:"ref:doc%201 url:https://example.org/a ref:other",entity_edges:["only","shared","gone"]};
const rows=[ep,{...ep,uuid:"e-2",content:"(test) Sam(system): preserve",entity_edges:["only","other"]},
  {...ep,uuid:"e-3",name:"",source_description:"ref:abc%20f%xx",content:"a".repeat(198)+"🌳x",valid_at:null},
  {...ep,uuid:"e-4",source_description:"url:https://example.org",content:"  start\n  end  "}];
const f={uuid:"only",name:"Works",fact:"Sam works here",source_node_uuid:"a",target_node_uuid:"b",episodes:["e-1","e-2"],valid_at:"today"};
const facts=[f,{...f,uuid:"shared",fact:"Sam moved",source_node_uuid:"c",episodes:["e-2","e-3","e-4","unknown"],invalid_at:"tomorrow"},
  {...f,uuid:"other",name:"",fact:"Dogs bark",episodes:null}];
let mode="",count=0,retryReady=0,retryDelay=0;
const calls:any[]=[];
let foreignCalls=0;
const foreign=Bun.serve({hostname:"127.0.0.1",port:0,fetch(){
  foreignCalls++;
  return Response.json(rows);
}});
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url),path=u.pathname.replace(/^\/graph/,"");
  assert.equal(req.headers.get("authorization"),"Bearer "+token);
  assert.equal(req.headers.get("accept"),"application/json");
  const body=await req.text();
  calls.push([req.method,u.pathname+u.search,req.headers.get("content-type"),body]);
  const error=(status:number)=>Response.json({detail:"error "+token},{status});
  if(mode==="typedIds"){
    if(path.startsWith("/episodes/"))return Response.json([{...ep,uuid:7},{...ep,uuid:[7],source_description:"ref:array"}]);
    const candidates=[
      {...f,uuid:1,source_node_uuid:"other",target_node_uuid:3,episodes:["@episode@",[7],"7"]},
      {...f,uuid:2,source_node_uuid:"@node@",target_node_uuid:4,episodes:[]},
    ];
    const around=[{...f,uuid:"@fact@",fact:"Nearby",source_node_uuid:"@node@",episodes:[7]}];
    return new Response(JSON.stringify({facts:path==="/search"?candidates:around})
      .replaceAll('"@episode@"','7.0').replaceAll('"@node@"','3.0').replaceAll('"@fact@"','1.0'));
  }
  if(mode==="metadata"){
    if(path==="/messages"||req.method==="DELETE")return metadataResponse({receipt:"@extra@"},202);
    if(path==="/healthcheck")return metadataResponse({status:"healthy",extra:"@extra@"});
    if(path.startsWith("/episodes/"))return metadataResponse(rows.map(row=>({...row,embedding:"@extra@"})));
    if(path.startsWith("/entity-edge/")){
      const fact=facts.find(f=>path.endsWith("/"+f.uuid));
      return fact?metadataResponse({...fact,extra:"@extra@"}):metadataResponse({detail:"gone",extra:"@extra@"},404);
    }
    if(path==="/search"||path==="/get-memory")
      return metadataResponse({extra:"@extra@",facts:facts.map(f=>({...f,extra:"@extra@"}))});
  }
  if(mode==="metadata-error")return metadataResponse({detail:[{loc:["body","messages",0],msg:"missing",extra:"@extra@"}],extra:"@extra@"},422);
  if(mode==="metadata-broken"&&path.endsWith("/shared"))return new Response(`{"uuid":"shared","episodes":[],"extra":${nestedJson}}{}`);
  if(mode==="metadata-null"&&path.endsWith("/shared"))return metadataResponse({extra:"@extra@",detail:[null]},404);
  if(mode.startsWith("ack-"))return new Response(({ "ack-number":"1e400","ack-null":" null ","ack-broken":`{"extra":${nestedJson}}[]`,
    "ack-deep":"[".repeat(800)+"0"+"]".repeat(800) } as Record<string,string>)[mode],{status:202});
  if(mode==="imported"&&path.startsWith("/episodes/")){
    const group_id=decodeURIComponent(path.slice("/episodes/".length));
    return Response.json([{...ep,group_id,entity_edges:"only"},{...ep,group_id,uuid:"e-2",entity_edges:["only","shared"]}]);
  }
  if(mode==="single-edge"&&path.startsWith("/episodes/"))
    return Response.json([{...ep,entity_edges:"only"},{...ep,uuid:"e-2",entity_edges:"shared"}]);
  if(mode==="invalid-edge"&&path.startsWith("/episodes/"))return Response.json([{...ep,entity_edges:["only",null]}]);
  if(mode==="delete-detail"&&path.endsWith("/only")&&req.method==="DELETE")
    return Response.json({detail:[null]},{status:404});
  if(mode==="null-detail"&&path.endsWith("/shared")&&req.method==="GET")
    return Response.json({detail:[null]},{status:404});
  if(mode==="foreign-plan"&&path.startsWith("/episodes/"))return Response.redirect(foreign.url.href,307);
  if(mode==="foreign-fact"&&path.startsWith("/entity-edge/"))return Response.redirect(foreign.url.href,307);
  if(mode==="wrong-id"&&path.endsWith("/shared"))return Response.json(f);
  if(mode==="wrong-group"&&path.startsWith("/episodes/"))return Response.json([{...ep,group_id:"wrong"}]);
  if(mode==="moved"&&!u.search)return new Response(null,{status:308,headers:{location:u.pathname+"?next=1"}});
  if(mode==="slow-retry"&&calls.length===2)retryDelay=retryReady?performance.now()-retryReady:-1;
  if(mode==="slow-retry"&&calls.length===1){
    const stream=new ReadableStream({
      async start(controller){
        controller.enqueue(Buffer.from("retry"));
        await Bun.sleep(700);
        retryReady=performance.now();
        controller.close();
      }
    });
    return new Response(stream,{status:503});
  }
  if(mode==="cut-token")return new Response("x".repeat(290)+" "+token+" retry later",{status:500});
  if(mode==="retry"&&calls.length<=2)return error(501+calls.length);
  if(mode==="bom-error")return new Response("\ufeff  failed\ufeff"+token+"\u0085end",{status:500});
  if(mode==="detail")return Response.json({detail:[{loc:["body",null,["ref",1],{key:"id"}],msg:"missing"}]},{status:422});
  if(mode==="html")return new Response("<html>error</html>",{status:500});
  if(mode==="plain")return new Response(" failed\n   "+token,{status:500});
  if(mode==="bad")return new Response("bad json");
  if(mode==="validation")return Response.json({detail:[{loc:["body","messages",0],msg:"missing"},{msg:"no"}]},{status:422});
  if(Number(mode))return error(Number(mode));
  if(path==="/healthcheck")return Response.json({status:mode==="sick"?"unhealthy":"healthy"});
  if(path==="/messages")return Response.json({ok:true},{status:202});
  if(path==="/search"||path==="/get-memory"){
    if(mode==="object-facts"||mode==="object-around"&&path==="/get-memory")return Response.json({facts:{}});
    if(mode==="bad-name")return Response.json({facts:[{fact:"different",name:42}]});
    if(mode==="bad-fact")return Response.json({facts:[{fact:42}]});
    if(mode==="scalar")return Response.json(false);
    if(mode==="null-fact")return Response.json({facts:[null]});
    if(mode==="missing-fact")return Response.json({facts:[{}]});
    if(mode==="no-node")return Response.json({facts:[{uuid:"u",fact:"Sam",name:"N"}]});
    if(mode==="primitive")return Response.json({facts:[42,{},false]});
    if(mode==="decimal")return new Response('{"facts":[{"uuid":"u","fact":"Sam","score":1.0,"extra":{"z":0,"1":-0.0}}]}');
    if(mode==="duplicate")return Response.json({facts:[f,f,{...f,uuid:"other",name:"Other",episodes:[]}]});
  }
  if(path==="/search")return Response.json({facts:mode==="empty"?[]:facts});
  if(path==="/get-memory")return Response.json({facts:[{...f,uuid:"nearby",fact:"Airport"},f]});
  if(path.startsWith("/episodes/")){
    if(mode==="sparse")return Response.json([{}, {uuid:"e",name:null,content:null,source_description:null}]);
    if(mode==="null-row")return Response.json([null]);
    if(mode==="number-content")return Response.json([{...ep,content:42}]);
    if(mode==="spaces")return Response.json([{...ep,source_description:"meta\ufeffref:doc%201\ufeffurl:https://example.org/a",content:"Sam(assistant): hello\ufeff \ufeffworld\u0085!"}]);
    if(mode==="warn")return error(500);
    if(mode==="denied")return error(403);
    if(mode==="object")return Response.json({});
    return Response.json(mode==="empty"||!path.endsWith("/work")?[]:rows);
  }
  if(req.method==="DELETE"){
    if(mode==="partial"&&(path.endsWith("/only")||path.endsWith("/e-1")))return error(500);
    if(mode==="abort")return error(401);
    if(mode==="missing")return error(404);
    if(mode==="retry-delete"&&calls.filter(c=>c[0]==="DELETE").length===1)return error(504);
    return Response.json({ok:true});
  }
  return Response.json(facts.find(f=>path.endsWith("/"+f.uuid))??null,{status:path.endsWith("/gone")?404:200});
}});
const base=server.url.origin+"/graph";
const imported={legacy:"  work  ",unicode:"Équipe/2026 ?#%+!",none:""};
let remote=false;
const broken=await interruptedProvider(async req=>{
  const u=new URL(req.url);
  assert.equal(req.headers.get("authorization"),"Bearer "+token);
  calls.push([req.method,u.pathname+u.search,req.headers.get("content-type"),await req.text()]);
  const status=Number(mode.split("-")[1]);
  const data=u.pathname.endsWith("/messages")?{ok:true}:rows;
  return {status,data,chunked:mode.endsWith("chunked")};
});
const hub=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const path=new URL(req.url).pathname;
  assert.equal(req.headers.get("authorization"),"Bearer "+hubToken);
  calls.push([req.method,path]);
  const profiles=["unicode","reader"].map(name=>({name,service:"memory",readOnly:name==="reader",hasCredentials:true}));
  if(path==="/v1/profiles")return Response.json({profiles});
  for(const p of profiles)if(path==="/v1/profiles/memory/"+p.name+"/credentials")
    return Response.json({credentials:{baseUrl:mode.startsWith("broken-")?broken.origin+"/graph":base,token,defaultGroup:imported.unicode},readOnly:p.readOnly});
  return Response.json({error:"unknown route"},{status:404});
}});
const hubToken="agio1."+Buffer.from(JSON.stringify({v:1,url:hub.url.origin,kid:"fixture"})).toString("base64url")+".demo";
let activeHub:RemoteProfile|undefined,restricted=false;
async function run(client:string[],args:string[],input="",side=client===rust?"rust":"bun"){
  calls.length=0;retryReady=retryDelay=0;
  const env={...process.env,HOME:home,AGENTIO_HOME:home+"/"+side,AGENTIO_PASSPHRASE:"synthetic memory passphrase",
    AGENTIO_TOKEN:remote?hubToken:"",AGENTIO_MEMORY_TOKEN:mode==="prompt"?"":token,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  if(activeHub)Object.assign(env,clientEnv(activeHub,side,restricted),{AGENTIO_MEMORY_TOKEN:""});
  const child=Bun.spawn([...client,...args],{env,stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  if(activeHub)for(const grant of [activeHub.token,activeHub.restricted])assert(!(out+err).includes(grant));
  assert(!out.includes(token)&&!err.includes(token),"credential exposed");
  if(mode==="slow-retry"){
    assert.equal(calls.length,2,JSON.stringify(calls.map(c=>c[1])));
    assert(retryDelay>=350,"retry started before the first answer finished and the backoff elapsed");
  }
  const raw=calls.find(c=>c[1]==="/graph/messages")?.[3];
  const msg=raw && JSON.parse(raw).messages[0];
  if(msg){
    assert.match(msg.uuid,/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/);
    if(!code)assert(out.includes(msg.uuid));
    return JSON.parse(JSON.stringify({code,out,err,calls}).replaceAll(msg.uuid,"UUID"));
  }
  return {code,out,err,calls:calls.splice(0)};
}
for(const side of ["rust","bun"])assert.equal((await run(rust,["vault","init","--no-migrate"],"",side)).code,0);
async function compare(args:string[],scenario="",input="",ok=true){
  mode=scenario;
  const cmd=["memory",...args];
  const expected=await run(bun,cmd,input),actual=await run(rust,cmd,input);
  assert.deepEqual(actual,expected,cmd.join(" ")+" "+scenario);
  assert.equal(expected.code===0,ok,JSON.stringify(expected));
  if(scenario.startsWith("broken-")){
    const api=actual.calls.filter(c=>c[1].startsWith("/graph/"));
    assert.equal(api.length,1,"unexpected replay or follow-up");
    assert.notEqual(api[0][0],"DELETE");
  }
  if(activeHub){
    if(!ok){
      assert.match(actual.out+actual.err,/read-only/);
      assert.equal(actual.calls.length,0);
    }else{
      assert(actual.calls.length>0);
      if(args[0]==="forget")assert(actual.calls.some(c=>c[0]==="DELETE"));
      if(args[0]==="add")assert.equal(actual.calls.filter(c=>c[1]==="/graph/messages").length,1);
    }
  }
  if(scenario==="null-detail")assert(!actual.calls.some(c=>c[0]==="DELETE"));
  if(scenario==="imported"&&args.includes("reader"))assert(actual.calls.every(c=>c[1].startsWith("/v1/")));
  if(scenario.startsWith("ack-")||scenario==="metadata"&&args[0]==="add")
    assert.equal(actual.calls.filter(c=>c[1]==="/graph/messages").length,1);
  if(["metadata-null","metadata-broken"].includes(scenario))assert(!actual.calls.some(c=>c[0]==="DELETE"));
  count++;
}
const setup=["profile","add"];
await compare([...setup,"main","--url",base+"/","--token-stdin","--group"," work "],"",token+"\n");
for(const op of ["search","entity"])await compare([op,"Sam","--profile","main","--json"],"typedIds");
for(const scenario of ["metadata","ack-number","ack-null","ack-broken","ack-deep"])
  await compare(["add","--profile","main","--ref","new","--text","meeting","--json"],scenario,"",!["ack-null","ack-broken"].includes(scenario));
await compare([...setup,"metadata","--url",base,"--group","work"],"metadata");
for(const flags of [[],["--json"]]){
  for(const args of [["episodes"],["search","Sam"],["entity","Sam"],["forget","--ref","doc 1","--yes"]])
    await compare([...args,"--profile","main",...flags],"metadata");
  await compare(["episodes","--profile","main",...flags],"metadata-error","",false);
  for(const scenario of ["metadata-broken","metadata-null"])
    await compare(["forget","--ref","doc 1","--yes","--profile","main",...flags],scenario,"",false);
}
await compare(["episodes","--profile","main"],"slow-retry");
mode="cut-token";
const cut=await run(rust,["memory","episodes","--profile","main","--json"]);
assert.equal(JSON.parse(cut.out).message,"Graphiti server error: "+"x".repeat(290)+" [token] r…");
await compare([...setup,"bare","--url",base]);
await compare([...setup,"prompt","--url",base],"prompt",token+"\n");
await compare([...setup,"reader","--url",base,"--read-only","--group","work"]);
for(const mode of ["warn","empty","denied","sick","401"])
  await compare([...setup,"test"+mode,"--url",base,"--group","work"],mode,"",["warn","empty"].includes(mode));
for(const flags of [["--token-stdin"],["--group","a b"],["--profile","x"],["--url","file:///tmp"]])
  await compare([...setup,"bad","--url",base,...flags],"","",false);
const main=["--profile","main"],add=["add","--ref"," doc 1 ",...main],forget=["forget","--ref","doc 1",...main];
const beforeHubs=count;
await profileDaemons(side=>({...process.env,HOME:home,AGENTIO_HOME:home+"/"+side,AGENTIO_PASSPHRASE:"synthetic memory passphrase",
  AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"}),["memory/main","memory/reader"],async daemon=>{
  activeHub=daemon;
  for(const [name,limited] of [["main",false],["main",true],["reader",false]] as const){
    restricted=limited;
    const writable=!limited&&name==="main";
    const flags=["--profile",name,"--json"];
    for(const args of [["search","Sam"],["entity","Sam"],["episodes"]])await compare([...args,...flags]);
    await compare(["add","--ref","new","--text","-","--time","2026-03-14T01:00:00+02:00",...flags],"","meeting",writable);
    await compare(["forget","--ref","doc 1","--yes",...flags],"","",writable);
    await compare(["forget","--ref","doc 1","--keep-facts","--yes",...flags],"","",writable);
  }
  activeHub=undefined;
});
console.log("Matched",count-beforeHubs,"Memory comparisons through both daemons");
// Imported names are server identifiers, while explicit flags are validated.
for(const side of ["rust","bun"]){
  const path=home+"/"+side+"/vault.enc",pw="synthetic memory passphrase";
  const vault=JSON.parse(await decryptVault(await Bun.file(path).text(),pw));
  for(const [name,defaultGroup] of Object.entries({...imported,parent:"..",malformed:{}})){
    vault.config.profiles.memory.push(name);
    vault.credentials.memory[name]={...vault.credentials.memory.main,defaultGroup};
  }
  writeFileSync(path,await encryptVault(JSON.stringify(vault),pw));
}
for(const profile of ["legacy","unicode","none"]){
  for(const args of [["search","Sam"],["episodes"],["entity","Sam"],["add","--ref","new","--text","meeting"],["forget","--ref","doc 1","--yes"]]){
    await compare([...args,"--profile",profile,"--json"],"imported","",profile!=="none"||args[0]==="search");
  }
  await compare(["episodes","--profile",profile,"--group"," work "],"imported");
  await compare(["search","Sam","--profile",profile,"--group","Équipe/2026"],"imported","",false);
}
for(const profile of ["parent","malformed"]){
  const result=await run(rust,["memory","forget","--ref","doc 1","--yes","--profile",profile]);
  assert.notEqual(result.code,0);
  assert.equal(result.calls.length,0);
}
remote=true;
for(const scenario of ["broken-200","broken-200-chunked","broken-401","broken-403","broken-429"]){
  for(const args of [["episodes"],["forget","--ref","doc 1","--yes"],["add","--ref","new","--text","meeting"]])
    await compare([...args,"--profile","unicode","--json"],scenario,"",false);
}
await compare(["add","--ref","new","--text","once","--profile","unicode"],"broken-503-chunked","",false);
broken.stop();
for(const args of [["search","Sam"],["episodes"],["entity","Sam"],["add","--ref","new","--text","meeting"],["forget","--ref","doc 1","--yes"]]){
  await compare([...args,"--profile","unicode","--json"],"imported");
  if(["add","forget"].includes(args[0]))await compare([...args,"--profile","reader"],"imported","",false);
}
remote=false;
hub.stop(true);
for(const flags of [[],["--json"]]){
  await compare([...forget,"--yes",...flags],"single-edge");
  await compare([...forget,"--yes","--keep-facts",...flags],"single-edge");
  await compare([...forget,"--yes",...flags],"null-detail","",false);
  await compare([...forget,"--yes",...flags],"delete-detail","",false);
}
// Bun resolves case-insensitive TZ names at process startup. Exercise
// both CLIs in fresh processes instead of resetting the parent clock.
const originalTZ=process.env.TZ;
try {
  for(const [zone,time] of [
    ["europe/brussels","2026-03-29T02:30"],["EUROPE/BRUSSELS","2026-10-25T02:30"],
    ["US/Pacific-New","2026-03-08T02:15"],["Canada/East-Saskatchewan","2026-07-14T16:30"]
  ]){
    process.env.TZ=zone;
    await compare([...add,"--time",time,"--text","meeting"]);
  }
} finally {
  if(originalTZ===undefined)delete process.env.TZ;
  else process.env.TZ=originalTZ;
}
for(const time of ["Saturday, March 14, 2026 9:17 AM","Sat Mar 14 09:17:12 2026","03/14/2026, 9:17:12\u202fAM",
 "2026-03-14 09:17:12:5 UTC","2026-03-14 09:17:12.5 UTC","2026-03-14 09:17:12:999+02:00",
 "2026-03-14 09: 17: 12: 9","14 Mar 2026 09::12","03/14/2026 09:17:",
 "9:17 AM 14 Mar 2026","09:17:12+0100 2026-03-14","02:15 2026-03-29","03/14/2026Z",
 "2026/03","1/2","4 Sept 2026","Sept. 4, 2026","2026,03,04",
 "2026-Mar-14","March 2026","02/29/2026","03/14/2026 24:00","14 Mar 2026 09:17:12 GMT+5:30",
 "14 Mar 2026 09:17:12 GMT +0530","03/14/2026 9:17 AM UTC -04:00","2026-03-14 09:17 PST-0800",
 "-270000-01-02","+270000-01-02","03/14/2026, 9:17:12 AM","14-Mar-2026","2026/03/14 04:30:00+0100",
 "2026","2026-03","2026-02-29","2026-03-14T01:00Z","2026-03-14T24:00:00Z","2026-03-14T01:02:03.1234567+0200",
 "2026-03-29T02:00","2026-03-29T03:00","2026-10-25T02:00","2026-10-25T03:00","2026-10-25T03:00:00.999",
 "2026-03-14T00:00:00z","2026-03-29T02:30","2026-10-25T02:30","03/14/2026","2026/03/14","March 14, 2026","14 March 2026",
 "March 14, 2026 10:34:12 GMT","2026-03-14 10:34:56 UTC","Sat Mar 14 2026 11:34:12 GMT+0100 (Central European Standard Time)"])
  await compare([...add,"--time",time,"--text","meeting"]);
for(const time of ["2026-03-14T09:17:12:005Z","2026-03-14 09:17:59:1000","2026-03-14 24:00:00:1",
 " 2026-03-14T00:00:00Z ","2026-03-14T24:01Z","2026-03-14T23:59:60Z","2026-00-01","2026-03-32","2026--01"])
  await compare([...add,"--time",time,"--text","invalid"],"","",false);
await compare(["add","--ref","\ufeffa b\ufeff","--name","\ufeffName\ufeff","--url","\ufeffhttps://example.org/\ufeff","--text","ok",...main]);
await compare(["episodes","--ref","\ufeffdoc 1\ufeff","--scan","\ufeff3\ufeff","--limit","\ufeff1\ufeff",...main],"spaces");
await compare(["search","x","--group","\ufeffwork\ufeff","--group","work",...main],"spaces");
await compare(["entity","\ufeffSam\ufeff",...main],"duplicate");
await compare(["search","\ufeff",...main],"","",false);
await compare(["episodes","--group","\u0085work",...main],"","",false);
for(const scenario of ["sparse","spaces","null-row","number-content"])
  for(const flags of [[],["--json"]])await compare(["episodes",...main,...flags],scenario,"",["sparse","spaces"].includes(scenario));
for(const scenario of ["primitive","decimal","null-fact","missing-fact"])
  await compare(["search","x",...main,"--json"],scenario,"",scenario!=="null-fact");
for(const scenario of ["duplicate","no-node","missing-fact","null-fact"])
  await compare(["entity","Sam",...main,"--json"],scenario,"",["duplicate","no-node"].includes(scenario));
for(const scenario of ["bom-error","detail"])await compare(["episodes",...main],scenario,"",false);
await compare([...forget,"--yes"],"spaces");
await compare([...forget,"-yy"],"single-edge");
await compare([...forget,"-y-json"],"single-edge");
for(const scenario of ["bad-name","bad-fact","object-facts","object-around"])await compare(["entity","Sam",...main],scenario,"",false);
await compare(["search","Sam",...main],"scalar");
for(const scenario of ["null-row","number-content"])await compare([...forget,"--yes"],scenario,"",false);
for(const scenario of ["wrong-id","wrong-group","foreign-plan","foreign-fact","invalid-edge"]){
  mode=scenario;
  const result=await run(rust,["memory",...forget,"--yes"]);
  assert.equal(result.code,5,scenario+" "+result.err);
  assert(!result.calls.some(c=>c[0]==="DELETE"));
  assert.equal(foreignCalls,0);
}
await compare(["search","Sam",...main],"moved");
for(const json of [[],["--json"]]){
  await compare([...add,"--time","2026-03-14","--text"," an idea ","--url","HTTPS://EXAMPLE.ORG/a b",...json]);
  await compare([...add,"--text","-",...json],"","\ufeff hello \ufeff");
  await compare([...add,"--name"," custom ","--time","2026-03-14T01:00:00+02:00","--text","-",...json],"","via stdin\n");
  for(const args of [["episodes"],["episodes","--ref","doc 1","--scan","2","--limit","1"],["entity"," Sam "],["entity","Sam","--limit","1"],
    ["entity","absent"],["search"," Sam ","--group","work","--group","work","--group","demo"],["search","all","--profile","bare"]])
    await compare([...args,...(args.includes("--profile")?[]:main),...json]);
  for(const op of [["episodes"],["search","q"],["entity","Sam"]])await compare([...op,...main,...json],"empty");
  await compare([...forget,...json],"","",false);
  for(const mode of ["","empty","partial","missing","abort"])await compare([...forget,"--yes",...json],mode,"",!["partial","abort"].includes(mode));
  await compare([...forget,"--keep-facts","-y",...json]);
}
for(const args of [[...add],[...add,"--text","  "],[...add,"--url","ftp://x"],[...add,"--name"," "],[...add,"--time","invalid"],
  ["entity"," "],["search"," "],["episodes","--ref"," "],["episodes","--group","!"],["episodes","--profile","bare"],
  ["add","--ref","d","--profile","reader"],["forget","--ref","d","--profile","reader"]])
  await compare([...args,...(args.includes("--profile")?[]:main)],"","",false);
for(const scenario of ["html","plain","validation","bad","object","400","401","403","404","429","500","504"])
  await compare(["episodes",...main,"--json"],scenario,"",false);
await compare([...add,"--text","exactly once"],"503","",false);
await compare(["search","Sam",...main],"retry");
await compare([...forget,"--yes"],"retry-delete");
for(const [answer,expected] of [["n","Cancelled"],["yes","Forgot ref doc 1"]]){
  mode="";
  const result=await run(["script","-qec","./target/release/agentio memory forget --profile main --ref 'doc 1'","/dev/null"],[],answer+"\n","rust");
  assert.equal(result.code,0,result.err);
  assert(result.out.includes("Forget 2 episodes for ref doc 1 in group work and 2 facts extracted only from them? (y/n)"),result.out);
  assert(result.out.includes(expected),result.out);
  assert.equal(result.calls.filter(c=>c[0]==="DELETE").length,answer==="yes"?4:0);
}
foreign.stop(true);server.stop(true);
console.log("Matched "+count+" Memory CLI cases including requests, output, retries and partial deletions");
