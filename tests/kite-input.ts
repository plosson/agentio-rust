import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {existsSync,readFileSync,mkdtempSync,writeFileSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/kite-input-"),file=home+"/notes.md",summary=home+"/summary";
writeFileSync(file,"# Notes\n");
writeFileSync(summary,"Outline\n");
let scenario="";
const broken=await interruptedProvider(async req=>{
 const {pathname,search}=new URL(req.url);
 assert.equal(req.headers.get("authorization"),"Bearer fixture-secret");
 const text=await req.text();
 calls.push([req.method,pathname+search,text?JSON.parse(text):null]);
 const image=pathname.endsWith("/canvas/image");
 const status=Number(scenario.split("-")[1]);
 const data=image?new Response("partial",{headers:{"content-type":scenario.endsWith("png")?"image/png":"text/plain"}}):
   {id:"art_a",version:7,tree:[],artifacts:[{id:"art_a"}],content:"partial"};
 return {status,data,chunked:scenario.endsWith("chunked")};
});
let disposition="",missing=false;
let calls:any[]=[],readOnly=false,legacy=false;
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const {origin,pathname,search}=new URL(req.url);
 const text=await req.text();
 calls.push([req.method,pathname+search,text?JSON.parse(text):null]);
 if(pathname==="/v1/profiles")return Response.json({profiles:[{service:"kite",name:"demo",readOnly,hasCredentials:true}]});
 if(pathname==="/v1/profiles/kite/demo/credentials")return Response.json({credentials:{baseUrl:scenario.startsWith("broken-")?broken.origin:origin,token:"fixture-secret"},readOnly});
 if(req.headers.get("authorization")!=="Bearer fixture-secret")return new Response(null,{status:401});
 if(scenario.startsWith("status-")) {
   const status=Number(scenario.slice(7));
   return status===204?new Response(null,{status}):Response.json({id:"art_a",version:5},{status});
 }
 if(scenario==="nulls")return Response.json({ids:null,touched:null});
 if(scenario==="fraction")return Response.json({error:{details:{baseVersion:1.5,currentVersion:2.5}}},{status:409});
 if(scenario.startsWith("board-")){
   const version=scenario.slice(6);
   return Response.json({nodes:[],kite:{theme:{grid:"dots"},version:"ignored"}},{headers:version?{"x-artifact-version":version}:{}});
 }
 if(scenario.startsWith("restore-")){
   if(req.method==="GET")return Response.json({id:"art_a",type:"canvas",version:1,currentVersion:"004",content:'{"nodes":[],"edges":[]}'});
   if(scenario==="restore-conflict")return Response.json({error:{code:"version_conflict"}},{status:409});
   return Response.json({id:"art_a",type:"canvas",version:5});
 }
 if(scenario==="typed"){
   if(req.method==="GET")return Response.json({version:"004",tree:[]});
   return Response.json({id:"art_a",version:5});
 }
 if(pathname.endsWith("/canvas/image")){
   if(missing)return new Response(null,{status:404});
   if(!legacy){
     const svg=search.includes("format=svg");
     return new Response(new Uint8Array([0,255,42]),{headers:{
       "content-type":svg?"Image/SVG+XML; charset=utf-8":"image/png",
       "content-disposition":disposition,
       ...(svg?{}:{"x-artifact-version":"0004","x-canvas-origin":"-3.25, 16"})
     }});
   }
 }
 if(legacy)return Response.json({version:4});
 if(pathname.endsWith("/canvas/outline"))return Response.json({docId:"art_a",version:4,tree:[]});
 if(pathname.endsWith("/canvas"))return Response.json({nodes:[],edges:[],kite:{version:4,theme:{grid:"dots"}}});
 if(pathname.endsWith("/canvas/ops"))return Response.json({version:5,touched:["node"]});
 return Response.json({id:"art_a",type:"markdown",version:4,title:"Sample",url:"https://example.test",description:"A note",summary:"Sample",summaryVersion:2,updatedAt:"today",content:"hello"});
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:server.url.origin,kid:"fixture"})).toString("base64url")+".demo";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:token,NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
async function run(binary:string[],command:string,input:string){
 calls=[];
 const p=Bun.spawn([...binary,"kite",...command.split(" "),"--json"],{env,stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:14000});
 const [status,out,err]=await Promise.all([p.exited,new Response(p.stdout).text(),new Response(p.stderr).text()]);
 assert.notEqual(status,null);
 assert(!out.includes("fixture-secret")&&!err.includes("fixture-secret"));
 if(scenario.startsWith("broken-")){
   assert.equal(calls.filter(c=>c[1].startsWith("/api/")).length,1,command);
   if(command.includes("--out"))assert.equal(readFileSync(home+"/keep.png","utf8"),"original");
 }
 if(command.startsWith("canvas image ")&&status===0){
   const path=JSON.parse(out).file;
   assert(path.startsWith(home+"/"));
   assert.deepEqual([...readFileSync(path)],[0,255,42]);
   rmSync(path);
 }
 return {status,out,err,calls};
}
let count=0,failures=0;
async function check(command:string,input="",kind="invalid"){
 const b=await run(["bun","../src/index.ts"],command,input),r=await run(["./target/release/agentio"],command,input);
 count++;
 try{
   assert.deepEqual(r,b);
   if(kind==="legacy"){assert.equal(b.status,5);assert(!b.calls.some(c=>c[0]==="POST"&&c[1].startsWith("/api/")))}
   if(kind==="invalid"){assert.equal(b.status,1);assert.equal(b.calls.length,1)}
   if(kind==="success"){assert.equal(b.status,0);assert(b.calls.some(c=>c[1].startsWith("/api/artifacts")))}
   if(kind==="denied"){assert.equal(b.status,2);assert.equal(b.calls.length,2)}
 }catch(e){failures++;console.error(command,JSON.stringify(b).slice(0,600),JSON.stringify(r).slice(0,600))}
}
try{
 for(const command of [
   "publish foo.md","publish .md","publish file.txt --summary-file missing","describe art_a --summary-file missing",
   "describe art_a --summary x --summary-file missing","get art_a --out "+home,"versions get art_a 2 --out "+home+"/none/file",
   "canvas create missing --description ok","canvas image art_a --format jpeg","canvas image art_a --format svg --out out.PNG",
   "canvas outline art_a --depth 0","canvas ops art_a --ops {","canvas ops art_a --ops []","canvas ops art_a --ops [{}]",
   'canvas ops art_a --ops [{"op":"move"}]',"canvas add art_a --text hello --view none","canvas add art_a --doc art_a --at 2",
   "canvas add art_a --text hi --at 2,abc","canvas add art_a --text hi --width 0","canvas add art_a --text hi --near item --side wrong",
   "canvas update art_a n --unset style.bad-key","canvas update art_a n --from-side wrong","canvas update art_a n --fill black","canvas update art_a n --icon invalid",
   "canvas update art_a n --icon-size 1","canvas update art_a n --icon-svg missing","canvas update art_a n --font-size 999",
   "canvas update art_a n --weight 620","canvas connect art_a a b --arrow abc","canvas connect art_a a b --line dashed --dotted",
   "canvas theme art_a --reset --grid dots","canvas theme art_a --grid wrong","canvas theme art_a --from missing"
 ])await check(command);
 for(const [command,input] of [
   ["canvas create - --description hi","bad"],["canvas create - --description hi","[]"],
   ["canvas ops art_a -","bad"],["canvas theme art_a --from -","[]"]
 ])await check(command,input);
 for(const [command,input] of [
   ["publish "+file+" --summary-file "+summary+" --description hi",""],
   ["canvas create - --description hi",'{"nodes":[],"edges":[]}'],
   ["canvas ops art_a - --dry-run",'{"baseVersion":3,"ops":[{"op":"delete","id":"n"}]}'],
   ["canvas add art_a --doc art_a --width 316 --view preview --fill #fff --icon lucide:book",""],
   ["canvas update art_a n --icon-svg - --font-size 1e1","<svg></svg>"],
   ["canvas theme art_a --from - --grid dots",'{"node":{"fill":"#abc"}}'],
   ["canvas update art_a n --unset icon --icon lucide:book",""],
   ["canvas update art_a n --unset style style.fill",""],
   ["canvas move art_a n -2.5 0x10",""]
 ]){
   readOnly=false;await check(command,input,"success");
   readOnly=true;await check(command,input,"denied");
 }
 readOnly=false;
 for(const command of ["canvas get art_a","canvas outline art_a --depth 2"])await check(command,"","success");
 for(const name of [
   "attachment; filename=\"fallback.png\"; filename*=UTF-8''Caf%C3%A9%20plan.png",
   "attachment; filename*=UTF-8''..%2Fsecret%3F%2A.png",
   "attachment; filename*=UTF-8''%ZZ; filename=\"Plan; A.png\"",
   "attachment; filename=\"...\"",
   "attachment; filename=\"Plan.png\""
 ]){
   disposition=name;
   await check("canvas image art_a --out "+home+" --version 0004 --node n --scale 2.00 --padding 0x10 --transparent","","success");
 }
 await check("canvas image art_a --out "+home+"/plan.svg","","success");
 const edit="canvas delete art_a n --base-version 2";
 for(scenario of ["status-201","status-202","status-204","status-206","nulls","fraction"]){
   await check(edit,"","compare");
   if(scenario.startsWith("status-"))await check("canvas create - --description hi",'{"nodes":[],"edges":[]}',"compare");
 }
 for(scenario of ["board-","board-0x10","board-bad","board-3.5"])await check("canvas get art_a --strict","","success");
 for(scenario of ["restore-ok","restore-conflict"]){
   await check("canvas restore art_a 1","","compare");
   await check("canvas restore art_a 1 --base-version 3","","compare");
 }
 scenario="typed";
 await check("publish "+file+" --id art_a","","success");
 await check("canvas delete art_a n","","success");
 writeFileSync(home+"/keep.png","original");
 for(scenario of ["broken-200","broken-200-chunked","broken-401","broken-429"]){
   for(const cmd of ["canvas restore art_a 1","canvas delete demo n","canvas add art_a --doc art_a","get art_a --out "+home+"/keep.png","list",edit,"publish "+file+" --id art_a","canvas delete art_a n"]){
     await check(cmd,"","compare");
   }
 }
 for(scenario of ["broken-200-png","broken-200","broken-404","broken-403"])await check("canvas image art_a --out "+home+"/keep.png","","compare");
 scenario="";
 missing=true;
 await check("canvas image art_a --out "+home,"","legacy");
 missing=false;
 legacy=true;
 await check("canvas image art_a --out "+home,"","legacy");
 for(const command of ["canvas get art_a","canvas outline art_a","canvas move art_a n 1 2"])await check(command,"","legacy");
 assert.equal(failures,0);
 console.log(count+" Kite input, request, stdin and read-only comparisons passed");
}finally{broken.stop();server.stop(true);rmSync(home,{recursive:true,force:true})}
