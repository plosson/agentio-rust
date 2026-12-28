import {profileDaemons,clientEnv,type RemoteProfile} from "./profile-daemons";
import {nestedJson} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,statSync,writeFileSync} from "node:fs";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
import {once} from "node:events";
import {spawn} from "node:child_process";
import {createInterface} from "node:readline";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/pagerio-"),passphrase="synthetic pagerio fixture";
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const token="AbCdEfGh12345678";
let mode="",count=0;
const calls:any[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const raw=await req.text();
  calls.push([req.method,u.pathname.replaceAll(token,"[token]"),req.headers.get("content-type"),req.headers.get("accept"),req.headers.get("idempotency-key"),raw]);
  if(mode.startsWith("redirect:")&&u.pathname.startsWith("/p/"))return new Response(null,{status:Number(mode.slice(9)),headers:{location:"/delivered"}});
  if(mode==="relay-error")return Response.json({error:{message:"refused "+req.url+" or "+token}},{status:413});
  if(mode==="units")return Response.json({id:"one\ud800",view_url:"local\udc00",delivery:{"\udfff":"\0d800",emoji:"📟"}});
  if(mode==="unitsError")return Response.json({error:{message:"refused \ud800 "+token}},{status:413});
  if(mode.startsWith("receipt-")){
    const meta=mode.includes("large")?'"'+"x".repeat(10*1024*1024)+'"':"[".repeat(620)+"0"+"]".repeat(620);
    const error=mode.endsWith("error");
    const tail=error?'"error":{"message":"No room"}':'"id":"one","view_url":"local"';
    return new Response('{"metadata":'+meta+','+tail+'}'+(mode.endsWith("bad")?"x":""),{status:error?429:200});
  }
  if(mode==="deep")return new Response('{"id":"one","view_url":"local","meta":'+nestedJson+'}');
  if(mode==="deepError")return new Response('{"error":{"message":"No room","meta":'+nestedJson+'}}',{status:413});
  if(mode==="overflow")return new Response('{"id":"one","view_url":"local","meta":[1e400,-1e400]}');
  if(mode==="overflowError")return new Response('{"error":{"message":"No room","limit":1e400}}',{status:413});
  if(mode==="numbers")return new Response('{"id":"one","view_url":"local","delivery":{"b":1.0,"3":0.000001,"2":9007199254740993,"c":1e21,"zero":-0}}');
  if(mode==="bom")return new Response('\ufeff{"id":"one","view_url":"https://example.invalid/page/one"}');
  if(mode==="bad-byte")return new Response(new Blob(['{"error":{"message":"bad ',new Uint8Array([255]),'"}}']),{status:413});
  if(Number(mode))return Response.json({error:{message:"  rejected "+server.url.origin+"/p/"+token+" and "+token+"  "}},{status:Number(mode)});
  if(mode==="plain")return new Response("html",{status:500});
  if(mode==="empty")return new Response(null,{status:204});
  if(mode==="rate")return Response.json({},{status:429});
  if(mode==="invalid")return Response.json({error:{message:" "}},{status:400});
  if(mode==="missing")return Response.json({id:"only"});
  if(raw==="{"&&mode!=="accepted")return Response.json({},{status:400});
  return Response.json({id:"one",view_url:"https://example.invalid/page/one",extra:true});
}});
const base=server.url.origin+"/p/"+token;
const env=(side:string)=>({...process.env,HOME:home,AGENTIO_HOME:home+"/"+side,AGENTIO_PASSPHRASE:passphrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
let activeHub:RemoteProfile|undefined,restricted=false;
async function run(client:string[],args:string[],side=client===rust?"rust":"bun",input=""){
  calls.length=0;
  const child=Bun.spawn([...client,...args],{env:{...env(side),...(activeHub?clientEnv(activeHub,side,restricted):{})},stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  if(activeHub)for(const grant of [activeHub.token,activeHub.restricted])assert(!(out+err).includes(grant));
  assert(!out.includes(token)&&!err.includes(token),"pager URL exposed");
  return {code,out,err,calls:calls.splice(0)};
}
for(const side of ["rust","bun"])assert.equal((await run(rust,["vault","init","--no-migrate"],side)).code,0);
async function compare(args:string[],scenario="",ok=true,input=""){
  mode=scenario;
  const cmd=["pagerio",...args];
  const expected=await run(bun,cmd,"bun",input),actual=await run(rust,cmd,"rust",input);
  assert.deepEqual(actual,expected,cmd.join(" ").replaceAll(token,"***")+" "+scenario);
  assert.equal(expected.code===0,ok,JSON.stringify(expected));
  if(scenario.startsWith("receipt-")||scenario.startsWith("units"))assert.equal(actual.calls.length,1);
  if(scenario.startsWith("length-")||scenario.startsWith("chunked-")){
    assert.equal(actual.calls.length,1,"a single probe or delivery must not be replayed");
    assert(!actual.out.includes("partial")&&!actual.err.includes("partial"));
  }
  if(activeHub){
    if(restricted||args.includes("reader")){
      assert.match(actual.err+actual.out,/read-only/);
      assert.equal(actual.calls.length,0);
    }else{
      assert.equal(actual.calls.length,1);
      assert.equal(actual.calls[0][4],"once");
    }
  }
  if(args[0]==="profile")assert(actual.calls.every(c=>c[5]==="{"));
  count++;
}
for(const arg of ["--title","--link","--details","--group","--idempotency-key"])await compare(["send",arg," "],"",false);
await compare(["send"," "],"",false);
const setup=["profile","add","--url"],main=["--profile","phone"];
await compare([...setup," "+base+" ",...main]);
for(const flags of [[],["--json"]]){
  await compare(["send","test",...main,...flags],"units");
  await compare(["send","test",...main,...flags],"unitsError",false);
  for(const size of ["large","deep"]){
    if(!flags.length||size==="large")await compare(["send","test",...main,...flags],"receipt-"+size);
    await compare(["send","test",...main,...flags],"receipt-"+size+"-error",false);
    await compare(["send","test",...main,...flags],"receipt-"+size+"-bad",false);
  }
}
for(const key of ["écho","a\tb","a\u0080b","a\u00ffb"]){
  await compare(["send","test",...main,"--idempotency-key",key]);
}
for(const key of ["🚀","一","a\nb","a\rb","a\u0100b","a\u2028b"])
  await compare(["send","test",...main,"--idempotency-key",key],"",false);
await compare(["send","test",...main,"--idempotency-key","café"],"redirect:307");
for(const scenario of ["deep","deepError"])
  await compare(["send","test",...main,"--json"],scenario,scenario==="deep");
for(const scenario of ["overflow","overflowError"])
  await compare(["send","test",...main,"--json"],scenario,scenario==="overflow");
const interrupted=await interruptedProvider(async req=>{
  const raw=await req.text(),key=req.headers.get("idempotency-key");
  calls.push([req.method,"/p/[token]",req.headers.get("content-type"),req.headers.get("accept"),key,raw]);
  const [framing,code]=mode.split("-");
  const status=Number(code);
  const data=status===200?{id:"one",view_url:"local"}:{error:{message:"partial "+token}};
  return {status,data,chunked:framing==="chunked"};
});
const destination=interrupted.origin+"/p/"+token;
for(const framing of ["length","chunked"]){
  const profile=["--profile",framing];
  await compare([...setup,destination,...profile],framing+"-400");
  for(const status of [200,400,404,429,503]){
    await compare(["send","test",...profile,"--idempotency-key","café","--json"],framing+"-"+status,false);
    await compare(["send","test",...profile],framing+"-"+status,false);
  }
}
interrupted.stop();
await compare([...setup,base+"?#","--profile","reader","--read-only"]);
const beforeHubs=count;
await profileDaemons(env,["pagerio/phone","pagerio/reader"],async daemon=>{
  activeHub=daemon;
  for(const [profile,limited] of [["phone",false],["phone",true],["reader",false]] as const){
    restricted=limited;
    const writable=profile==="phone"&&!limited;
    const args=["send","Update","--title","CI","--details","Build complete","--group","team","--idempotency-key","once","--profile",profile];
    for(const flags of [[],["--json"]])await compare([...args,...flags],"",writable);
    if(writable)for(const mode of ["429","500"])await compare([...args,"--json"],mode,false);
  }
  activeHub=undefined;
});
console.log("Matched",count-beforeHubs,"Pagerio comparisons through both daemons");
for(const url of ["","invalid",base+"/",base+"a",base.slice(0,-1),base+"?x=3",base+"#fragment",base.replace("//","//user:password@"),
  "http://example.org/p/"+token,"https://example.org/p/aaaaa_bbb12!4567","http://127.0.0.1:1/p/"+token])
  await compare([...setup,url,"--profile","bad"],"",false);
for(const scenario of ["404","429","500","accepted"])await compare([...setup,base,"--profile","bad"],scenario,false);
for(const input of ["","\n","invalid\n","x".repeat(270)+"\n",base+"\n"])await compare(["profile","add","--profile","piped"],"",!input||input.startsWith(base),input);
for(const status of [307,308])await compare([...setup,base,"--profile","hop"+status],"redirect:"+status);
for(const status of [301,302,303,307,308]){
  await compare(["send","test",...main,"--idempotency-key","once"],"redirect:"+status);
}
await compare(["send","\ufeffhello\ufeff",...main,"--title","\ufefftitle\ufeff","--json"],"bom");
await compare(["send","test",...main],"bad-byte",false);
await compare(["send","test","--json",...main],"numbers");
await compare(["send","hello",...main,"-tTitle","-gTeam","-lhttps://example.org","--json"]);
await compare(["send","hello",...main,"-t","-yh","-g--json"]);
await compare(["send","\ufeff",...main],"",false);
for(const json of [[],["--json"]]){
  await compare(["send",...main,...json]);
  await compare(["send"," Hello ",...main,...json,"-t"," Title ","--details"," **Body** ","-l"," https://example.org ","-g"," CI ","--idempotency-key"," once "]);
  await compare(["send","blocked","--profile","reader",...json],"",false);
  for(const scenario of ["400","413","404","429","500","missing","invalid","plain","empty","rate"])
    await compare(["send","test",...main,...json],scenario,false);
}
// Previously imported vaults can use a relay instead of a dashboard URL.
const relay=server.url.origin+"/legacy/pages/"+token;
for(const side of ["rust","bun"]){
  const path=home+"/"+side+"/vault.enc";
  const vault=JSON.parse(await decryptVault(await Bun.file(path).text(),passphrase));
  const queryRelay={url:server.url.origin+"/legacy/send?key="+token+"#local"};
  const userInfo={url:relay.replace("//","//user:password@")};
  for(const [name,creds] of Object.entries({relay:{url:relay},absent:{},badUrl:{url:"invalid"},readRelay:{url:relay},queryRelay,userInfo})){
    vault.config.profiles.pagerio.push({name,readOnly:name==="readRelay"});
    vault.credentials.pagerio[name]=creds;
  }
  writeFileSync(path,await encryptVault(JSON.stringify(vault),passphrase));
}
await compare([...setup,relay,"--profile","newRelay"],"",false);
await compare(["send","test","--profile","relay","--idempotency-key","relay-1","--json"]);
await compare(["send","test","--profile","relay"],"relay-error",false);
for(const profile of ["readRelay","badUrl","absent"])await compare(["send","test","--profile",profile],"",false);
mode="relay-error";
const rejected=await run(rust,["pagerio","send","test","--profile","queryRelay"]);
assert.equal(rejected.code,1);
assert.equal(rejected.calls.length,1);
assert(rejected.err.includes("refused [pager url] or [token]"));
const blocked=await run(rust,["pagerio","send","test","--profile","userInfo"]);
assert.equal(blocked.code,1);
assert.equal(blocked.calls.length,0);
console.log("Matched "+count+" Pocket Pager CLI cases including redaction, validation probes and request bodies");

// Run a fresh daemon for each startup outcome. It must still serve requests
// while locked and must never print the stored target or the pager's error.
const file=home+"/rust/passkeys.json";
let hubUrl="",expectedPath="/p/[token]";
async function boot(expected:string,action?:(api:Function,origin:string)=>Promise<void>){
  calls.length=0;
  const proc=spawn(rust[0],["daemon","start","--host","127.0.0.1","--port","0","--json"],{
    env:{...env("rust"),AGENTIO_PASSPHRASE:expected==="unlocked"?passphrase:""}});
  const exit=once(proc,"exit"),lines=createInterface({input:proc.stdout});
  let log="";
  proc.stderr.on("data",chunk=>log+=chunk);
  const timer=setTimeout(()=>proc.kill("SIGKILL"),12000);
  try{
    const listening=JSON.parse((await once(lines,"line"))[0]);
    assert.equal(listening.locked,expected!=="unlocked");
    const origin=listening.url.replace("127.0.0.1","localhost");
    let cookie="";
    async function api(path:string,method="GET",body?:unknown,status=200){
      const res=await fetch(listening.url+"/ui/api/"+path,{method,headers:{cookie,host:new URL(origin).host,"content-type":"application/json"},
        body:body?JSON.stringify(body):undefined});
      const raw=await res.text();
      assert(!raw.includes(token),"target in UI response");
      assert.equal(res.status,status,path+" "+raw);
      if(res.headers.has("set-cookie"))cookie=res.headers.get("set-cookie")!.split(";")[0];
      return raw?JSON.parse(raw):null;
    }
    for(let i=0;i<200&&!log.includes("boot-page outcome=");i++)await Bun.sleep(20);
    const outcomes=log.split("\n").filter(l=>l.includes(" boot-page ")).map(l=>l.split("boot-page outcome=")[1]);
    assert.deepEqual(outcomes,[expected]);
    assert.equal((await api("session")).locked,expected!=="unlocked");
    if(expected==="sent"||expected.startsWith("failed reason=pager")){
      assert.equal(calls.length,1);
      assert.equal(calls[0][1],expectedPath);
      assert.deepEqual(JSON.parse(calls[0][5]),{title:"agentio hub restarted",message:"Tap to unlock the vault.",url:hubUrl+"/ui"});
    }else assert.equal(calls.length,0);
    if(action)await action(api,origin);
  }finally{
    proc.kill();
    await exit;
    lines.close();
    clearTimeout(timer);
    assert(!log.includes(token)&&!log.includes(server.url.host)&&!log.includes("rejected "),"secret or error detail in daemon logs");
  }
}
mode="";
await boot("no-target",async(api,origin)=>{
  await api("passkeys/notify","PUT",{profile:"phone"},401);
  await api("unlock","POST",{passphrase});
  await api("passkeys/notify/test","POST",{},404);
  await api("passkeys/notify","PUT",{profile:"phone"},204);
  hubUrl=origin;
  for(const profile of ["ghost",""])await api("passkeys/notify","PUT",{profile},404);
  for(const body of [{},{profile:3},{profile:["phone"]}])await api("passkeys/notify","PUT",body,400);
  assert.deepEqual((await api("passkeys")).notify,{profile:"phone"});
  assert.equal(statSync(file).mode&0o777,0o600);
  assert.deepEqual((await Bun.file(file).json()).notify,{profile:"phone",url:base,hubUrl});
  await api("passkeys/notify/test","POST",{},204);
  assert.equal(calls.length,1);
  assert.deepEqual(JSON.parse(calls[0][5]),{title:"agentio test",message:"Pages like this arrive when the hub restarts locked.",url:origin+"/ui"});
  mode="404";
  await api("passkeys/notify/test","POST",{},404);
});
const saved=await Bun.file(file).json();
mode="";
await boot("unlocked");
await boot("sent");
for(mode of ["units","receipt-deep","receipt-large"])await boot("sent");
mode="receipt-deep-bad";
await boot("failed reason=pager code=API_ERROR");
mode="";
expectedPath="/legacy/pages/[token]";
writeFileSync(file,JSON.stringify({...saved,notify:{...saved.notify,url:relay}}));
await boot("sent",async api=>{
  await api("unlock","POST",{passphrase});
  await api("passkeys/notify/test","POST",{},204);
  assert.equal(calls.length,2);
  assert.equal(calls[1][1],expectedPath);
  await api("passkeys/notify","PUT",{profile:"relay"},400);
});
expectedPath="/p/[token]";
writeFileSync(file,JSON.stringify(saved));
mode="500";
await boot("failed reason=pager code=API_ERROR");
mode="404";
await boot("failed reason=pager code=NOT_FOUND");
for(const [url,expected] of [["invalid","failed reason=store"],["http://127.0.0.1:1/p/"+token,"failed reason=network code=NETWORK_ERROR"]]){
  writeFileSync(file,JSON.stringify({...saved,notify:{...saved.notify,url}}));
  await boot(expected);
}
writeFileSync(file,"broken");
await boot("failed reason=store code=CONFIG_ERROR");
writeFileSync(file,JSON.stringify(saved));
mode="";
await boot("sent",async api=>{
  await api("unlock","POST",{passphrase});
  await api("passkeys/notify","PUT",{profile:null},204);
  assert.equal((await api("passkeys")).notify,null);
});
await boot("no-target");
server.stop(true);
console.log("Hub notification setup, locked and unlocked starts, failure logging and clearing passed");
