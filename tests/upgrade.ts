// Feed a previous Rust updater the actual distribution files over loopback.
// Run only in the upgrade-test Docker stage with the network disabled.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {copyFileSync,existsSync,mkdtempSync,readFileSync,readdirSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {createInterface} from "node:readline";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const previous=process.env.RUST_TEST_BIN!;
const home=mkdtempSync("/tmp/agentio-upgrade-");
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_NO_AUTO_UPDATE:"1",
  AGENTIO_TOKEN:"",GITHUB_TOKEN:"",GH_TOKEN:"",AGENTIO_PASSPHRASE:"disposable upgrade fixture"};
const platform="linux-"+process.arch;
const version=Bun.TOML.parse(readFileSync("Cargo.toml","utf8")).package.version;
const old=Bun.TOML.parse(readFileSync("/tmp/previous/Cargo.toml","utf8")).package.version;
const tag="v"+version;
const repo="plosson/agentio-rust/releases";
const prefix="/github.com/"+repo;
const download=prefix+"/download/"+tag+"/";
const names=["agentio","agentio-session"];
// The source-only test needs just the previous updater. With a published
// pair available, also exercise its real encrypted vault and offline store.
const published=process.env.PREVIOUS_RELEASE;
function run(name:string,args:string[],input=""){
  const proc=Bun.spawnSync([home+"/"+name,...args],{env,cwd:home,
    stdin:Buffer.from(input),timeout:20000});
  assert.equal(proc.exitCode,0,proc.stderr.toString());
  return proc.stdout.toString().trim();
}
function verifyData(){
  assert.equal(run("agentio",["secrets","get","EXAMPLE","--profile","demo"]),"fixture value");
  const frames=[{key:"1".repeat(64),offline:true},{op:"contacts"}];
  const output=run("agentio-session",[],frames.map(frame=>JSON.stringify(frame)).join("\n")+"\n");
  assert.match(output,/"result":\[\]/);
  for(const db of ["device.db","messages.db"]){
    const bytes=readFileSync(home+"/"+db);
    assert(bytes.length>16&&!bytes.subarray(0,16).equals(Buffer.from("SQLite format 3\0")));
  }
}
// A key issued by the installed version must keep its URL and scope when
// the hub and clients upgrade independently. Use a fixed loopback port
// inside this container so the same key works across daemon restarts.
const port="18437";
let reader="";
async function checkHub(daemon:string,clients:string[],profile:string,value:string){
  const child=spawn(daemon,["daemon","start","--json","--host","127.0.0.1","--port",port],{
    cwd:home,env:{...env,AGENTIO_KEEPALIVE_HOURS:"0"},stdio:["ignore","pipe","inherit"]});
  const timer=setTimeout(()=>child.kill("SIGKILL"),60000);
  const exit=once(child,"close"),lines=createInterface({input:child.stdout!});
  const events:string[]=[];
  lines.on("line",line=>events.push(JSON.parse(line).event));
  try{
    await Promise.race([once(lines,"line"),exit]);
    assert.equal(events[0],"listening");
    for(const cli of clients){
      const remote=(args:string[])=>Bun.spawnSync([cli,"secrets",...args],{cwd:home,
        env:{...env,AGENTIO_HOME:home+"/client",AGENTIO_TOKEN:reader,AGENTIO_PASSPHRASE:""},
        stdin:"ignore",timeout:10000});
      const read=remote(["get","SHARED","--profile",profile]);
      assert.equal(read.exitCode,0,read.stderr.toString());
      assert.equal(read.stdout.toString().trim(),value);
      const write=remote(["set","SHARED","forbidden","--profile",profile]);
      assert.equal(write.exitCode,2);
      assert.match(write.stderr.toString(),/PERMISSION_DENIED/);
      const hidden=remote(["get","EXAMPLE","--profile","demo"]);
      assert.notEqual(hidden.exitCode,0);
      assert.match(hidden.stderr.toString(),/PROFILE_NOT_FOUND/);
      assert(!hidden.stdout.toString().includes("fixture value"));
    }
    assert.equal(run("agentio",["secrets","get","SHARED","--profile",profile]),value);
  }finally{
    child.kill("SIGTERM");
    const [code]=await exit;
    clearTimeout(timer);
    assert.equal(code,0);
    assert.equal(events.at(-1),"stopped");
  }
}
async function undoReset(){
  const child=Bun.spawn(["script","-qec","./agentio vault reset","/dev/null"],{
    env,cwd:home,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:20000});
  let transcript="",sent=false;
  try{
    for await(const part of child.stdout.pipeThrough(new TextDecoderStream())){
      transcript+=part;
      if(!sent&&transcript.includes("Continue?")){
        sent=true;
        // Select Yes, undo that edit, then accept the default No.
        child.stdin.write("\t\x1f\r");
        await child.stdin.flush();
      }
    }
    assert(sent,"Missing reset prompt");
    assert.equal(await child.exited,0);
    assert.match(transcript,/Aborted/);
  }finally{child.kill()}
}
const assets=names.map(bin=>{
  const name=bin+"-"+platform;
  const digest=createHash("sha256").update(readFileSync("/dist/"+name)).digest("hex");
  if(published)copyFileSync(published+"/"+bin,home+"/"+bin);
  else writeFileSync(home+"/"+bin,"original "+bin,{mode:0o755});
  return {name,digest:"sha256:"+digest,browser_download_url:"https:/"+download+name};
});
const requests:string[]=[];
const timestamps:string[]=[];
const memoryToken="disposable-upgrade-token";
const manifest="SHA256SUMS-"+platform;
let corruptWorker=false,rateLimited=false;
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=new URL(req.url).pathname;
  if(path.startsWith("/memory/")){
    if(req.headers.get("authorization")!=="Bearer "+memoryToken)return new Response(null,{status:401});
    if(path==="/memory/healthcheck"&&req.method==="GET")return Response.json({status:"healthy"});
    if(path==="/memory/messages"&&req.method==="POST"){
      const body=await req.json();
      timestamps.push(body.messages[0].timestamp);
      return Response.json({ok:true},{status:202});
    }
    return new Response(null,{status:404});
  }
  requests.push(path);
  if(path===prefix+"/latest")return Response.redirect("https:/"+prefix+"/tag/"+tag,302);
  if(path==="/api.github.com/repos/"+repo+"/tags/"+tag){
    if(rateLimited)return new Response(null,{status:403,headers:{"x-ratelimit-remaining":"0"}});
    return Response.json({tag_name:tag,assets});
  }
  if(path===download+manifest)return new Response(Bun.file("/dist/"+manifest));
  const file=assets.find(a=>path===download+a.name);
  if(corruptWorker&&file===assets[1])return new Response("damaged worker");
  return file?new Response(Bun.file("/dist/"+file.name)):new Response(null,{status:404});
}});
// Keep the event loop free to service the CLI's loopback requests. Only
// the old binary receives the token. The new one must reopen its profile.
async function memory(args:string[],input?:string){
  const proc=Bun.spawn([home+"/agentio","memory",...args],{env,cwd:home,
    stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:20000});
  const [code,out,err]=await Promise.all([proc.exited,new Response(proc.stdout).text(),new Response(proc.stderr).text()]);
  assert(!(out+err).includes(memoryToken));
  assert.equal(code,0,err);
}
async function update(...flags:string[]){
  const child=Bun.spawn([previous,"--exact","update::comparison::fixture","--ignored","--nocapture"],{
    env:{...env,UPDATE_FIXTURE:server.url.origin,UPDATE_TEST_EXE:home+"/agentio",
      UPDATE_ARGS:JSON.stringify(["update",...flags])},
    stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:60000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  if(corruptWorker){
    assert.notEqual(code,0);
    assert.match(err,/Release checksum mismatch/);
    return "";
  }
  assert.equal(code,0,err);
  return out.split("BEGIN OUTPUT\n")[1];
}
try{
  if(published){
    for(const name of names)assert.equal(run(name,["--version"]),old);
    run("agentio",["vault","init","--no-migrate"]);
    run("agentio",["secrets","profile","add","--profile","demo"]);
    run("agentio",["secrets","set","EXAMPLE"],"fixture value\n");
    run("agentio",["secrets","profile","add","--profile","shared"]);
    run("agentio",["secrets","set","SHARED","--profile","shared"],"before\n");
    reader=run("agentio",["key","create","reader","--url","http://127.0.0.1:"+port,
      "--profiles","secrets/shared","--read-only"]);
    await checkHub(home+"/agentio",[home+"/agentio"],"shared","before");
    await memory(["profile","add","archive","--url",server.url.origin+"/memory","--token-stdin"],memoryToken+"\n");
    verifyData();
  }
  const fingerprint=(file:string)=>createHash("sha256").update(readFileSync(home+"/"+file)).digest("hex");
  const snapshot=()=>[...names,...(published?["vault.enc","vault.path","device.db","messages.db"]:[])].map(fingerprint);
  const original=snapshot();
  assert.deepEqual(JSON.parse(await update("--check","--json")),
    {v:1,event:"version",current:old,latest:version,updateAvailable:true});
  assert.deepEqual(requests,[prefix+"/latest"]);
  assert.deepEqual(snapshot(),original);
  const downloadRequests=[prefix+"/latest","/api.github.com/repos/"+repo+"/tags/"+tag,...assets.map(a=>download+a.name)];
  // The published 3.61.1 updater predates the checksum manifest fallback.
  // Restore both old executables before exercising the second download path.
  for(const limited of published&&old!=="3.61.1"?[false,true]:[false]){
    rateLimited=limited;
    const expected=downloadRequests.slice();
    if(limited){
      for(const name of names)copyFileSync(published!+"/"+name,home+"/"+name);
      assert.deepEqual(snapshot(),original);
      expected.splice(2,0,download+manifest);
    }
    requests.length=0;
    corruptWorker=true;
    await update("--yes");
    assert.deepEqual(requests,expected);
    assert.deepEqual(snapshot(),original);
    assert(!readdirSync(home).some(file=>file.startsWith(".agentio-update-")));
    requests.length=0;
    corruptWorker=false;
    assert((await update("--yes")).includes("Successfully updated to version "+version));
    assert.deepEqual(requests,expected);
    assert.deepEqual(snapshot().slice(2),original.slice(2));
    for(const name of names){
      const path=home+"/"+name;
      assert(readFileSync(path).equals(readFileSync("/dist/"+name+"-"+platform)));
      const probe=Bun.spawnSync([path,"--version"],{env,stdin:"ignore",timeout:10000});
      assert.equal(probe.exitCode,0);
      assert.equal(probe.stdout.toString().trim(),version);
    }
    if(limited)console.log("Verified rate-limited upgrade and damaged worker rejection using "+manifest);
  }
  if(published){
    const installed=snapshot();
    await undoReset();
    assert.deepEqual(snapshot(),installed);
    verifyData();
    console.log("Verified reset cancellation and reopened the published version’s encrypted vault and offline session database");
    for(const time of ["10:20:30:5","10:20:30.5"]){
      await memory(["add","--profile","archive","--group","work","--ref","event","--text","meeting",
        "--time","2026-03-04 "+time+"+01:30"]);
    }
    assert.deepEqual(timestamps,["2026-03-04T08:50:30.005Z","2026-03-04T08:50:30.500Z"]);
    console.log("Verified upgraded Memory profile and timestamp conversion on "+platform);
    run("agentio",["profile","rename","secrets","shared","renamed"]);
    run("agentio",["secrets","set","SHARED","--profile","renamed"],"after\n");
    const clients=[home+"/agentio",published+"/agentio"];
    for(const daemon of clients)await checkHub(daemon,clients,"renamed","after");
    console.log("Verified the original scoped reader with both clients and hubs after a rename on "+platform);
  }
  console.log("Verified "+old+" updater discovery and paired upgrade to "+version+" on "+platform);
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
