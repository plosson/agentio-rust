import {nestedJson} from "./nested-json";
import {deflateSync} from "node:zlib";
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {createHash} from "node:crypto";
import {existsSync,readdirSync,mkdtempSync,writeFileSync,readFileSync,statSync,symlinkSync,readlinkSync,rmSync,utimesSync} from "node:fs";
import {getCurrentVersion,getPlatform} from "../../src/commands/update";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/update-"),exe=home+"/agentio",worker=exe+"-session",state=home+"/update-check.json";
const current=getCurrentVersion(),[major,minor]=current.split(".").map(Number);
const newer="v"+major+"."+(minor+1)+".0";
const platform=getPlatform(),repo="plosson/agentio-rust";
let mode="",tag=newer;
function probe(bin:string){
  const version=mode===bin+"-mismatch"?current:tag.replace(/^v/,"");
  return '#!/bin/sh\nif [ "$1" = "--version" ]; then\n'+
    '  [ -z "$GITHUB_TOKEN$GH_TOKEN$AGENTIO_TOKEN$AGENTIO_PASSPHRASE" ] || exit 7\n'+
    '  [ "$AGENTIO_SAFE_MODE" = 1 ] && [ "$PWD" = "$HOME" ] || exit 8\n'+
    '  echo "'+version+'"\n  exit 0\nfi\n';
}
// This disposable interpreter exists for --version but disappears before
// the installed CLI is executed. Both startup probes must still succeed.
const interpreter=home+"/probe-shell";
const cliBytes=()=>mode==="lost-interpreter"?probe("cli")
  .replace("#!/bin/sh","#!"+interpreter)
  .replace("  exit 0","  /bin/rm '"+interpreter+"' || exit 9\n  exit 0"):
  mode==="unlaunchable"?"#!/no/such/interpreter\n":
  probe("cli")+'echo "relaunch:$AGENTIO_AUTO_UPDATED:$1"\nexit 23\n';
const workerBytes=()=>mode==="worker-failed"?"#!/bin/sh\nexit 1\n":
  mode==="worker-timeout"?"#!/bin/sh\nexec /bin/sleep 30\n":probe("worker");
