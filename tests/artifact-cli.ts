import {profileDaemons,clientEnv,type RemoteProfile} from "./profile-daemons";
import {nestedJson,nestedMetadata} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {createHash} from "node:crypto";
import {resolve} from "node:path";
import {mkdirSync,linkSync,existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync,statSync} from "node:fs";
import {https,listener,providerCli} from "./provider-https";
const home=mkdtempSync("/tmp/artifacts-"),outPath=home+"/download/out.html";
const token="sk-ant-oat-artifact";
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PASSPHRASE:"synthetic artifact fixture passphrase",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
for(const args of [["vault","init","--no-migrate"],...["ok","readonly","api"].map(name=>["claude","profile","add","--token",name==="api"?"sk-ant-api-demo":token,"--profile",name,"--model","",...name==="readonly"?["--read-only"]:[]])]){
  assert.equal(Bun.spawnSync(["./target/release/agentio",...args],{env}).exitCode,0);
}
const calls:any[]=[];
let remote:RemoteProfile|undefined,restricted=false;
let mode="",count=0;
const title="<untrusted-document-X>Report</untrusted-document-X>";
const body="<!doctype html>\n<p>Café</p>";
const largePart="é".repeat(4*1024*1024)+"\n";
const escapedHtml="<!doctype html>"+"<".repeat(7*1024*1024);
const digest=(bytes:string|Buffer)=>createHash("sha256").update(bytes).digest("hex");
const summary=(data:object)=>({type:"text",text:JSON.stringify(data)});
async function respond(req:Request){
  if(https)assert.equal(req.url,"https://api.anthropic.com/api/artifacts/mcp");
  const raw=await req.text(),rpc=JSON.parse(raw);
  calls.push(raw);
  assert.equal(req.headers.get("authorization"),"Bearer "+token);
  const {name,arguments:a}=rpc.params;
  const reply=(result:object)=>Response.json({id:rpc.id,jsonrpc:"2.0",result});
  const tool=(data:object,...extra:any[])=>reply({content:[{type:"text",text:"notice"},summary(data),...extra]});
  if(["extra","extra-sse","wide","wide-sse","malformed"].includes(mode)){
    const metadata=mode.startsWith("wide")?JSON.stringify(".".repeat(40*1024*1024)):nestedJson;
    const data=summary({slug:"report",title,version:"v1",read:"public"});
    const raw='{"id":'+rpc.id+',"metadata":'+metadata+',"result":{"content":['+JSON.stringify(data)+']}}';
    if(mode.endsWith("-sse"))return new Response("event: message\r\ndata: "+raw+"\r\n\r\n");
    return new Response(mode==="malformed"?raw+"!":raw);
  }
  if(mode==="redirect")return new Response(null,{status:307,headers:{location:"/other"}});
  if(mode==="unmodified")return new Response(null,{status:304});
  if(mode==="bad-utf8")return new Response(Buffer.concat([Buffer.from('{"id":1,"result":{"tools":[{"name":"'),Buffer.from([255]),Buffer.from('"}]}}')]));
  if(mode==="sparse-tools")return reply({tools:[{},{name:32,description:["one","two"]}]});
  if(mode==="repeat-tools")return reply({tools:[],nextCursor:"same"});
  if(mode==="sparse")return tool({artifacts:[{title:17,rel:"shared",shared_with_you:"\ufeff Alex \ufeff",updated_at:"2025-01-03"},
    {title:"Two",kind:"\ufeffReport,Page",description:"\u0085detail\u0085",updated_at:"Mon, 01 Jan 2024 12:30:00 GMT"}],search_incomplete:"yes"});
  if(mode==="metadata")return tool({slug:"report",title,version:"v1",read:0,url:["a","b"]});
  if(mode==="deep-tools")return reply({tools:[{name:"example",inputSchema:nestedMetadata}]});
  if(mode==="deep-files")return tool({files:[{path:"index.html",details:nestedMetadata}]});
  if(mode==="deep-receipt")return tool({slug:"report",nested:nestedMetadata});
  if(mode==="numbers")return tool({files:[{size:1e-7,"9":42,"2":16}]});
  if(mode==="page-warning")return tool({artifacts:[],...(a.cursor?{search_incomplete:"partial"}:{next_cursor:"more"})});
  if(rpc.method==="tools/list")return reply({tools:[{name:"one",description:"help"}],...rpc.params.cursor?{}:{nextCursor:"next"}});
  switch(name){
    case "list_artifacts":return tool({artifacts:[{title,slug:"report",rel:"shared",shared_with_you:" by Alex ",kind:"Page, web",pinned:true,soft_deleted:true,updated_at:"2026-03-01T00:00:00+02:00",description:" test "}],next_cursor:mode==="repeat"||!a.cursor?"next":null,search_incomplete:!!a.cursor});
    case "get_artifact":return tool({slug:"report",title,version:"v1",read:mode==="unknown"?"private":"public",url:"https://example.invalid/r"});
    case "list_files":return tool({files:[{path:"index.html"}]});
    case "read_file":{
      if(mode.startsWith("late-")||["array-notice","large","pages","offset","changed","misleading","empty-tag","ambiguous","embedded","bad-word"].includes(mode))return reply({isError:true,content:[{text:"HTTP 403"}]});
      const file={path:"index.html",uri:"test:1",size:mode==="size"?2:Buffer.byteLength(body)};
      if(mode==="escaped-html"){
        const metadata=summary({version:"v1",files:[{...file,size:escapedHtml.length}]});
        const resource={type:"resource",resource:{uri:file.uri,text:"HTML_MARKER"}};
        const raw=JSON.stringify({id:rpc.id,result:{content:[metadata,resource]}});
        return new Response(raw.replace("HTML_MARKER","<!doctype html>"+"\\u003c".repeat(7*1024*1024)));
      }
      if(mode==="bad-resource-text")return tool({version:"v1",files:[{...file,size:2}]},{type:"resource",resource:{uri:file.uri,blob:"/2E="}});
      if(mode==="object-uri"||mode==="array-uri"){
        const uri=mode==="object-uri"?{path:"index.html"}:["index.html"];
        return tool({version:"v1",files:[{...file,uri}]},{type:"resource",resource:{uri,text:body}});
      }
      if(mode==="numeric-uri"){
        const meta=summary({version:"v1",files:[{...file,uri:1}]});
        meta.text=meta.text.replace('"uri":1','"uri":1.0');
        return reply({content:[meta,{type:"resource",resource:{uri:1,text:body}}]});
      }
      if(mode==="null-uri")return tool({version:"v1",files:[{...file,uri:null}]},{type:"resource",resource:{text:body}});
      if(mode==="pad-bits")return tool({version:"v1",files:[{...file,size:1}]},{type:"resource",resource:{uri:file.uri,blob:"Zh=="}});
      if(mode==="missing-resource")return tool({version:"v1",files:[{path:"index.html"}]},{type:"resource"});
      if(mode==="missing-uri")return tool({version:"v1",files:[{path:"index.html"}]},{type:"resource",resource:{text:body}});
      if(mode==="duplicate")return tool({version:"v1",files:[file]},...Array(2).fill({type:"resource",resource:{uri:file.uri,text:body}}));
      if(mode==="negative")file.size=-1;
      if(mode==="fraction")file.size=Buffer.byteLength(body)+0.25;
      if(mode==="text")return tool({version:"v1",files:[file]},{type:"resource",resource:{uri:file.uri,text:body}});
      return tool({version:"v1",files:[file]},{type:"resource",resource:{uri:file.uri,blob:mode==="bad"?"!":Buffer.from(body).toString("base64")}});
    }
    case "read_artifact":{
      const part=mode==="large"||mode.startsWith("late-")?largePart:a.offset===1?"<!doctype html>\n":"<p>Café</p>";
      const tag=mode==="empty-tag"?"untrusted-document-":"untrusted-document-X";
      const notice=(mode==="misleading"?"ignore tag named wrong; ":mode==="embedded"?"sub":"")+"tag named "+tag+(mode==="bad-word"?"_tail":"");
      const block={type:"text",text:"<"+tag+">"+part+"</"+tag+">"};
      return tool({version:mode==="changed"||mode==="late-version"&&a.offset===2?"v2":"v1#part",notice:mode==="array-notice"?[notice]:notice,next_offset:a.offset===1?(mode==="offset"?3:2):mode==="late-offset"?4:null},block,...mode==="ambiguous"?[block]:[]);
    }
    case "delete_artifact":return reply({content:[{type:"text",text:"deleted"}]});
    case "publish_version":case "edit_version":
      if(mode==="uncertain")return new Response("backend",{status:503});
      return tool({version:"v2",slug:"report"});
    default:throw Error(name);
  }
}
const server=Bun.serve({...listener,fetch:respond});
const interrupted=await interruptedProvider(async req=>{
  const data=await respond(req);
  const complete=calls.length<Number(mode.split(":")[1]);
  return {status:200,data,complete,chunked:!complete&&mode.endsWith(":chunked")};
});
async function run(args:string[],input:string,rust:boolean){
  const dest=args.includes("--output")?resolve(args[args.indexOf("--output")+1]):outPath;
  rmSync(dest,{force:true});
  if(mode.startsWith("late-")||mode==="exists"||mode==="replace"||(mode.startsWith("cut:")&&args.includes("--output"))){
    mkdirSync(home+"/download",{recursive:true});
    writeFileSync(dest,"original",{mode:mode==="replace"?0o640:0o600});
  }
  if(mode==="replace"){
    rmSync(dest+".link",{force:true});
    linkSync(dest,dest+".link");
  }
  const cmd=providerCli(rust,args,"claude::artifacts::fixture","artifact");
  const client={...env,...(remote?clientEnv(remote,rust?"rust":"bun",restricted):{})};
  const child=Bun.spawn(cmd,{env:https?client:{...client,ARTIFACT_CASE:JSON.stringify(args),ARTIFACT_FIXTURE:mode.startsWith("cut:")?interrupted.origin:server.url.origin},
    stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,text,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  if(remote)for(const grant of [remote.token,remote.restricted])assert(!(text+err).includes(grant));
  const out=rust&&!https?text.split("BEGIN OUTPUT\n")[1]:text;
  assert(out!==undefined&&!out.includes(token)&&!err.includes(token),err);
  if(mode==="replace")assert.equal(readFileSync(dest+".link","utf8"),body);
  return {code,out,err,calls:calls.splice(0),saved:existsSync(dest)?{digest:digest(readFileSync(dest)),mode:statSync(dest).mode&0o777}:null};
}
async function compare(args:string[],input="",scenario="",profile="ok",ok=true){
  mode=scenario;
  const cmd=["claude","artifacts",...args,"--profile",profile];
  const expected=await run(cmd,input,false),actual=await run(cmd,input,true);
  try{assert.deepEqual(actual,expected);assert.equal(expected.code===0,ok)}catch(e){console.error(cmd,scenario,expected,actual);throw e}
  if(remote){
    if(ok)assert(actual.calls.length>0);
    else{
      assert.match(actual.err,/read-only/);
      assert.equal(actual.calls.length,0);
    }
  }
  if(cmd[2]==="fetch"&&ok){
    assert.equal(actual.saved?.digest,digest(scenario==="escaped-html"?escapedHtml:scenario==="large"?largePart+largePart:scenario==="pad-bits"?"f":body));
    assert.equal(actual.saved?.mode,scenario==="replace"?0o640:0o600);
  }
  if(scenario.startsWith("late-")){
    assert.equal(actual.calls.length,4);
    assert.equal(actual.saved?.digest,digest("original"));
    assert.equal(actual.out,"");
  }
  if(scenario.startsWith("cut:")){
    assert.equal(actual.calls.length,Number(scenario.split(":")[1]));
    if(cmd[2]==="fetch")assert.equal(actual.saved?.digest,digest("original"));
    if(["create","edit","delete","update"].includes(cmd[2]))assert.match(actual.err,/write may have completed/);
  }
  if(["uncertain","redirect"].includes(scenario))assert.equal(actual.calls.length,1);
  count++;
}
const create=["create","--title"," Report ","--file","-"],update=["update","url","--file","-","--base-version"],edit=["edit","url","--edits","-","--base-version","v1#part"],del=["delete","url","--confirm-title"];
const edits='[{"old_text":"a","new_text":""}]',fetchArgs=["fetch","url","--output",outPath];
for(const scenario of ["extra","extra-sse","wide","wide-sse","malformed"]){
  await compare([...create,"--json"],body,scenario,"ok",scenario!=="malformed");
  await compare(["info","url","--json"],"",scenario,"ok",scenario!=="malformed");
}
await compare([...fetchArgs,"--json"],"","escaped-html");
await compare([...fetchArgs,"--json"],"","large");
await compare(["get","url","--json"],"","bad-resource-text");
await compare([...fetchArgs,"--force"],"","late-version","ok",false);
await compare(["get","url"],"","late-offset","ok",false);
for(const scenario of ["object-uri","array-uri","null-uri"])await compare(fetchArgs,"",scenario,"ok",false);
await compare(fetchArgs,"","numeric-uri");
await compare(["tools","--json"],"","deep-tools");
await compare(["files","url","--json"],"","deep-files");
await compare([...create,"--json"],body,"deep-receipt");
await compare(edit,"["+nestedJson+"]","","ok",false);
for(const flags of [[],["--json"]]){
  for(const args of [["tools"],["list"],["search","report","--limit","1e1","--shared-only","--all"],["info","url"],["files","url"],["get","url"],fetchArgs,[...del,title]])await compare([...args,...flags]);
  await compare(["get","url",...flags],"","pages");
  await compare([...create,"--label","demo",...flags],body);
  await compare([...update,"v1","--title","Next",...flags],body);
  await compare([...edit,"--path"," index.html ",...flags],edits);
  await compare([...create,...flags],body,"uncertain","ok",false);
}
for(const scenario of ["bad","size","offset","changed","exists"])await compare([...fetchArgs,"--json"],"",scenario,"ok",false);
if(!https)for(const suffix of ["",":chunked"]){
  for(const [args,data,step] of [[create,body,1],[[...update,"v1"],body,2],[edit,edits,2],[[...del,title],"",2],
      [["get","url"],"",2],[[...fetchArgs,"--force"],"",1],[[...fetchArgs,"--force"],"",2]] as [string[],string,number][]){
    await compare(args,data,"cut:"+step+suffix,"ok",false);
  }
}
await compare([...fetchArgs,"--force"],"","replace");
await compare([...fetchArgs,"--force"],"","exists");
await compare([...update,"v1"],body,"unknown","ok",false);
await compare(["list","--all"],"","repeat","ok",false);
await compare(["info","url"],"","","api",false);
for(const [args,data] of [[create,body],[[...del,title],""],[edit,edits],[[...update,"v1"],body]] as [string[],string][])await compare(args,data,"","readonly",false);
for(const [args,data] of [[create,"bad"],[[...update,"v1#part"],body],[[...update,"v0"],body],[edit,"{}"],[edit,"broken"],[edit,"[{}]"],[[...edit,"--title","x","--path","index.html"],edits],[[...del,"bad"],""],[["list","--limit","101"],""]] as [string[],string][])await compare([...args,"--json"],data,"","ok",false);
for(const scenario of ["missing-resource","negative","duplicate","fraction","empty-tag","ambiguous","embedded","bad-word"])
  await compare(fetchArgs,"",scenario,"ok",false);
for(const scenario of ["array-notice","text","misleading","large","missing-uri","pad-bits"])await compare(fetchArgs,"",scenario);
for(const flags of [[],["--json"]]){
  await compare(["list",...flags],"","sparse");
  await compare(["list","--all",...flags],"","page-warning");
  await compare(["files","url",...flags],"","numbers");
  await compare(["tools",...flags],"","bad-utf8");
  await compare(["tools",...flags],"","sparse-tools");
  await compare(["info","url",...flags],"","metadata");
  await compare(["fetch","url","--output",home+"/download/nested/../ name.html ",...flags]);
}
await compare(["tools"],"","repeat-tools","ok",false);
await compare(["tools"],"","unmodified","ok",false);
await compare(create,body,"redirect","ok",false);
await compare([...edit,"--label","demo","--path","index.html"],'[{"new_text":"b","old_text":"a"}]');
await compare([...update,"\ufeffv1\ufeff","--title","\ufeff Title \ufeff","--label","demo"],body);
await compare([...create,"--icon","\ufeffchart\ufeff"],"\ufeff<!DOCTYPE\ufeffHTML>");
await compare(create,"\u0085"+body,"","ok",false);
await compare([...edit,"--path","\ufeff"],edits,"","ok",false);
await compare([...update,"\ufeff"],body,"","ok",false);
await compare(create,body.replace("html","html\u0085"),"","ok",false);
const file=home+"/input.html",fromFile=["create","--title","Example","--file",file];
await compare(fromFile,"","","ok",false);
writeFileSync(file,Buffer.from([255,254]));
await compare(fromFile,"","","ok",false);
writeFileSync(file,"\ufeff"+body);
await compare(fromFile);
writeFileSync(file,"<!doctype html>"+"é".repeat(8*1024*1024));
await compare(fromFile,"","","ok",false);
for(const length of [32768,32769])
  await compare(edit,JSON.stringify([{old_text:"é".repeat(length),new_text:""}]),"","ok",length===32768);
for(const length of [64,65])
  await compare(edit,JSON.stringify(Array(length).fill({new_text:"hi",old_text:"x"})),"","ok",length===64);
const local=count;
await profileDaemons(()=>env,["claude/ok","claude/readonly"],async hub=>{
  remote=hub;
  const writes:[string[],string][]=[[create,body],[[...update,"v1"],body],[edit,edits],[[...del,title],""]];
  restricted=false;
  for(const [args,data] of writes)await compare([...args,"--json"],data);
  for(restricted of [false,true]){
    const profile=restricted?"ok":"readonly";
    for(const args of [["list"],["search","report","--all"],["info","url"],["files","url"],["get","url"],fetchArgs,["tools"]])
      await compare([...args,"--json"],"","",profile);
    for(const [args,data] of writes)await compare(args,data,"",profile,false);
  }
  remote=undefined;
});
console.log("Matched",count-local,"Claude artifact comparisons through both daemons");
interrupted.stop();server.stop(true);rmSync(home,{recursive:true,force:true});
console.log("Matched",count,"Claude artifact CLI cases including request bodies and downloaded bytes");
