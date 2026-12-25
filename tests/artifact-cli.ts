import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
const home=mkdtempSync("/tmp/artifacts-"),outPath=home+"/download/out.html";
const token="sk-ant-oat-artifact";
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PASSPHRASE:"synthetic artifact fixture passphrase",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
for(const args of [["vault","init","--no-migrate"],...["ok","readonly","api"].map(name=>["claude","profile","add","--token",name==="api"?"sk-ant-api-demo":token,"--profile",name,"--model","",...name==="readonly"?["--read-only"]:[]])]){
  assert.equal(Bun.spawnSync(["./target/release/agentio",...args],{env}).exitCode,0);
}
const calls:any[]=[];
let mode="",count=0;
const title="<untrusted-document-X>Report</untrusted-document-X>";
const body="<!doctype html>\n<p>Café</p>";
const summary=(data:object)=>({type:"text",text:JSON.stringify(data)});
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const rpc=await req.json();
  calls.push(rpc);
  assert.equal(req.headers.get("authorization"),"Bearer "+token);
  const {name,arguments:a}=rpc.params;
  const reply=(result:object)=>Response.json({id:rpc.id,jsonrpc:"2.0",result});
  const tool=(data:object,...extra:any[])=>reply({content:[{type:"text",text:"notice"},summary(data),...extra]});
  if(rpc.method==="tools/list")return reply({tools:[{name:"one",description:"help"}],...rpc.params.cursor?{}:{nextCursor:"next"}});
  switch(name){
    case "list_artifacts":return tool({artifacts:[{title,slug:"report",rel:"shared",shared_with_you:" by Alex ",kind:"Page, web",pinned:true,soft_deleted:true,updated_at:"2026-03-01T00:00:00+02:00",description:" test "}],next_cursor:mode==="repeat"||!a.cursor?"next":null,search_incomplete:!!a.cursor});
    case "get_artifact":return tool({slug:"report",title,version:"v1",read:mode==="unknown"?"private":"public",url:"https://example.invalid/r"});
    case "list_files":return tool({files:[{path:"index.html"}]});
    case "read_file":{
      if(["pages","offset","changed"].includes(mode))return reply({isError:true,content:[{text:"HTTP 403"}]});
      const file={path:"index.html",uri:"test:1",size:mode==="size"?2:Buffer.byteLength(body)};
      return tool({version:"v1",files:[file]},{type:"resource",resource:{uri:file.uri,blob:mode==="bad"?"!":Buffer.from(body).toString("base64")}});
    }
    case "read_artifact":{
      const part=a.offset===1?"<!doctype html>\n":"<p>Café</p>";
      return tool({version:mode==="changed"?"v2":"v1#part",notice:"tag named untrusted-document-X",next_offset:a.offset===1?(mode==="offset"?3:2):null},{type:"text",text:"<untrusted-document-X>"+part+"</untrusted-document-X>"});
    }
    case "delete_artifact":return reply({content:[{type:"text",text:"deleted"}]});
    case "publish_version":case "edit_version":
      if(mode==="uncertain")return new Response("backend",{status:503});
      return tool({version:"v2",slug:"report"});
    default:throw Error(name);
  }
}});
async function run(args:string[],input:string,rust:boolean){
  rmSync(outPath,{force:true});
  if(mode==="exists"){writeFileSync(outPath,"original")}
  const cmd=rust?[process.env.RUST_TEST_BIN!,"--exact","claude::artifacts::fixture","--ignored","--nocapture"]:
    ["bun","--preload","./tests/artifact-preload.ts","../src/index.ts",...args];
  const child=Bun.spawn(cmd,{env:{...env,ARTIFACT_CASE:JSON.stringify(args),ARTIFACT_FIXTURE:server.url.origin},
    stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,text,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  const out=rust?text.split("BEGIN OUTPUT\n")[1]:text;
  assert(out!==undefined&&!out.includes(token)&&!err.includes(token),err);
  return {code,out,err,calls:calls.splice(0),saved:existsSync(outPath)?readFileSync(outPath,"utf8"):null};
}
async function compare(args:string[],input="",scenario="",profile="ok",ok=true){
  mode=scenario;
  const cmd=["claude","artifacts",...args,"--profile",profile];
  const expected=await run(cmd,input,false),actual=await run(cmd,input,true);
  try{assert.deepEqual(actual,expected);assert.equal(expected.code===0,ok)}catch(e){console.error(cmd,scenario,expected,actual);throw e}
  if(scenario==="uncertain")assert.equal(actual.calls.length,1);
  count++;
}
const create=["create","--title"," Report ","--file","-"],update=["update","url","--file","-","--base-version"],edit=["edit","url","--edits","-","--base-version","v1#part"],del=["delete","url","--confirm-title"];
const edits='[{"old_text":"a","new_text":""}]',fetchArgs=["fetch","url","--output",outPath];
for(const flags of [[],["--json"]]){
  for(const args of [["tools"],["list"],["search","report","--limit","1e1","--shared-only","--all"],["info","url"],["files","url"],["get","url"],fetchArgs,[...del,title]])await compare([...args,...flags]);
  await compare(["get","url",...flags],"","pages");
  await compare([...create,"--label","demo",...flags],body);
  await compare([...update,"v1","--title","Next",...flags],body);
  await compare([...edit,"--path"," index.html ",...flags],edits);
  await compare([...create,...flags],body,"uncertain","ok",false);
}
for(const scenario of ["bad","size","offset","changed","exists"])await compare([...fetchArgs,"--json"],"",scenario,"ok",false);
await compare([...fetchArgs,"--force"],"","exists");
await compare([...update,"v1"],body,"unknown","ok",false);
await compare(["list","--all"],"","repeat","ok",false);
await compare(["info","url"],"","","api",false);
for(const [args,data] of [[create,body],[[...del,title],""],[edit,edits],[[...update,"v1"],body]] as [string[],string][])await compare(args,data,"","readonly",false);
for(const [args,data] of [[create,"bad"],[[...update,"v1#part"],body],[[...update,"v0"],body],[edit,"{}"],[edit,"broken"],[edit,"[{}]"],[[...edit,"--title","x","--path","index.html"],edits],[[...del,"bad"],""],[["list","--limit","101"],""]] as [string[],string][])await compare([...args,"--json"],data,"","ok",false);
server.stop(true);
console.log("Matched",count,"Claude artifact CLI cases including request bodies and downloaded bytes");
