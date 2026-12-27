import {withDashboard} from "./with-dashboard";
import {encryptVault} from "../../src/vault/crypto";
import {metadataResponse,nestedMetadata} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,mkdirSync,readFileSync,readdirSync,rmSync,statSync,writeFileSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/metube-"),dir=home+"/Downloads";
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const key="fixture-password",auth="Basic "+Buffer.from("user:"+key).toString("base64");
const video={id:"v",url:"key-v",title:"Video",status:"finished",download_type:"video",format:"mp4",quality:"720",
  filename:"clips/one !'()*.mp4",folder:"clips",size:1280,percent:100,timestamp:1};
const audio={...video,id:"a",url:"key-a",title:"Audio",download_type:"audio",format:"mp3",quality:"192",filename:"音/Track #1.mp3",size:123};
const queued={id:"q",url:"key-q",title:"In progress",status:"downloading",download_type:"video",percent:38.57,speed:1024,eta:4.5,timestamp:3};
const pending={...queued,id:"p",url:"key-p",percent:null,status:"pending"};
const failed={id:"fail",url:"fail",title:"Failed",status:"error",download_type:"video",msg:"cannot read",timestamp:2};
let mode="",count=0,history=0,added:any[]=[];
const calls:any[]=[];
const bytes=Buffer.from([0,5,0,9,255,1,3]);
function rows(){
  history++;
  if(mode==="laterNull")return {queue:[queued],done:[video,null,audio]};
  if(mode==="badGroups")return {queue:[null],done:{}};
  if(mode==="keyPriority")return {queue:[{...queued,id:"key-v"}],done:[video,{...audio,url:"key-v"}]};
  if(mode==="floatKey")return {done:added};
  if(mode==="followNull")return history===1?{queue:[queued]}:{done:[{...video,url:queued.url},null]};
  if(mode==="nestedHistory")return {done:[{...video,extra:nestedMetadata},...added]};
  if(mode==="untitled")return {queue:[{...queued,title:null,id:17}],done:[{...video,title:undefined,filename:null}]};
  if(mode==="badFilename")return {done:[{...video,filename:17}]};
  if(mode==="primitive")return {queue:[42,"",false],done:[video]};
  if(mode==="titlePercent"){
    const entry={...queued,title:"Save 50% today"};
    return history>=4?{done:[{...entry,status:"finished"}]}:{queue:[{...entry,percent:history*15}]};
  }
  if(mode==="typed")return {done:[{...video,url:123,folder:42},{...failed,url:0,msg:["offline","retry"]}]};
  if(mode==="repeated")return {done:added};
  if(mode==="badQueue")return {queue:{},done:[video,failed]};
  if(mode==="badDone")return {done:{}};
  if(mode==="nullItem")return {done:[null]};
  if(mode==="nullHistory")return null;
  if(mode==="stringTime")return {done:[{...video,timestamp:added.length?"1700000000000000002":"1700000000000000001"}]};
  if(mode==="sameTime")return {done:[{...video,timestamp:added.length?"123":123}]};
  if(mode==="sparse")return {pending:[{id:"p",url:"key-p",status:"pending",title:"Starting"}],
    done:[{...video,quality:720,size:"large-bytes",format:null}]};
  if(mode==="empty")return {};
  if(mode==="missing"&&history>1)return {done:[{...video,id:"key-q"}]};
  if(mode==="progress"){
    if(history>=4)return {done:[{...video,id:"q",url:"key-q"}]};
    return {queue:[{...queued,percent:history===1?10:history===2?31:38}]};
  }
  if(mode==="ambiguous")return {done:[video,{...audio,id:"v"}]};
  if(mode==="nofile")return {done:[{...video,filename:null}]};
  if(mode==="badpath")return {done:[{...video,filename:"../invalid"}]};
  if(mode==="gone"&&history===3)return {};
  if(mode==="requeue"&&added.length)return {done:added};
  return {queue:[queued],pending:[pending],done:[video,audio,failed,...added]};
}
const cdn=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  calls.push(["cdn",req.headers.has("authorization")]);
  return new Response(bytes);
}});
const broken=Bun.listen({hostname:"127.0.0.1",port:0,socket:{
  data(socket){socket.end("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\npartial")}
}});
const interrupted=await interruptedProvider(async req=>{
  const [,phase,code,framing]=mode.split("-");
  const path=new URL(req.url).pathname.slice(1).split("/")[0];
  const body=req.method==="POST"?await req.json():null;
  calls.push([req.method,path,req.headers.get("authorization")===auth,body]);
  const data=path==="history"?rows():path==="version"?{version:"2","yt-dlp":"fixture"}:
    path==="download"?new Response(bytes):{status:"ok"};
  const complete=path!==phase;
  return {status:complete?200:Number(code),data,complete,chunked:!complete&&framing==="chunked"};
});
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=u.pathname.replace(/^\/media\//,"");
  const body=req.method==="POST"?await req.json():null;
  const header=req.headers.get("authorization");
  calls.push([req.method,u.pathname+u.search,header===null?"open":header===auth?"basic":"incorrect",req.headers.get("content-type"),body]);
  if(mode==="chain"&&path==="history"&&Number(u.searchParams.get("n"))<24)
    return new Response(null,{status:302,headers:{location:"?n="+(Number(u.searchParams.get("n"))+1)}});
  if(mode==="crossWrite"&&path==="delete")return Response.redirect(cdn.url.href,307);
  if(mode.startsWith("move")&&path==="delete"){
    return new Response(null,{status:Number(mode.slice(4)),headers:{location:"moved"}});
  }
  if(path==="moved")return Response.json({status:"ok"});
  if(mode==="malformed")return new Response("html");
  if(mode==="html")return new Response("<html>",{status:500});
  if(mode==="long")return new Response("x".repeat(500),{status:500});
  if(mode==="denied"&&path==="history")return new Response("missing",{status:401});
  if(Number(mode))return new Response(" "+mode+": test reason ",{status:Number(mode)});
  if(mode==="unusedFields"&&path==="history"&&history<2){
    history++;
    return metadataResponse({queue:[{...queued,title:"@extra@"}],done:[video,...added]});
  }
  if(mode==="extra"){
    if(path==="version")return metadataResponse({version:"2","yt-dlp":"fixture",extra:"@extra@"});
    if(path==="history")return metadataResponse({done:[{...video,extra:"@extra@"},...added],extra:"@extra@"});
    if(path==="add")added.push({...video,url:body.url});
    if(path==="add"||path==="delete")return metadataResponse({status:"ok",extra:"@extra@"});
  }
  if(mode==="extraError"&&path==="delete")return metadataResponse({status:"error",msg:"busy",extra:"@extra@"});
  if(mode==="floatKey"&&path==="history"){
    const raw=JSON.stringify(rows());
    return new Response(history>2?raw.replace('"url":123','"url":123.0'):raw);
  }
  if(mode==="floatKey"&&path==="add"){
    added.push({...video,url:123});
    return Response.json({status:"ok"});
  }
  if(path==="version"&&mode==="nullVersion")return Response.json(null);
  if(path==="version"&&mode==="versionNumbers")return new Response('{"version":2.0,"yt-dlp":20251201.0}');
  if(path==="version")return Response.json({version:"2","yt-dlp":"fixture"});
  // Send an unrounded integer on the wire, bypassing JS Number conversion.
  if(path==="history"&&mode==="sparse")return new Response(JSON.stringify(rows()).replace('"large-bytes"',"9007199254740993"));
  if(path==="history")return Response.json(rows());
  if(path==="add"||path==="delete"){
    if(mode==="nestedWrite")return Response.json({extra:nestedMetadata,status:"ok"});
    if(mode==="nestedRefused")return Response.json({extra:nestedMetadata,status:"error",msg:"busy"});
    if(mode==="nullWrite")return Response.json(null);
    if(mode==="arrayError")return Response.json({status:"error",msg:["refused",42]});
    if(mode==="falseError")return Response.json({status:"error",msg:false});
  }
  if(path==="add"){
    if(mode==="repeated"){
      const timestamp=added.length+1;
      added.push({...video,url:123,timestamp},{...video,url:123,timestamp:timestamp+1},{...audio,url:body.url,timestamp});
      return Response.json({status:"ok"});
    }
    if(mode==="refused")return Response.json({status:"error",msg:"bad URL"});
    if(mode==="badrequest")return new Response("400: Invalid link",{status:400});
    if(mode==="playlist")added.push({...failed,url:"err"}, {...audio,url:"sound"});
    else if(mode==="requeue")added.push({...video,timestamp:4});
    else if(mode!=="nothing")added.push({...video,id:"item"+added.length,url:body.url,timestamp:6});
    return Response.json({status:"ok"});
  }
  if(path==="delete")return Response.json(mode==="delete-error"?{status:"error",msg:"busy"}:{status:"ok"});
  if(path==="redirected")return new Response(bytes);
  if(path.startsWith("download/")||path.startsWith("audio_download/")){
    if(mode==="cdn")return Response.redirect(cdn.url.href);
    if(mode==="truncated")return Response.redirect("http://127.0.0.1:"+broken.port+"/truncated");
    if(mode==="redirect")return new Response(null,{status:302,headers:{Location:"/media/redirected"}});
    if(mode==="file404")return new Response("",{status:404});
    if(mode==="file500")return new Response("500: No file",{status:500});
    if(mode==="file204")return new Response(null,{status:204});
    return new Response(bytes);
  }
  return new Response("",{status:404});
}});
const base=server.url.origin+"/media";
async function run(client:string[],args:string[],input="",side=client===rust?"rust":"bun",token=""){
  calls.length=0;added=[];history=0;
  rmSync(dir,{recursive:true,force:true});
  mkdirSync(dir);
  writeFileSync(dir+"/one !'()*.mp4","existing");
  const env={...process.env,HOME:home,AGENTIO_TOKEN:token,AGENTIO_HOME:home+"/"+side,AGENTIO_PASSPHRASE:"synthetic metube passphrase",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  const child=Bun.spawn([...client,...args],{env,stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  if(token)assert(!(out+err).includes(token));
  for(const secret of [key,auth])assert(!out.includes(secret)&&!err.includes(secret),"credential exposed");
  assert.equal(readFileSync(dir+"/one !'()*.mp4","utf8"),"existing");
  const files=readdirSync(dir).sort().map(f=>[f,readFileSync(dir+"/"+f).toString("hex"),statSync(dir+"/"+f).mode&0o777]);
  return {code,out,err,calls:calls.splice(0),files};
}
for(const side of ["rust","bun"])assert.equal((await run(rust,["vault","init","--no-migrate"],"",side)).code,0);
const main=["--profile","main"],reader=["--profile","reader"];
async function compare(args:string[],scenario="",input="",ok=true){
  mode=scenario;
  const cmd=["metube",...args,...(args.includes("--profile")?[]:main)];
  const expected=await run(bun,cmd,input),actual=await run(rust,cmd,input);
  assert.deepEqual(actual,expected,cmd.join(" ").replaceAll(key,"***")+" "+scenario);
  assert.equal(expected.code===0,ok,JSON.stringify(expected));
  count++;
}
const setup=["profile","add","--url",base+"///?ignored#anchor"];
const user=["--username"," user ","--password"," "+key+" "];
await compare([...setup,...user]);
for(const args of [["status","key-v"],["fetch","key-v"],["delete","key-q","key-v"]])
  await compare(args,"laterNull");
for(const args of [["list"],["status","v"],["status","key-a"],["fetch","key-v","key-a"],["delete","key-v","key-a"],["get","fixture:1"]])
  await compare(args,"laterNull","",false);
for(const args of [["status","key-q"],["list"],["get","fixture:1"]])await compare(args,"badGroups","",false);
await compare(["status","q","--follow","--json"],"followNull");
await compare(["fetch","key-v","key-v","--keep","--json"],"keyPriority");
for(const flags of [[],["--no-wait"]])await compare(["get","fixture:1","--json",...flags],"floatKey");
await compare([...setup,...user,"--profile","extra"],"extra");
await compare([...setup,...user,"--profile","light"],"unusedFields");
await compare(["clear","--done"],"unusedFields");
await compare(["get","fixture:1","--no-wait"],"unusedFields");
for(const args of [["get","fixture:1"],["list","--json"],["fetch","v"],["delete","v"],["clear","--done"]])
  await compare(args,"extra");
await compare(["delete","v","--json"],"extraError","",false);
const remote=["--profile","interrupted"];
const connect=["profile","add","--url",interrupted.origin,...user,...remote];
for(const phase of ["version","history"])await compare(connect,"cut-"+phase+"-200","",false);
await compare(connect);
for(const framing of ["length","chunked"]){
  for(const [phase,args] of [["history",["get","fixture:1"]],["add",["get","fixture:1"]],
      ["delete",["delete","v","q"]],["delete",["fetch","v","a"]]] as const){
    for(const code of [200,400,503])await compare([...args,...remote,"--json"],"cut-"+phase+"-"+code+"-"+framing,"",false);
  }
  mode="cut-download-200-"+framing;
  const cmd=["metube","fetch","v","a",...remote,"--json"];
  const expected=await run(bun,cmd),actual=await run(rust,cmd);
  assert.notEqual(expected.code,0);
  assert.deepEqual(actual.calls.map(c=>c[1]),["history","download"]);
  assert.equal(actual.files.length,1,"interrupted transfer published a file");
  assert.deepEqual(actual,{...expected,files:actual.files});
  count++;
}
interrupted.stop();
await compare(["list"],"untitled");
for(const id of ["key-q","v"])await compare(["fetch",id],"untitled","",false);
await compare(["fetch","v"],"badFilename","",false);
for(const args of [["list"],["list","--json"],["status","v"]])await compare(args,"primitive");
await compare(["status","q","--follow"],"titlePercent");
for(const args of [["list"],["list","--json"],["status","v"],["delete","v","fail"],["clear","--failed"],["fetch","v"]])
  await compare(args,"typed");
await compare(["status","fail","--follow"],"typed","",false);
for(const scenario of ["nullWrite","arrayError","falseError"]){
  for(const args of [["get","fixture:1"],["delete","v"],["fetch","v"]])await compare(args,scenario,"",false);
}
await compare(["get","fixture:1","fixture:2","--no-wait","--json"],"repeated");
await compare(["get","fixture:1","fixture:2","--keep"],"repeated");
for(const scenario of ["nullHistory","nullVersion"]){
  const profile=["--profile","missing"];
  await compare([...setup,...user,...profile],scenario,"",false);
  await compare(["list","--json",...profile],"","",false);
}
for(const scenario of ["badQueue","badDone","nullItem","nullHistory"]){
  await compare(["list","--json"],scenario,"",false);
  await compare(["get","fixture:1","--no-wait"],scenario,"",false);
  await compare(["clear","--done"],scenario,"",scenario==="badQueue");
}
await compare(["get","fixture:1"],"nestedHistory");
await compare(["fetch","v"],"nestedWrite");
await compare(["fetch","v","--json"],"nestedRefused","",false);
await compare(["get","fixture:1"],"stringTime");
await compare(["get","fixture:1","--no-wait"],"sameTime","",false);
await compare([...setup,...user,"--profile","numeric"],"versionNumbers");
await compare(["get","fixture:1","--folder","\ufeff"],"","",false);
await compare(["get","fixture:1","--no-wait","--folder","\u0085"]);
for(const args of [["list"],["status","v"],["status","p"]]){
  await compare(args,"sparse");
  await compare([...args,"--json"],"sparse");
}
await compare([...setup,...user,...reader,"--read-only"]);
await compare([...setup,"--profile","guest"]);
await compare(["list","--profile","guest","--json"]);
for(const mode of ["denied","401","malformed","404"])await compare([...setup,...user,"--profile","bad"],mode,"",false);
for(const flags of [["--username","","--password","x"],["--username","a","--password"," "],["--url",""],["--url","file:///tmp"]])
  await compare([...setup,...flags,"--profile","bad"],"","",false);
for(const json of [[],["--json"]]){
  for(const args of [["list"],["list","--failed","--queue"],["list","--done"],["status","v"],["status","key-a"],
    ["status","fail"],["status","q"],["status","v","--follow"],["delete","q","a","fail","p"],["clear","--failed"],
    ["clear","--done","--failed"],["fetch","v","a"],["fetch","key-v","v","--keep","-o",dir+"/folder/.."],
    ["fetch","a","--keep",...reader],["get","fixture:1","fixture:2","--audio","--no-wait","--folder"," clips "],
    ["get","fixture:1","--format","mp4","--quality","720","--keep"]])await compare([...args,...json]);
  for(const args of [["list"],["clear","--done"]])await compare([...args,...json],"empty");
  await compare(["status","fail","--follow",...json],"","",false);
  await compare(["get","fixture:1",...json],"playlist","",false);
}
for(const args of [["clear"],["status","notfound"],["fetch","v","q"],["fetch","fail"],["get","fixture:1","--folder"," "],
  ["delete","q","missing"],["get","fixture:1",...reader],["fetch","v",...reader],["delete","a",...reader],["clear","--done",...reader]])
  await compare(args,"","",false);
await compare(["status","v"],"ambiguous","",false);
await compare(["status","key-v"],"ambiguous");
await compare(["status","q","--follow","--json"],"missing","",false);
await compare(["status","q","--follow"],"progress");
await compare(["fetch","v"],"redirect");
await compare(["get","fixture:1"],"requeue");
for(const scenario of ["gone","nothing","refused","badrequest"])await compare(["get","fixture:1"],scenario,"",false);
for(const scenario of ["nofile","file404","file500","file204","delete-error"])await compare(["fetch","v"],scenario,"",false);
for(const scenario of ["malformed","html","long","400","401","403","404","429","500"])await compare(["list","--json"],scenario,"",false);
await compare(["list","--json"],"chain");
for(const status of [301,302,303,307,308])await compare(["delete","v"],"move"+status);
mode="crossWrite";
const unsafe=await run(rust,["metube","delete","v",...main]);
assert.notEqual(unsafe.code,0);
assert(!unsafe.calls.some(row=>row[0]==="cdn"));
mode="badpath";
const result=await run(rust,["metube","fetch","v",...main]);
assert.notEqual(result.code,0);
assert.deepEqual(result.calls.map(c=>c[1]),["/media/history"]);
mode="cdn";
const redirected=await run(rust,["metube","fetch","v","--keep",...main]);
assert.equal(redirected.code,0,redirected.err);
assert.deepEqual(redirected.calls.at(-1),["cdn",false]);
assert(redirected.files.some(([,hex])=>hex===bytes.toString("hex")));
mode="truncated";
const partial=await run(rust,["metube","fetch","v",...main]);
assert.notEqual(partial.code,0);
assert(!partial.calls.some(c=>c[1]==="/media/delete"));
assert.equal(partial.files.length,1,"incomplete transfer left a file");
// Exercise the real credential handoff, including a scoped read-only key.
// Imported arrays interpolate to the same Basic credentials as local setup.
mode="";
const operations=[
  ["list"],["status","v"],["fetch","v","--keep"],["fetch","v"],
  ["get","fixture:1","--no-wait"],["delete","q","a"],["clear","--failed"]
].map(args=>["metube",...args,"--json",...main]);
const expected=[];
for(const cmd of operations){
  const result=await run(bun,cmd);
  assert.equal(result.code,0,result.err);
  assert(result.calls.length>0&&result.calls.every(c=>c[2]==="basic"));
  expected.push(result);
}
let checked=0;
for(const daemon of [bun,rust]){
  const root=mkdtempSync(home+"/hub-"),phrase="temporary MeTube hub passphrase";
  const env={...process.env,HOME:root,AGENTIO_HOME:root,AGENTIO_TOKEN:"",
    AGENTIO_PASSPHRASE:phrase,NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
  function local(...args:string[]){
    const child=Bun.spawnSync([...daemon,...args],{env,stdin:"ignore",timeout:12000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  local("vault","init","--no-migrate");
  const file=readFileSync(root+"/vault.path","utf8").trim();
  const seed={version:1,config:{profiles:{metube:[{name:"main"}]}},
    credentials:{metube:{main:{url:base,username:["user"],password:[key]}}}};
  writeFileSync(file,await encryptVault(JSON.stringify(seed),phrase));
  await withDashboard(daemon,async ui=>{
    const grant=(name:string,...flags:string[])=>local("key","create",name,"--url",new URL(ui).origin,
      "--profiles","metube/main","--requests-per-minute","unlimited",...flags);
    const writer=grant("writer"),reader=grant("reader","--read-only");
    for(const [i,cmd] of operations.entries()){
      const blocked=expected[i].calls.some(c=>c[0]!=="GET");
      const readResults=[];
      for(const client of [bun,rust]){
        const side="remote-"+client[0].split("/").at(-1);
        assert.deepEqual(await run(client,cmd,"",side,writer),expected[i],cmd.join(" "));
        const read=await run(client,cmd,"",side,reader);
        if(blocked){
          assert.notEqual(read.code,0);
          assert.match(read.out+read.err,/PERMISSION_DENIED/);
          assert.deepEqual(read.calls,[]);
          assert.equal(read.files.length,1);
        }else assert.deepEqual(read,expected[i]);
        assert(!existsSync(home+"/"+side+"/vault.path"));
        readResults.push(read);
        checked+=2;
      }
      assert.deepEqual(readResults[1],readResults[0]);
    }
  },env);
}
console.log("Matched",checked,"MeTube operations with scoped keys across both clients and hubs");
broken.stop(true);
cdn.stop(true);
server.stop(true);
console.log("Matched "+count+" MeTube CLI cases including requests, output, progress and saved file bytes");