const requests:{path:string,method:string,auth:string|null}[]=[];
const nativeBins=new Map<string,Buffer>();
function releaseAssets(){
  return ["agentio","agentio-session"].map(bin=>{
    const name=bin+"-"+platform;
    const data=nativeBins.get(name)??(bin==="agentio"?cliBytes():workerBytes());
    const digest=createHash("sha256").update(data).digest("hex");
    return {name,digest:"sha256:"+digest,browser_download_url:"https://github.com/"+repo+"/releases/download/"+tag+"/"+name};
  });
}
let interrupt="",chunked=false;
const broken=await interruptedProvider(async req=>{
  const path=new URL(req.url).pathname;
  requests.push({path,method:req.method,auth:req.headers.get("authorization")});
  if(req.method==="HEAD")return {status:204,data:new Response(null),complete:true};
  const part=path.startsWith("/api.github.com/")?"metadata":path.endsWith("/agentio-"+platform)?"cli":"worker";
  const data=part==="metadata"?{tag_name:tag,assets:releaseAssets()}:new Response(part==="cli"?cliBytes():workerBytes());
  return {status:200,data,complete:part!==interrupt,chunked:chunked&&part===interrupt};
});
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const url=new URL(req.url);
  const hop=Number(url.searchParams.get("hop"));
  const path=url.pathname.replace("plosson/agentio/","plosson/agentio-rust/");
  requests.push({path,method:req.method,auth:req.headers.get("authorization")});
  if(path==="/github.com/"+repo+"/releases/latest"){
    if(mode==="slow")await Bun.sleep(4000);
    if(mode==="hold")await Bun.sleep(400);
    if(mode.startsWith("api"))return new Response(null);
    const target=mode==="foreign"?"another/project":mode==="canonical"?"PLOSSON/Agentio-Rust":repo;
    return new Response(null,{status:302,headers:{location:"https://github.com/"+target+"/releases/tag/"+tag}});
  }
  if(path.startsWith("/api.github.com/")){
    if(mode==="apiMoved"&&hop<2)return new Response(null,{status:hop?307:301,headers:{location:"?hop="+(hop+1)}});
    if(mode==="apiForeign")return Response.redirect(cdn.url.origin+"/untrusted",302);
    if(mode==="apiDeflate"||mode==="apiZstd"){
      const body=Buffer.from(JSON.stringify({tag_name:tag,assets:releaseAssets()}));
      const deflate=mode==="apiDeflate";
      return new Response(deflate?deflateSync(body):Bun.zstdCompressSync(body),{headers:{"content-encoding":deflate?"deflate":"zstd"}});
    }
    if(mode==="apiSlow")await Bun.sleep(4000);
    if(mode==="api404")return new Response("",{status:404});
    if(mode==="api500")return new Response("",{status:500});
    if(mode==="apiRate"||mode.startsWith("manifest"))return new Response("",{status:403,headers:{"x-ratelimit-remaining":"0","x-ratelimit-reset":"1"}});
    if(mode==="apiEcho")return new Response(req.headers.get("authorization")!.slice(7));
    if(mode==="apiEmptyBody")return new Response("");
    if(mode==="apiNull")return Response.json(null);
    if(mode==="apiMissingTag")return Response.json({});
    if(mode==="apiNullTag")return Response.json({tag_name:null});
    if(mode==="apiNumberTag")return Response.json({tag_name:42});
    if(mode==="apiHtml")return new Response("<html>Unavailable</html>");
    if(mode==="apiMalformed")return new Response('{"tag_name":');
    if(mode==="apiNoContent")return new Response(null,{status:204});
    if(mode==="apiBom")return new Response("\ufeff"+JSON.stringify({tag_name:tag,assets:releaseAssets()}));
    if(mode==="apiDeep")return Response.json({tag_name:tag,assets:releaseAssets(),extra:JSON.parse("[".repeat(200)+"0"+"]".repeat(200))});
    const assets=releaseAssets();
    if(mode==="apiExtra"||mode==="apiInvalidExtra"||mode==="native"){
      const body=JSON.stringify({tag_name:tag,assets:assets.map(a=>({...a,uploader:"@extra@"})),author:"@extra@"})
        .replaceAll('"@extra@"',nestedJson);
      return new Response(mode==="apiInvalidExtra"?body.slice(0,-1)+",}":body);
    }
    if(mode==="missing")assets.pop();
    if(mode==="apiEmpty")assets.length=0;
    if(mode==="encodedTag")for(const a of assets)a.browser_download_url=a.browser_download_url.replace("+","%2B");
    if(mode==="wrongUrl")assets[1].browser_download_url="https://example.invalid/session";
    if(mode==="noDigest")assets[1].digest="";
    return Response.json({tag_name:mode==="changed"?"v1.0.0":tag,assets});
  }
  if(path.endsWith("/SHA256SUMS-"+platform)){
    if(mode==="manifest404")return new Response("",{status:404});
    if(mode==="manifestForeign")return Response.redirect(cdn.url.origin+"/untrusted",302);
    if(mode==="manifestOversize")return new Response("x".repeat(16385));
    const entries=releaseAssets().map(a=>a.digest.slice(7)+"  "+a.name);
    if(mode==="manifestMissing")entries.pop();
    if(mode==="manifestDuplicate")entries.push(entries[1]);
    if(mode==="manifestInvalid")entries[0]="xyz  agentio-"+platform;
    if(mode==="manifestWrong")entries[1]="0".repeat(64)+"  agentio-session-"+platform;
    entries.push("1".repeat(64)+"  agentio-"+platform+".tar.gz");
    return new Response(entries.join("\n")+"\n");
  }
  if(mode==="native"){
    const file=nativeBins.get(path.split("/").at(-1)!);
    return file?new Response(file):new Response("",{status:404});
  }
  if(mode==="cdn"){
    if(hop<12)return new Response(null,{status:302,headers:{location:"?hop="+(hop+1)}});
    return Response.redirect(cdn.url.origin+path,307);
  }
  if(path.endsWith("/agentio-"+platform))return new Response(cliBytes());
  if(path.endsWith("/agentio-session-"+platform)){
    // Simulate an independent package manager that does not take the
    // updater's directory lock while the second asset is in flight.
    if(mode==="replace-cli"){
      rmSync(exe);
      writeFileSync(exe,"other cli",{mode:0o750});
    }
    if(mode==="edit-worker")writeFileSync(worker,"other session");
    if(mode==="delete-worker")rmSync(worker);
    if(mode==="add-worker")writeFileSync(worker,"new session",{mode:0o700});
    if(mode==="gone")return new Response("",{status:404});
    return new Response(mode==="corrupt"?"corrupt":workerBytes());
  }
  return new Response("unexpected route",{status:500});
}});
const cdn=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const path=new URL(req.url).pathname;
  requests.push({path:"/cdn"+path,method:req.method,auth:req.headers.get("authorization")});
  const cli=path.endsWith("/agentio-"+platform);
  const raw=Buffer.from(cli?cliBytes():workerBytes());
  return new Response(cli?deflateSync(raw):Bun.zstdCompressSync(raw),{headers:{"content-encoding":cli?"deflate":"zstd"}});
}});
const root=server.url.origin;
writeFileSync(home+"/mock.ts",`
const original=globalThis.fetch;
globalThis.fetch=(input,init)=>original(process.env.UPDATE_FIXTURE+"/"+String(input).replace("https://",""),init);
`);
const read=(path:string)=>readFileSync(path,"utf8");
function reset(){
  writeFileSync(exe,"old cli",{mode:0o750});
  writeFileSync(worker,"old session",{mode:0o700});
  rmSync(state,{force:true});
}
const automaticReference=`
import {maybeAutoUpdate} from "../src/commands/auto-update";
const unexpected=()=>{throw new Error("unexpected install or relaunch")};
await maybeAutoUpdate(JSON.parse(process.env.UPDATE_PATH),{
  now:Date.now,isCompiled:()=>true,execPath:process.env.UPDATE_TEST_EXE,
  install:unexpected,relaunch:unexpected,exit:unexpected
});
`;
async function run(args:string[],reference=false,input="",origin=root,tty=false,concurrent=false,path=["gmail","list"],overrides={}){
  if(!concurrent)requests.length=0;
  const env={...process.env,HOME:home,AGENTIO_HOME:home,UPDATE_FIXTURE:origin,UPDATE_TEST_EXE:exe,
    UPDATE_ARGS:JSON.stringify(args),GH_TOKEN:"fallback",GITHUB_TOKEN:"synthetic",
    UPDATE_PATH:JSON.stringify(path),CI:"",AGENTIO_AUTO_UPDATED:"",AGENTIO_NO_AUTO_UPDATE:"",...overrides};
  const cmd=reference?["bun","--preload",home+"/mock.ts",...(args.length?["../src/index.ts",...args]:["-e",automaticReference])]:
    [process.env.RUST_TEST_BIN!,"--exact","update::comparison::fixture","--ignored","--nocapture"];
  if(mode==="apiFallback")env.GITHUB_TOKEN="";
  const child=tty?["script","-qec",cmd.join(" "),"/dev/null"]:cmd;
  const proc=Bun.spawn(child,{env,stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
  const [code,out,err]=await Promise.all([proc.exited,new Response(proc.stdout).text(),new Response(proc.stderr).text()]);
  for(const req of requests)assert.equal(req.auth,req.path.startsWith("/api.github.com/")?(mode==="apiFallback"?"Bearer fallback":"Bearer synthetic"):null);
  return {code,out:reference?out:out.replaceAll("\r\n","\n").split("BEGIN OUTPUT\n")[1],err};
}
const lock=home+"/update.lock";
async function terminal(keys:string,outcome:number|(()=>Promise<void>),install=false){
  const change=typeof outcome==="function"?outcome:undefined;
  let expected:string[]=[];
  const files=()=>[read(exe),existsSync(worker)?read(worker):""];
  reset();
  requests.length=0;
  const env={...process.env,HOME:home,AGENTIO_HOME:home,UPDATE_FIXTURE:root,UPDATE_TEST_EXE:exe,
    UPDATE_ARGS:'["update"]',GITHUB_TOKEN:"synthetic",TERM:"xterm"};
  const cmd=process.env.RUST_TEST_BIN+" --exact update::comparison::fixture --ignored --nocapture";
  const child=Bun.spawn(["script","-qec",cmd,"/dev/null"],{
    env,stdin:"pipe",stdout:"pipe",stderr:"inherit",timeout:10000
  });
  let sent=false,output="";
  try{
    for await(const part of child.stdout){
      output+=Buffer.from(part).toString();
      if(!sent && output.includes("[y/N]")){
        sent=true;
        if(change){
          await change();
          expected=files();
          requests.length=0;
        }
        child.stdin.write(keys);
        await child.stdin.flush();
      }
    }
    assert(sent,output);
    if(change){
      assert.notEqual(await child.exited,0,output);
      assert.match(output,/Installation changed/);
      assert.deepEqual(files(),expected);
      assert.equal(requests.length,0);
      return;
    }
    assert.equal(await child.exited,outcome,output);
    assert.equal(read(exe),install?cliBytes():"old cli",output);
    assert.equal(read(worker),install?workerBytes():"old session",output);
    assert.equal(requests.filter(r=>r.path.includes("/download/")).length,install?2:0);
  }finally{child.kill()}
}
async function policy(reference:boolean,condition:string){
  reset();
  rmSync(lock,{force:true});
  if(condition==="fresh"||condition==="stale"){
    writeFileSync(lock,"12345");
    if(condition==="stale"){
      const old=new Date(Date.now()-3600000);
      utimesSync(lock,old,old);
    }
  }
  const now=Date.now();
  const states:Record<string,string>={
    recent:JSON.stringify({lastCheck:now-60000}),fraction:JSON.stringify({lastCheck:now-1234.5}),
    old:JSON.stringify({lastCheck:now-86400001}),future:JSON.stringify({lastCheck:now+60000}),
    string:JSON.stringify({lastCheck:String(now)}),garbage:"not json",empty:"null"
  };
  if(states[condition])writeFileSync(state,states[condition]);
  const overrides=["CI","AGENTIO_AUTO_UPDATED","AGENTIO_NO_AUTO_UPDATE"].includes(condition)?{[condition]:"1"}:{};
  const path=condition==="daemon"?["daemon","start"]:condition==="update"?["profile","update"]:["gmail","list"];
  const result=await run([],reference,"",root,false,false,path,overrides);
  assert.equal(result.code,0,result.err);
  assert.equal(read(exe),"old cli");
  const saved=existsSync(state)?read(state):null;
  if(requests.length){
    assert(saved?.endsWith("\n"));
    assert(JSON.parse(saved).lastCheck>=now);
  }
  return {err:result.err,methods:requests.map(r=>r.method),lock:existsSync(lock)?read(lock):null,saved:requests.length?"updated":saved===states[condition]?"same":saved};
}
try{
  reset();
  await terminal("yes\r",async()=>{
    tag="v"+major+"."+(minor+2)+".0";
    try{
      const latest=await run(["update","-y"],false,"",root,false,true);
      assert.equal(latest.code,0,latest.err);
      assert.deepEqual([read(exe),read(worker)],[cliBytes(),workerBytes()]);
    }finally{tag=newer}
  });
  await terminal("yes\r",async()=>{writeFileSync(worker,"changed worker")});
  await terminal("yes\r",async()=>{rmSync(worker)});
  for(mode of ["replace-cli","edit-worker","delete-worker","add-worker"]){
    for(const automatic of [false,true]){
      reset();
      if(mode==="add-worker")rmSync(worker);
      const result=await run(automatic?[]:["update","--yes"]);
      assert.equal(result.code,automatic?0:5,mode+" "+result.err);
      assert.match(result.err,/Installation changed while checking for updates/);
      assert(!result.err.includes("Installing update"));
      assert.equal(requests.filter(r=>r.path.includes("/download/")).length,2);
      assert.equal(read(exe),mode==="replace-cli"?"other cli":"old cli");
      if(mode==="delete-worker")assert(!existsSync(worker));
      else assert.equal(read(worker),mode==="edit-worker"?"other session":mode==="add-worker"?"new session":"old session");
      assert(!existsSync(lock));
      assert(!readdirSync(home).some(name=>name.startsWith(".agentio-update-")));
    }
  }
  mode="";
  reset();
  let count=0;
  const check=["update","--check"];
  for(mode of ["apiMoved","apiDeflate","apiZstd"]){
    for(const args of [check,[...check,"--json"]]){
      const expected=await run(args,true);
      assert.equal(expected.code,0,expected.err);
      assert.deepEqual(await run(args),expected,mode);
      assert.equal(requests.length,mode==="apiMoved"?4:2);
      count++;
    }
  }
  mode="apiForeign";
  const foreign=await run(check);
  assert.notEqual(foreign.code,0);
  assert.equal(requests.length,2);
  for(mode of ["cdn","encodedTag"]){
    reset();
    tag=mode==="encodedTag"?newer+"+build":newer;
    const updated=await run(["update","-y"]);
    assert.equal(updated.code,0,updated.err);
    assert.equal(read(exe),cliBytes());
    assert.equal(read(worker),workerBytes());
    if(mode==="cdn")assert.equal(requests.filter(r=>r.path.startsWith("/cdn/")).length,2);
  }
  reset();
  tag=newer;
  mode="apiEcho";
  const echo=await run([...check,"--json"]);
  assert.equal(JSON.parse(echo.out).message,"Invalid JSON response");
  assert.doesNotMatch(echo.out+echo.err,/synthetic/);
  for(mode of ["apiBom","apiDeep","apiExtra","apiHtml","apiMalformed","apiNoContent","apiEmptyBody","apiNull","apiMissingTag","apiNullTag","apiNumberTag"]){
    for(const args of [check,[...check,"--json"]]){
      const expected=await run(args,true);
      assert.deepEqual(await run(args),expected,mode);
      count++;
    }
  }
  mode="";
  for(chunked of [false,true]){
    interrupt="metadata";
    for(const args of [check,[...check,"--json"]]){
      const expected=await run(args,true,"",broken.origin);
      assert.match(expected.out+expected.err,/ECONNRESET/);
      assert.deepEqual(await run(args,false,"",broken.origin),expected);
      count++;
    }
    for(interrupt of ["metadata","cli","worker"]){
      for(const automatic of [false,true]){
        reset();
        const result=await run(automatic?[]:["update","-y"],false,"",broken.origin);
        assert.equal(result.code===0,automatic);
        assert.match(result.err,/ECONNRESET/);
        assert.equal(requests.length,interrupt==="metadata"?2:interrupt==="cli"?3:4);
        assert.equal(read(exe),"old cli");
        assert.equal(read(worker),"old session");
        assert(!existsSync(lock));
        assert(!readdirSync(home).some(file=>file.startsWith(".tmp")));
      }
    }
  }
  reset();
  for(tag of [newer,"v"+current,"v1.0.0","v"+(major+1)+".0.0",
    "v"+major,major+"."+(minor+1),newer+"-rc.1",current+"+build",current+".9",
    "v"+major+"."+minor+".1e1","v"+major+"."+minor+".0x10","nightly","vInf.0"]){
    for(const flags of [[],["--json"],["--force"]]){
      const args=[...check,...flags];
      const expected=await run(args,true);
      assert.equal(expected.code,0,expected.err);
      assert.deepEqual(await run(args),expected);
      assert.deepEqual(requests.map(r=>r.method),["HEAD"]);
      count++;
    }
  }
  tag=newer;
  for(mode of ["api","api404","api500","apiFallback"]){
    for(const flags of [[],["--json"]]){
      const args=[...check,...flags];
      const expected=await run(args,true);
      assert.deepEqual(await run(args),expected);
      assert.deepEqual(requests.map(r=>r.method),["HEAD","GET"]);
      count++;
    }
  }
  // A new repository has no latest tag. Explicit installs must stop
  // before confirmation or download. A background check still records
  // its attempt so the next command does not immediately retry.
  mode="api404";
  for(const args of [["update"],["update","--force","--yes"]]){
    reset();
    const expected=await run(args,true);
    const actual=await run(args);
    assert.deepEqual(actual,expected);
    assert.notEqual(actual.code,0);
    assert.match(actual.err,/No releases found/);
    assert.deepEqual(requests.map(r=>r.method),["HEAD","GET"]);
    assert.equal(read(exe),"old cli");
    assert.equal(read(worker),"old session");
    assert(!existsSync(lock)&&!existsSync(state));
    count++;
  }
  const noRelease=await policy(true,"due");
  assert.deepEqual(await policy(false,"due"),noRelease);
  assert.match(noRelease.err,/automatic update skipped: No releases found/);
  assert.equal(noRelease.saved,"updated");
  assert.equal(noRelease.lock,null);
  assert.equal((await run([])).err,"");
  assert.equal(requests.length,0);
  count++;
  mode="api";
  for(tag of [major+"."+(minor+1),newer+"-rc.1","v"+current+".4"]){
    const args=[...check,"--json"];
    assert.deepEqual(await run(args),await run(args,true));
    count++;
  }
  tag=newer;
  mode="apiEmpty";
  assert.deepEqual(await run(["update","-y"]),await run(["update","-y"],true));
  count++;
  mode="apiRate";
  const rate=await run([...check,"--json"]);
  assert.equal(JSON.parse(rate.out).code,"RATE_LIMITED");
  assert.match(rate.out,/resets in ~1 min/);
  // An exact tag from the public redirect still permits a verified
  // installation when the tagged release API has exhausted its quota.
  const manifestPath="/github.com/"+repo+"/releases/download/"+tag+"/SHA256SUMS-"+platform;
  mode="manifest";
  for(const automatic of [false,true]){
    reset();
    const installed=await run(automatic?[]:["update","-y"]);
    assert.equal(installed.code,automatic?23:0,installed.err);
    assert.equal(requests[2].path,manifestPath);
    assert.equal(requests.length,5);
    assert.equal(read(exe),cliBytes());
    assert.equal(read(worker),workerBytes());
    assert(!existsSync(lock));
  }
  reset();
  for(mode of ["manifestMissing","manifestDuplicate","manifestInvalid","manifestWrong",
      "manifestOversize","manifestForeign","manifest404"]){
    const failure=await run(["update","-y"]);
    assert.notEqual(failure.code,0,mode);
    assert.equal(requests[2].path,manifestPath);
    assert.equal(requests.length,mode==="manifestWrong"?5:3,mode);
    if(mode==="manifest404")assert.match(failure.err,/GitHub API rate limit exceeded/);
    if(mode==="manifestWrong")assert.match(failure.err,/Release checksum mismatch/);
    assert.equal(read(exe),"old cli");
    assert.equal(read(worker),"old session");
    assert(!readdirSync(home).some(name=>name.startsWith(".agentio-update-")));
  }
  mode="canonical";
  const canonical=await run(check,true);
  assert.deepEqual(await run(check),canonical);
  assert.deepEqual(requests.map(r=>r.method),["HEAD"]);
  count++;
  for(const unsafe of ["v3%2Ftest","v3%3Ftest","v3%23test","%2E%2E"]){
    tag=unsafe;
    const rejected=await run(["update","-y"]);
    assert.notEqual(rejected.code,0,unsafe);
    assert(requests.every(r=>r.path.endsWith("/releases/latest")));
    assert.equal(read(exe),"old cli");
    assert.equal(read(worker),"old session");
  }
  tag=newer;
  mode="foreign";
  assert.equal((await run(check)).code,0);
  assert(requests[1].path.endsWith("/releases/latest"));
  const offline=await run([...check,"--json"],false,"","http://127.0.0.1:1");
  assert.equal(JSON.parse(offline.out).code,"NETWORK_ERROR");
  assert.deepEqual(offline,await run([...check,"--json"],true,"","http://127.0.0.1:1"));
  count++;
  mode="";
  for(const reply of ["","no\n","\u0085yes\n"]){
    assert.deepEqual(await run(["update"],false,reply),await run(["update"],true,reply));
    count++;
  }
  await terminal("ys\x1b[De\r",0,true);
  await terminal("yes\x01\x0bno\r",0,false);
  await terminal("\x04",0,false);
  await terminal("\x03",130,false);
  for(mode of ["changed","missing","wrongUrl","noDigest","gone","corrupt"]){
    const failure=await run(["update","-y"]);
    assert.notEqual(failure.code,0,mode);
    assert.equal(read(exe),"old cli");
    assert.equal(read(worker),"old session");
    if(!["gone","corrupt"].includes(mode))assert.equal(requests.length,2);
  }
  mode="";
  const result=await run(["update"],false,"\ufeff YES \n");
  assert.equal(result.code,0,result.err);
  assert.match(result.err,/Downloading update\.\.\.\nInstalling update/);
  assert.equal(read(exe),cliBytes());
  assert.equal(read(worker),workerBytes());
  assert.equal(statSync(exe).mode&0o777,0o750);
  assert.equal(statSync(worker).mode&0o777,0o700);
  assert(requests[1].path.endsWith("/tags/"+tag));
  reset();
  for(tag of ["v"+(major+1),"v"+current+".4",current+"+build","nightly"]){
    assert.deepEqual(await policy(false,"due"),await policy(true,"due"),tag);
    count++;
  }
  tag="v"+(major+1)+".0.0";
  for(const condition of ["fresh","stale","recent","fraction","old","future","string","garbage","empty","CI","AGENTIO_AUTO_UPDATED","AGENTIO_NO_AUTO_UPDATE","daemon","update"]){
    const expected=await policy(true,condition);
    assert.deepEqual(await policy(false,condition),expected,condition);
    count++;
  }
  reset();
  const majorCheck=await run([]);
  assert.match(majorCheck.err,/major version/);
  assert.equal(requests.length,1);
  assert.equal(read(exe),"old cli");
  tag=newer;
  await run([]);
  assert.equal(requests.length,0);
  reset();
  mode="corrupt";
  const failed=await run([]);
  assert.equal(failed.code,0);
  assert.match(failed.err,/automatic update skipped: Release checksum mismatch/);
  assert.equal(read(exe),"old cli");
  assert.equal(read(worker),"old session");
  for(mode of ["cli-mismatch","worker-mismatch","worker-failed","worker-timeout"]){
    for(const automatic of [false,true]){
      if(automatic && mode==="worker-timeout")continue;
      reset();
      const result=await run(automatic?[]:["update","-y"]);
      assert.equal(result.code===0,automatic,mode);
      assert.match(result.err,/does not report version|failed its version check|version check timed out/);
      assert.equal(read(exe),"old cli");
      assert.equal(read(worker),"old session");
      assert(!readdirSync(home).some(name=>name.startsWith(".agentio-update-")));
    }
  }
  for(const withWorker of [true,false]){
    reset();
    if(!withWorker)rmSync(worker);
    mode="unlaunchable";
    const result=await run([]);
    assert.equal(result.code,0,result.err);
    assert.match(result.err,/automatic update skipped: Could not start downloaded agentio/);
    assert.equal(read(exe),"old cli");
    assert.equal(statSync(exe).mode&0o777,0o750);
    assert.equal(existsSync(worker),withWorker);
    if(withWorker){
      assert.equal(read(worker),"old session");
      assert.equal(statSync(worker).mode&0o777,0o700);
    }
    assert(!existsSync(lock));
    await run([]);
    assert.equal(requests.length,0);
  }
  reset();
  rmSync(worker);
  symlinkSync("absent-worker",worker);
  const linked=await run([]);
  assert.equal(linked.code,0,linked.err);
  assert.equal(readlinkSync(worker),"absent-worker");
  assert.equal(read(exe),"old cli");
  rmSync(worker);
  reset();
  mode="";
  writeFileSync(state,JSON.stringify({lastCheck:Date.now()+3600000}));
  const auto=await run([]);
  assert.equal(auto.code,23,auto.err);
  assert(!existsSync(lock));
  assert.match(auto.out,/relaunch:1:--exact/);
  assert.equal(read(worker),workerBytes());
  reset();
  tag=major+"."+(minor+1);
  const short=await run([]);
  assert.equal(short.code,23,short.err);
  assert(requests[1].path.endsWith("/tags/"+tag));
  assert.equal(read(worker),workerBytes());
  reset();
  mode="api";
  tag="v"+current;
  const forced=await run(["update","--force","--yes"],false,"",root,true);
  assert.equal(forced.code,0,forced.err);
  assert.match(forced.out,/100%/);
  assert.match(forced.out,/Successfully updated/);
  assert.deepEqual(requests.map(r=>r.method),["HEAD","GET","GET","GET"]);
  reset();
  tag=newer;
  for(mode of ["slow","apiSlow"]){
    reset();
    const timeout=await run([]);
    assert.equal(timeout.code,0);
    assert.equal(timeout.err,"agentio: automatic update skipped: no answer from GitHub within 3s\n");
    assert.equal(read(exe),"old cli");
    assert(!existsSync(lock));
    await run([]);
    assert.equal(requests.length,0);
  }
  reset();
  mode="hold";
  const concurrent=await Promise.all([run([]),run([],false,"",root,false,true)]);
  assert.deepEqual(concurrent.map(r=>r.code).sort(),[0,23]);
  assert.equal(requests.filter(r=>r.method==="HEAD").length,1);
  assert.equal(requests.filter(r=>r.path.includes("/download/")).length,2);
  // Check that malformed skipped fields still prevent both downloads.
  reset();
  mode="apiInvalidExtra";
  const malformed=await run(["update","-y"]);
  assert.notEqual(malformed.code,0);
  assert.equal(requests.length,2);
  assert.equal(read(exe),"old cli");
  assert.equal(read(worker),"old session");

  // Neither updater should overwrite a special file in the worker slot.
  mode="";
  tag=newer;
  for(const automatic of [false,true]){
    reset();
    rmSync(worker);
    assert.equal(Bun.spawnSync(["mkfifo",worker]).exitCode,0);
    const result=await run(automatic?[]:["update","--yes"]);
    assert.equal(result.code===0,automatic,result.err);
    assert.match(result.err,/Expected a regular file or symlink/);
    assert(statSync(worker).isFIFO());
    assert.equal(read(exe),"old cli");
    assert(!requests.some(r=>r.path.includes("/download/")));
    assert(!existsSync(lock));
    rmSync(worker);
  }
  reset();

  // Install real Linux executables under a disposable home. The fixtures
  // above use scripts so they can emulate a future version or failed start.
  mode="native";
  tag="v"+current;
  for(const name of ["agentio","agentio-session"]){
    nativeBins.set(name+"-"+platform,readFileSync("./target/release/"+name));
  }
  const installed=await run(["update","--force","--yes"]);
  assert.equal(installed.code,0,installed.err);
  assert.deepEqual(requests.map(r=>r.method),["HEAD","GET","GET","GET"]);
  const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_NO_AUTO_UPDATE:"1",
    AGENTIO_PASSPHRASE:"disposable update test",AGENTIO_TOKEN:"",NODE_ENV:"test"};
  for(const name of ["agentio","agentio-session"]){
    const path=home+"/"+name;
    assert(readFileSync(path).equals(nativeBins.get(name+"-"+platform)!));
    const version=Bun.spawnSync([path,"--version"],{env,stdin:"ignore"});
    assert.equal(version.exitCode,0,version.stderr.toString());
    assert.equal(version.stdout.toString().trim(),current);
  }
  const init=Bun.spawnSync([exe,"vault","init","--no-migrate"],{env,stdin:"ignore"});
  assert.equal(init.exitCode,0,init.stderr.toString());
  const input=[{key:"1".repeat(64),offline:true},{op:"contacts"}].map(v=>JSON.stringify(v)).join("\n")+"\n";
  const session=Bun.spawnSync([worker],{env,cwd:home,stdin:Buffer.from(input),timeout:15000});
  assert.equal(session.exitCode,0,session.stderr.toString());
  assert.match(session.stdout.toString(),/"result":\[\]/);
  // Exercise the post-install exec failure, including the actual CLI and
  // offline worker restored from file descriptors after both renames.
  const originalCli=readFileSync(exe),originalWorker=readFileSync(worker);
  const cliMode=statSync(exe).mode,workerMode=statSync(worker).mode;
  nativeBins.clear();
  tag=newer;
  mode="lost-interpreter";
  for(const kind of ["file","missing","link"]){
    if(kind==="missing")rmSync(worker);
    if(kind==="link")symlinkSync("absent-worker",worker);
    rmSync(state,{force:true});
    const before=readdirSync(home).sort();
    symlinkSync("/bin/sh",interpreter);
    const result=await run([]);
    assert.equal(result.code,0,result.err);
    assert.match(result.err,/Installing update\.\.\./);
    assert.match(result.err,/Could not launch .*Restored previous installation/);
    assert.deepEqual(readdirSync(home).sort(),[...before,"update-check.json"].sort());
    assert(readFileSync(exe).equals(originalCli));
    assert.equal(statSync(exe).mode,cliMode);
    const version=Bun.spawnSync([exe,"--version"],{env,stdin:"ignore",timeout:5000});
    assert.equal(version.exitCode,0,version.stderr.toString());
    assert.equal(version.stdout.toString().trim(),current);
    if(kind==="file"){
      assert(readFileSync(worker).equals(originalWorker));
      assert.equal(statSync(worker).mode,workerMode);
      const restored=Bun.spawnSync([worker],{env,cwd:home,stdin:Buffer.from(input),timeout:15000});
      assert.equal(restored.exitCode,0,restored.stderr.toString());
      assert.match(restored.stdout.toString(),/"result":\[\]/);
    }else if(kind==="link")assert.equal(readlinkSync(worker),"absent-worker");
    else assert(!readdirSync(home).includes("agentio-session"));
    await run([]);
    assert.equal(requests.length,0);
  }
  console.log(count+" Bun update comparisons and paired binary installation, recovery and relaunch passed");
}finally{
  broken.stop();
  server.stop(true);
  cdn.stop(true);
  rmSync(home,{recursive:true,force:true});
}
