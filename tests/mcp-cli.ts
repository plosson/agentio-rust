import {nestedJson} from "./nested-json";
import { strict as assert } from "node:assert";
import { resolve } from "node:path";
import { readdirSync, existsSync, mkdtempSync, writeFileSync, rmSync, readFileSync } from "node:fs";
import { decryptVault, encryptVault } from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/mcp-cli-"),pass="disposable MCP CLI vault";
const binary=resolve("./target/release/agentio");
const envs=["bun","rust"].map(name=>({...process.env,HOME:home,AGENTIO_HOME:home+"/"+name,
  AGENTIO_PASSPHRASE:pass,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"}));
for(const env of envs)assert.equal(Bun.spawnSync([binary,"vault","init","--no-migrate"],{env}).exitCode,0);
const tools=[
  {name:"findRecord",description:"Find a record\nHelp",annotations:{readOnlyHint:true},inputSchema:{type:"object",
    required:["recordId","team"],properties:{recordId:{type:"integer"},team:{type:"string"},active:{type:"boolean"},
      cost:{type:["null","number"]},tags:{type:"array",items:{type:"integer"}},data:{type:"object"},profile:{type:"string"},
      "arg-profile":{type:"string"},"no-cache":{type:"boolean"},mode:{enum:["none","all"]},rank:{enum:[1,2]},acceptChanges:{type:"string"}}}},
  {name:"find_record",annotations:{readOnlyHint:true,title:"Other"}},
  {name:"writeItem",description:"Write something"},
  {name:"tools",annotations:{readOnlyHint:true}}
];
let pages=0;
let events:any[]=[],scenario="",attempt=0,count=0,failures=0;
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const legacy=new URL(req.url).pathname==="/legacy";
 const raw=await req.text();
 const body=req.method==="DELETE"?{}:JSON.parse(raw);
 const {method,id,params}=body;
 events.push({body,raw,method:req.method,headers:["mcp-method","mcp-name","mcp-protocol-version","mcp-session-id","authorization","x-team"].map(k=>req.headers.get(k))});
 if(req.method==="DELETE")return new Response(null,{status:204});
 const reply=(result:any,headers={})=>Response.json({jsonrpc:"2.0",id,result},{headers});
 const error=(code:number,message:string,status=200,data?:any)=>Response.json({jsonrpc:"2.0",id,error:{code,message,data}},{status});
 if(method==="server/discover"){
   if(legacy)return error(-32601,"no discovery",400);
   if(scenario==="negotiate"&&id===1)return error(-32020,"change version",400,{supported:["2026-03-01"]});
   return reply({serverInfo:{title:"Example"},instructions:"fixture",supportedVersions:["2026-03-01"]});
 }
 if(method==="initialize")return reply({protocolVersion:"2025-03-26",serverInfo:{name:"Legacy"}},{"mcp-session-id":"session-"+(++attempt)});
 if(method==="notifications/initialized")return new Response(null,{status:202});
 if(method==="tools/list"){
   if(scenario==="binding")return reply({tools:[{name:"convert",inputSchema:{type:"object",properties:{
     arr1:{type:"array",items:{type:"integer"}},"arr-1":{type:"array",items:{type:"integer"}},
     matrix:{type:"array",items:{type:"array",items:{type:"integer"}}},
     switches:{type:"array",items:{type:"array",items:{type:"boolean"}}},
     records:{type:"array",items:{type:"object"}},items:{type:"array",items:null},
     group:{type:"string",enum:["a",null,{},["b","c"]]},meta:{type:"object"},
     sample:{type:"number",enum:[1e-6,1.5,null]},word:{type:"string",description:"\ufeff Label \ufeff\nMore"},
     empty:{type:"string",description:"  "},x1:{type:"string"},"x-1":{type:"string"},
     numbers:{type:"array",items:{type:"integer"}},enabled:{type:"boolean"},
   }}}]});
   if(scenario==="bad-flags")return reply({tools:[{name:"numbers",inputSchema:{properties:{"2":{type:"number"}}}}]});
   if(scenario==="catalog-numeric"||scenario==="catalog-equivalent"){
     const schema=scenario==="catalog-numeric"?'{"type":"object","properties":{"size":{"type":"number","minimum":1.0,"multipleOf":1e-6,"default":{"3":{},"2":{}}}}}':'{"type":"object","properties":{"size":{"type":"number","minimum":1,"multipleOf":0.000001,"default":{"2":{},"3":{}}}}}';
     return new Response('{"jsonrpc":"2.0","id":'+id+',"result":{"ttlMs":321,"tools":[{"name":"numbers","inputSchema":'+schema+'}]}}');
   }
   if(scenario.startsWith("catalog")){
     pages++;
     if(pages<3)return reply({tools:[],nextCursor:"same",ttlMs:321});
     const reversed=scenario==="catalog-order";
     return reply({tools:[
       {name:"custom",annotations:{readOnlyHint:true,extra:scenario==="catalog-v2"?2:1},description:"Custom",inputSchema:null},
       {name:"ordered",inputSchema:reversed?{properties:{},type:"object"}:{type:"object",properties:{}}},
       {name:"fallback",annotations:{title:"Title"},title:42,description:null},
       {name:"duplicate",description:"First"},{name:"duplicate",description:"Last",annotations:{readOnlyHint:true}},
     ]});
   }
   if(!params.cursor)return reply({tools:tools.slice(0,2),nextCursor:"next",ttlMs:1000});
   return reply({tools:scenario==="changed"?[{...tools[2],annotations:{readOnlyHint:true}},{name:"newRead",annotations:{readOnlyHint:true}}]:tools.slice(2),ttlMs:2000});
 }
 if(method!=="tools/call")return new Response("no",{status:400});
 if(scenario==="expired"&&attempt===1)return new Response(null,{status:404});
 if(scenario.startsWith("http"))return new Response("plain",{status:Number(scenario.slice(4))});
 if(scenario.startsWith("rpc"))return error(Number(scenario.slice(3)),"bad args",scenario==="rpc-32601"?400:200);
 if(scenario==="bom")return new Response('\ufeff'+JSON.stringify({id,result:{content:[{type:"text",text:"message"}]}}));
 if(scenario==="bad-byte")return new Response(new Blob(['{"id":'+id+',"result":{"content":[{"type":"text","text":"',new Uint8Array([255]),'"}]}}']));
 if(scenario==="bom-error")return new Response('\ufeff'+JSON.stringify({id,error:{code:-32602,message:"rejected"}}),{status:400});
 if(scenario==="sse-bom")return new Response('\ufeffdata: {"method":"notifications/progress"}\r\n\r\ndata: {"method":"notifications/progress","params":{"n":1.0,"3":0.000001,"2":9007199254740993}}\n\ndata: {"id":'+id+'.0,\ndata:\ufeff"result":{"content":[{"type":"text","text":"done"}]}}',{headers:{"content-type":"text/event-stream; charset=utf-8"}});
 if(scenario==="sse-byte")return new Response(new Blob(['data: {"id":'+id+',"result":{"content":[{"type":"text","text":"bad ',new Uint8Array([255]),'"}]}}']),{headers:{"content-type":"text/event-stream"}});
 if(scenario==="coerce")return reply({content:[{type:"text",text:false},{type:"resource_link",uri:null},{type:"resource",resource:{n:1e-6}},{type:"image",mimeType:""},{type:"text"},{type:"resource"},{}]});
 if(scenario.startsWith("units:")){
   const [,transport,kind]=scenario.split(":");
   const value={["key\ud800"]:"\udc00",literal:"\0d800\\ud800",pair:"🎧"};
   const content=[{type:"text",text:"cut\ud83c"},{type:"resource",resource:value},{type:"resource_link",uri:"test:\udc00"}];
   const result=kind==="structured"?{structuredContent:value}:kind==="string"?{content:"\ud800🎧"}:
     {content,structuredContent:value,isError:kind==="failure"};
   const message=kind==="error"?{id,error:{code:-32602,message:"failed\ud800"}}:{id,result};
   if(transport==="http")return Response.json(message);
   const progress={method:"notifications/progress",params:value};
   return new Response([progress,message].map(m=>"data: "+JSON.stringify(m)+"\n\n").join(""),{headers:{"content-type":"text/event-stream"}});
 }
 if(scenario.startsWith("result:"))return reply(JSON.parse(scenario.slice(7)));
 if(scenario==="absent-result")return Response.json({jsonrpc:"2.0",id});
 if(scenario==="null-result")return reply(null);
 if(scenario==="nonboolean-error")return reply({isError:1,content:[{type:"text",text:"server failure"}]});
 if(scenario==="empty")return reply({});
 if(scenario==="failure")return reply({isError:true,content:[{type:"text",text:"failed"}]});
 if(scenario==="failure-empty")return reply({isError:true});
 if(scenario==="structured")return reply({structuredContent:{example:1}});
 if(scenario==="mixed")return reply({content:[{type:"resource_link",uri:"file:///demo"},{type:"resource",resource:{text:"test"}},{type:"image",mimeType:"image/png"}]});
 const result={structuredContent:params.arguments,content:[{type:"text",text:"done"}]};
 if(scenario.startsWith("sse")){
   const stream='data: not-json\r\n\r\ndata: {"method":"notifications/progress","params":{"progress":1}}\r\n\r\ndata: {"id":999,"result":{}}\n\n';
   const type=scenario==="sse-named"?'text/event-stream; name="événements"':"text/event-stream";
   return new Response(stream+(scenario==="sse-empty"?"":'data: '+JSON.stringify({id,result})),{headers:{"content-type":type}});
 }
 return reply(result);
}});
const url=server.url.origin;
function norm(s:string){return s.replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d.\d{3}Z/g,"<timestamp>");}
async function run(args:string[],rust:boolean,input:string){
 events=[];attempt=0;pages=0;
 const child=Bun.spawn([...(rust?[binary]:["bun",resolve("../src/index.ts")]),...args],{env:envs[Number(rust)],cwd:envs[Number(rust)].AGENTIO_HOME,stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
 const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 assert(status!==null);
 const output=args[0]==="status"?out.replace(envs[Number(rust)].AGENTIO_HOME,"<home>"):out;
 return {status,out:norm(output),err:norm(err),events};
}
async function check(args:string[],mode="",input=""){
 scenario=mode;
 const expected=await run(args,false,input),actual=await run(args,true,input);
 count++;
 try{assert.deepEqual(actual,expected)}catch(e){
   failures++;
   const a={...actual,events:undefined},b={...expected,events:undefined};
   console.error(count,args.join(" "),mode,JSON.stringify(a)===JSON.stringify(b)?"wire":JSON.stringify(b).slice(0,280)+" got "+JSON.stringify(a).slice(0,220));
   if(failures<=6)console.error((e as Error).message.slice(0,550));
 }
}
try {
 await check(["mcp","list"]);
 await check(["mcp","remove","absent"]);
 for(const name of ["x","Bad","123","gmail","vault"])await check(["mcp","add",name,url]);
 await check(["mcp","add","bad","bad"]);
 await check(["mcp","add","bad",url,"--header","missing"]);
 await check(["mcp","add","demo",url,"--profile","one","--read-only","--bearer","fixture","--header","X-Team: group"],"negotiate");
 await check(["mcp","add","archive",url+"/legacy","--bearer","fixture"]);
 await check(["mcp","add","demo",url]);
 await check(["mcp","remove","demo"]);
 await check(["mcp","list"]);
 await check(["mcp","list","--json"]);
 await check(["demo","tools"]);
 await check(["demo","tools","--json"]);
 for(const path of ["","profile","profile list","profile add","profile rename","profile update","profile remove","tools","refresh","call","find-record","find-record-2","write-item","tools-tool"]){
   await check(["demo",...(path?path.split(" "):[]),"--help"]);
 }
 for(const args of [[],["profile"],["help","call"],["nope"],["findRecord"],
    ["help","profile","rename"],["profile","help","add"],["profile","help","remove"],["profile","help","missing"],
    ["profile","rename","--profile","one","-h"],["profile","add","--profile","x","--help"],
    ["find-record","--record-id","3","--help"],["find-record","--help","--bad"],
    ["call","findRecord","-h"],["call","--help","x"],["tools","--json","--help"],
    ["--help","call"],["--json"],["unknown","--help"],["profile","bad"],["profile","--bad"]])await check(["demo",...args]);
 for(const args of [[],["--help"],["skill","--list"],["skill","demo"],["skill","archive"],["docs","--service","demo,archive"],["docs","--service","demo","--format","json"],["docs"],["docs","--format","json"]])await check(args);
 for(const args of [["skill"],["skill","unknown"],["skill","--bad"],["skill","demo","extra"],["skill","demo","--list"],["docs","--format","bad"],["docs","--format"],["docs","--bad"],["docs","foo"],["docs","--service","missing"],["skill","--list","--all"]])await check(args);
 // Implicit help and flags after operands must see the discovered services.
 for(const action of ["add","rename","remove","reauth"]){
   await check(["profile",action,"--help"]);
   await check(["profile","help",action]);
   await check(["profile","help","--",action]);
   await check(["profile","--","help",action]);
   await check(["profile",action,"demo","-h"]);
   await check(["profile",action,"--help","demo"]);
 }
 // The launcher consumes one leading separator. The next one belongs
 // to the root command and must reach the selected MCP action.
 for(const args of [[],["demo","tools"],["demo","profile","list"],["demo","tools","--json"],
    ["unknown","--help"]])await check(["--","--",...args]);
 // Group separators forward literal operands to the selected MCP action.
 for(const args of [["--","tools"],["--","tools","--json"],["--","profile","list"],
   ["profile","--","list"],["profile","--","list","--help"],["--","profile","list","--json"],
   ["--","profile","help","list"],["--","help","tools"],["--","unknown"],["--","--help"],
   ["--","find-record","--help"],["--","call","findRecord"],["--","call","--help"],
   ["--","call","--","findRecord"],["--","write-item"]])await check(["demo",...args]);
 await check(["skill","--all"]);
 const dirs=envs.map(env=>env.AGENTIO_HOME+"/claude/skills/");
 const names=readdirSync(dirs[0]).sort();
 assert.deepEqual(readdirSync(dirs[1]).sort(),names);
 assert(names.includes("agentio-demo")&&names.includes("agentio-archive"));
 for(const name of names){
   const files=dirs.map(dir=>readFileSync(dir+name+"/SKILL.md","utf8"));
   assert.equal(files[1],files[0],name);
 }
 console.log("Matched "+names.length+" generated skill files");
 for(const env of envs)env.AGENTIO_PASSPHRASE="unavailable vault passphrase";
 for(const args of [["--help"],["docs","--service","demo"],["skill","--list"]])await check(args);
 for(const env of envs)env.AGENTIO_PASSPHRASE=pass;
 for(const env of envs)env.AGENTIO_SAFE_MODE="1";
 for(const args of [["--help"],["docs","--service","demo"],["skill","--list"]])await check(args);
 for(const env of envs)delete env.AGENTIO_SAFE_MODE;
 await check(["demo","write-item"]);
 await check(["demo","call","writeItem","--json"]);
 await check(["demo","call","absent"]);
 await check(["demo","call"]);
 await check(["demo","tools","--raw"]);
 await check(["demo","refresh","--input-json","{}"]);
 await check(["demo","find-record","--record-id"]);
 await check(["demo","find-record","--json"]);
 const base=["demo","find-record","--record-id","3","--team","dev"];
 // Piped output from another command can contain any JSON string. Compare
 // raw request bodies too, including the second call after session renewal.
 const units=JSON.stringify({["k\ud800"]:"v\udc00",pair:"🎧",literal:"\\ud800",team:"\udfff"});
 const nul=JSON.stringify({["k\0d800"]:"\0!x",other:"\0d800"});
 const unitsFile=home+"/units.json";
 writeFileSync(unitsFile,units);
 for(const cmd of [base,["demo","call","findRecord"]]){
   for(const source of [units,"@"+unitsFile]){
     await check([...cmd,"--input-json",source,"--json"],"",nul);
   }
   await check([...cmd,"--input-json",nul,"--raw"],"sse",units);
   await check([...cmd,"--json"],"",units);
   await check([...cmd,"--json"],"",'["\\ud800","\\u0000d800"]');
   await check([...cmd,"--json"],"",'{"value":"\\ud800","next":bad}');
 }
 for(const source of [units,"@"+unitsFile]){
   await check([...base,"--data",source,"--json"],"",nul);
   await check([...base,"--data",source,"--input-json",nul,"--json"],"sse",units);
   await check(["archive","write-item","--input-json",source,"--json"],"expired",nul);
   const attempts=events.filter(e=>e.body.method==="tools/call");
   assert.equal(attempts.length,2);
   assert.equal(attempts[1].raw,attempts[0].raw);
   assert.deepEqual(attempts[1].body.params.arguments,{...JSON.parse(nul),...JSON.parse(units)});
 }
 await check([...base,"--tags",'["\\ud800","\\u0000d800"]',"--json"],"",units);
 // A server can truncate an emoji between UTF-16 units. Compare the
 // terminal display as well as lossless JSON, including nested resources.
 for(const transport of ["http","sse"]){
   for(const kind of ["mixed","structured","failure","error","string"]){
     for(const flags of [[],["--json"],["--raw"],["--raw","--json"]])
       await check([...base,...flags],"units:"+transport+":"+kind);
   }
 }
 // Text conversion happens only when displaying a tool result or its failure.
 // JSON and raw views can still return the original data on success.
 const bad={toString:null};
 for(const content of [null,false,42,{},"🎧a",[null],[{type:"text",text:"first"},null],
     [{type:"text",text:bad}],[{type:"resource_link",uri:[bad]}],[{type:bad}],
     [{type:"image",mimeType:bad}],[{type:"resource",resource:bad}]]){
   for(const flags of [[],["--json"],["--raw"]]){
     await check([...base,...flags],"result:"+JSON.stringify({content,structuredContent:{answer:1}}));
   }
   await check(["demo","call","findRecord","--json"],"result:"+JSON.stringify({content,isError:true}));
 }
 for(const flags of [[],["--raw"],["--json"]]){
   await check([...base,...flags],"result:"+JSON.stringify({__raw:{n:2},content:[{type:"text",text:"first"}]}));
 }
 await check([...base,"--data",nestedJson,"--json"]);
 await check([...base,"--data",nestedJson,"--json"],"sse");
 await check([...base,"--json"],"sse-named");
 await check([...base,"--input-json",nestedJson,"--json"]);
 await check([...base,"--json"],"",nestedJson);
 const overflow='{"limit":1e309,"scores":[-1e500,"1e309",1e-500]}';
 await check([...base,"--data",overflow,"--json"]);
 await check([...base,"--input-json",overflow,"--json"]);
 await check([...base,"--json"],"",overflow);
 await check(["demo","call","findRecord","--input-json",overflow,"--json"]);
 await check([...base,"--cost","1e309","--json"]);
 for(const flags of [["--cost","NaN"],["--active","bad"],["--mode","wrong"],["--rank","0"],["--tags","3","a"],["--data","oops"],["--input-json","[]"],["--input-json","false"],["--input-json","{"],["--record-id","4.1"]])await check([...base,...flags]);
 writeFileSync(home+"/input.json",'{"team":"file","recordId":7}');
 await check(["demo","find-record","--input-json","@"+home+"/input.json","--json"]);
 await check([...base,"--data","@"+home+"/input.json","--tags","3","4","--tags","5","--json"]);
 await check([...base,"--active","--arg-profile","a","--arg-arg-profile","b","--arg-no-cache","false","--accept-changes","c","--json"]);
 await check([...base,"--record-id","0x20","--cost","1e3","--json"]);
 for(const raw of ["0x+1","0B+1","0o+1","0xF_F","0x10000000000000000","0x10000000000000801","0b"+"1".repeat(1025)])
   await check([...base,"--record-id",raw,"--json"]);
 await check([...base,"--json","--input-json",'{"recordId":1,"extra":2}'],"",'{"team":"stdin","stuff":"ok"}');
 for(const input of ["bad","  \n","\ufeff",' \ufeff{"team":"x"}\ufeff ', '{"x": [1,]}', '{"x": not}', '{"x":"☃","z":}', '{"n":1.0,"3":0.000001,"2":9007199254740993}', '[1,2]', 'false'])
   await check([...base,"--json"],"",input);
 const malformed=home+"/bytes.json";
 writeFileSync(malformed,Buffer.concat([Buffer.from('{"name":"'),Buffer.from([255]),Buffer.from('"}')]));
 await check([...base,"--input-json","@"+malformed,"--json"]);
 for(const flags of [["--cost","\ufeff"],["--cost","\u0085"],["--tags","\ufeff[1,2]"],["--record-id","9007199254740993"],["--cost","0.000001"]])
   await check([...base,...flags,"--json"]);
 for(const flags of [[],["--json"],["--raw"],["--raw","--json"]])await check([...base,...flags]);
 await check(["demo","call","findRecord","--input-json",'{"arbitrary":"yes"}',"--json"]);
 await check(["demo","find-record-2"]);
 await check(["demo","tools-tool"]);
 for(const mode of ["absent-result","null-result","nonboolean-error","bom","bad-byte","bom-error","sse-bom","sse-byte","coerce","http401","http403","http503","http200","rpc-32601","rpc-32602","rpc-32800","sse","sse-empty","empty","mixed","structured","failure","failure-empty"])await check(base,mode);
 for(const mode of ["","bom","sse-bom","sse-byte","expired","http404","rpc-32602","sse"])await check(["archive","write-item","--json"],mode);
 await check(["demo","refresh","--json"],"changed");
 await check(["docs","--service","demo","--format","json"]);
 await check(["demo","new-read"]);
 await check(["demo","refresh"],"changed");
 await check(["demo","refresh","--accept-changes"],"changed");
 await check(["docs","--service","demo","--format","json"]);
 await check(["demo","new-read"]);
 await check(["mcp","add","very-long-command-name-for-wrap",url,"--bearer","fixture"]);
 await check(["--help"]);
 await check(["mcp","add","metadata",url,"--bearer","","--header","\ufeffX-Team: group\ufeff"],"catalog");
 await check(["metadata","tools","--json"]);
 await check(["metadata","refresh","--json"],"catalog-v2");
 await check(["metadata","refresh","--json"],"catalog-order");
 await check(["metadata","refresh","--json"],"catalog-numeric");
 await check(["metadata","refresh","--json"],"catalog-equivalent");
 await check(["mcp","add","invalidflags",url,"--bearer","fixture"],"bad-flags");
 await check(["invalidflags","refresh","--json"]);
 await check(["invalidflags","tools"]);
 await check(["metadata","tools","--json"]);
 const saved=[];
 for(const env of envs){
   const data=JSON.parse(await decryptVault(readFileSync(env.AGENTIO_HOME+"/vault.enc","utf8"),pass));
   assert.equal(data.config.mcp.metadata.catalog.ttlMs,321);
   saved.push(norm(JSON.stringify(data.config.mcp)));
   if(data.config.mcp.demo.catalog.ttlMs!==2000){failures++;console.error("missing ttl",env.AGENTIO_HOME);}
 }
 assert.equal(saved[1],saved[0],"stored MCP catalogs including field order");
 // Schema conversion and argument merging on the actual JSON-RPC wire.
 await check(["mcp","add","binding",url,"--bearer","fixture"],"binding");
 await check(["binding","convert","--help"]);
 await check(["docs","--service","binding","--format","json"]);
 for(const flags of [
   ["--arr1","1","2","--arr-1","3"],["--arr-1","3","--arr1","1","2","--arr-1","4"],
   ["--numbers","1","2","--numbers","[3,4]"],["--numbers","--enabled"],
   ["--records",nul,units],["--records",units,nul],["--records","@"+unitsFile,"--meta",nul],
   ["--matrix","1","[2,3]","4"],["--records","{}","[]"],["--word","yes","--word","no"],
   ["--input-json","@missing.json"],["--meta","@"],["--meta","@./missing.json"],
   ["--matrix","1","2"],["--matrix","[1,2]","[3,4]"],["--matrix","[[1,2],[3,4]]"],["--matrix","1","bad"],
   ["--switches","true","0"],["--switches","1","bad"],["--items","alpha","beta"],
   ["--group","[object Object]"],["--group","b,c"],["--group","other"],["--sample","2"],["--sample","1e-6"],
   ["--meta","@"+home+"/missing.json"],["--input-json","@"+home],["--records","@"+home+"/missing.json"],
   ["--numbers=1","2","3"],["--numbers","1","--numbers=2","3"],["--numbers","1","--numbers","2","3"],
   ["--x1","first"],["--x-1","second"],["--x1","first","--x-1","second"],["--x-1","second","--x1","first"],
   ["--enabled","false","--enabled"],["--enabled","--enabled","0"],
 ])await check(["binding","convert",...flags,"--json"]);
 // Skip a broken generated command without hiding other imported servers.
 for(const env of envs){
   const entry=(inputSchema:unknown)=>({url,displayName:"Imported",catalog:{tools:[
     {name:"search",slug:"search",access:"read",inputSchema}
   ]}});
   const mcp={usable:entry({required:"xy",properties:{x:{type:"string"},xy:{type:"integer"}}}),
     noinput:entry(null),badset:entry({required:1}),badchoices:entry({properties:{key:{enum:true}}}),
     indexed:entry({properties:[{type:"boolean"}]})};
   const vault={version:1,config:{profiles:{},mcp},credentials:{}};
   writeFileSync(env.AGENTIO_HOME+"/vault.enc",await encryptVault(JSON.stringify(vault),pass));
 }
 for(const args of [["--help"],["skill","--list"],["usable","search","--help"],["skill","usable"],
   ["docs","--service","usable","--format","json"],["noinput","--help"],["badset","--help"],
   ["badchoices","--help"],["indexed","--help"]])await check(args);
 // A local catalog can predate today's hub write schema. A valid tool
 // must remain discoverable before refreshing the catalog or signing in.
 for(const env of envs){
   const definitions={legacy:{url,displayName:"Stored server",catalog:{tools:[
     {name:"findRecord",slug:"find-record",access:"read",inputSchema:{type:"object"}},
     {name:"writeItem",slug:"write-item",access:"write",inputSchema:{type:"object"}}
   ]}}};
   const vault={version:1,config:{profiles:{legacy:["one"]},mcp:definitions},
     credentials:{legacy:{one:{v:1,auth:"none",headers:{"X-Team":"group"}}}}};
   writeFileSync(env.AGENTIO_HOME+"/vault.enc",await encryptVault(JSON.stringify(vault),pass));
 }
 for(const args of [["--help"],["legacy","--help"],["legacy","tools","--json"],["legacy","find-record","--json"],
    ["profile","add","--help"],["docs","--service","legacy","--format","json"],["skill","--list"],["skill","legacy"],
    ["mcp","list","--json"],["status","--json"]]){
   await check(args);
 }
 const loadLegacy=async(env:typeof envs[number])=>JSON.parse(await decryptVault(readFileSync(env.AGENTIO_HOME+"/vault.enc","utf8"),pass));
 for(const env of envs)assert.equal((await loadLegacy(env)).config.mcp.legacy.v,undefined);
 await check(["profile","reauth","legacy","one"]);
 await check(["legacy","tools","--json"]);
 const [original,ported]=await Promise.all(envs.map(loadLegacy));
 assert.equal(original.config.mcp.legacy.v,1);
 assert.equal(norm(JSON.stringify(ported.config.mcp)),norm(JSON.stringify(original.config.mcp)));
 assert.deepEqual(ported.credentials,original.credentials);
 // A missing catalog fails before printing. Invalid display fields may
 // fail later, after earlier rows have already reached the terminal.
 for(const entry of [null,{}, {catalog:null},{catalog:{}},{catalog:{tools:null}},
    {catalog:{tools:[]},url:bad},{catalog:{tools:{length:bad}},url},
    {catalog:{tools:{length:"🎧"}},url},{catalog:{tools:[],fetchedAt:1e-6},url},
    {catalog:{tools:[]},url,era:{kind:bad}},{catalog:{tools:[]},url,era:{protocolVersion:[bad]}},
    {catalog:{tools:[]}}, {catalog:{tools:[],fetchedAt:null},displayName:"Demo",url,era:null},
    {catalog:{tools:[{}]},displayName:"Demo",url,era:{}}]){
   for(const env of envs){
     const data={version:1,config:{profiles:{},mcp:{legacy:original.config.mcp.legacy,sample:entry}},credentials:{}};
     writeFileSync(env.AGENTIO_HOME+"/vault.enc",await encryptVault(JSON.stringify(data),pass));
   }
   await check(["mcp","list"]);
   await check(["mcp","list","--json"]);
 }
} finally {server.stop(true);rmSync(home,{recursive:true,force:true});}
assert.equal(failures,0);
console.log("Matched "+count+" MCP CLI cases including JSON-RPC requests, headers and session cleanup");
