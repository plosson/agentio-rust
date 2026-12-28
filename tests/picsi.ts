import {profileDaemons,clientEnv,type RemoteProfile} from "./profile-daemons";
import {nestedMetadata} from "./nested-json";
import {relative} from "node:path";
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,rmSync,readFileSync,symlinkSync,truncateSync,readdirSync,statSync} from "node:fs";
import {https,listener,providerCli} from "./provider-https";
const home=mkdtempSync("/tmp/picsi-"),out=home+"/out.png",source=home+"/Source.JPEG",target=home+"/target.webp";
const token="synthetic-picsi-session",ticket="synthetic-slot+/=";
const bytes=Buffer.from([1,0,254,1,55]);
// Synthetic bytes only. The 30 MiB input limit does not apply to a result.
const largeSize=64*1024*1024+53,inlineSize=2*1024*1024+2;
function resultBytes(size:number){
 const data=Buffer.alloc(size,0xb7);
 for(let i=0;i<size;i+=8191)data[i]=i%251;
 data[size-1]=0x42;
 return data;
}
writeFileSync(source,bytes);
writeFileSync(target,"target fixture");
writeFileSync(home+"/empty.png","");
writeFileSync(home+"/big.png","");
truncateSync(home+"/big.png",30*1024*1024+1);
symlinkSync(home+"/missing",home+"/link.jpg");
const account={uid:123,name:"Pat",email:"pat@example.test",role:"Pro",creditsAll:"410",creditsRemain:" 220 ",token};
const calls:any[]=[];
let mode="",count=0,failures=0,start=0;
async function respond(req:Request):Promise<Response>{
 const path=new URL(req.url).pathname;
 if(path.startsWith("/files/")){
   assert.equal(req.headers.get("uk"),null);
   assert.equal(req.headers.get("authorization"),null);
   calls.push([path,req.method]);
   if(mode==="chain"&&calls.length<27)return Response.redirect(server.url.origin+"/files/hop"+calls.length,307);
   if(mode==="redirect"&&path!=="/files/final")return Response.redirect(server.url.origin+"/files/final",302);
   if(mode==="large"||mode==="compressed"){
     const data=resultBytes(largeSize);
     return mode==="large"?new Response(data,{headers:{"Content-Type":"image/webp"}}):
       new Response(Bun.gzipSync(data),{headers:{"Content-Type":"image/jpeg","Content-Encoding":"gzip"}});
   }
   if(mode.startsWith("broken-result-")&&mode.endsWith("-large"))return new Response(resultBytes(2*1024*1024),{headers:{"Content-Type":"image/png"}});
   if(mode==="image-parameter")return new Response(bytes,{headers:{"Content-Type":'image/png; name="café.png"'}});
   if(mode==="gone")return new Response("denied",{status:404});
   if(mode==="race-download")writeFileSync(out,"existing");
   return new Response(mode==="empty"?new Uint8Array():bytes,{headers:{"Content-Type":mode==="html"?"text/html":"IMAGE/PNG; charset=binary"}});
 }
 assert.equal(req.headers.get("uk"),mode==="literal"?"true":token);
 const fail=(status:number,code:number,message?:string)=>Response.json({code,message},{status});
 if(path==="/user/info"){
   calls.push([path,req.method]);
   if(mode==="empty")return new Response("");
   if(mode==="empty204")return new Response(null,{status:204});
   if(mode==="bom")return new Response("\ufeff"+JSON.stringify({code:0,data:account}));
   if(mode==="deep")return Response.json({code:0,data:{...account,extra:nestedMetadata}});
   if(mode==="radix")return Response.json({code:0,data:{uid:7,creditsAll:"0x10000000000000000",creditsRemain:"0b+1"}});
   if(mode==="numeric")return Response.json({code:0,data:{uid:1e-6,creditsRemain:1e-6,creditsAll:1e21}});
   if(mode==="invalid")return new Response("oops");
   if(mode==="malformed")return Response.json({code:"0"});
   if(mode==="anonymous")return Response.json({code:0,data:{}});
   if(mode==="expired")return fail(200,90401,"Rejected "+token);
   if(mode==="redirect")return Response.redirect(server.url.origin+"/files/forbidden",302);
   if(Number(mode))return fail(Number(mode),9);
   return Response.json({code:0,data:mode==="minimal"?{uid:"demo"}:mode==="unusual"?{uid:7,email:"",creditsRemain:"0x11",creditsAll:-2}:account});
 }
 if(path==="/api/morph/token"){
   const data=await req.json();
   if(data.count===1)start=data.time;
   assert.equal(start,data.time);
   assert(Math.abs(Date.now()-start)<30000);
   calls.push([path,req.method,req.headers.get("content-type"),data.count]);
   if(mode==="busy"&&data.count===1)return Response.json({code:9031});
   if(mode==="deep-ticket")return Response.json({code:0,data:{token:ticket,time:1,count:1,extra:nestedMetadata}});
   if(mode==="no-slot")return Response.json({code:0});
   if(mode==="slot-error")return fail(403,999,"No credits");
   if(mode==="no-ticket")return Response.json({code:0,data:false});
   const slot=mode==="decimal-ticket"?{token:ticket,time:1e-6,count:1e21}:
     mode==="space-ticket"?{token:ticket,time:"\ufeff",count:"01"}:{token:ticket,time:"00123",count:"02"};
   return Response.json({code:0,data:mode==="incomplete"?{token:ticket}:slot});
 }
 assert.equal(path,"/api/morph/image");
 const form=await req.formData(),parts:any[]=[];
 assert.equal(form.get("token"),ticket);
 assert(Math.abs(Date.now()-Number(form.get("d_te")))<30000);
 for(const [k,v] of form.entries()){
   if(k==="d_te"||k==="token")continue;
   parts.push([k,typeof v==="string"?v:[v.name,v.type,Buffer.from(await v.arrayBuffer()).toString("hex")]]);
 }
 calls.push([path,req.method,parts]);
 if(mode==="encoded-refusal")return fail(400,42,"rejected "+encodeURIComponent(ticket));
 if(mode==="refused")return fail(400,42,"rejected "+ticket+" "+token);
 if(mode==="submit-redirect")return Response.redirect(server.url.origin+"/files/forbidden",302);
 if(mode==="submit-busy")return Response.json({code:9031});
 if(mode==="race")writeFileSync(out,"existing");
 const outputs:Record<string,string>={inline:"data:image/png;base64,"+bytes.toString("base64"),invalid:"not an address",unsafe:"http://example.test/x",scheme:"data:text/plain;base64,QQ==",missing:""};
 const origin=https?"https://cdn.example.test":mode.startsWith("broken-")?broken.origin:server.url.origin;
 const output=mode==="embedded"?"data:image/png;base64,"+resultBytes(inlineSize).toString("base64"):
   mode.startsWith("base64:")?"data:image/png;base64,"+mode.slice(7):outputs[mode]??origin+"/files/result";
 return Response.json({code:0,data:{output,extra:mode==="deep-result"?nestedMetadata:undefined,userInfo:mode==="no-credits"?{creditsAll:9}:account}});
}
const server=Bun.serve({...listener,fetch:respond});
const broken=await interruptedProvider(async req=>{
 const data=await respond(req);
 const [,phase,framing]=mode.split("-");
 const complete=!new URL(req.url).pathname.endsWith("/"+phase);
 return {status:data.status,data,complete,chunked:!complete&&framing==="chunked"};
});
let remote:RemoteProfile|undefined,restricted=false;
const env=(rust:boolean)=>({...process.env,HOME:home,AGENTIO_HOME:home+(rust?"/rust":"/bun"),AGENTIO_PASSPHRASE:"synthetic picsi password",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_CHROME:home+"/absent-browser",PICSI_FIXTURE:https?undefined:mode.startsWith("broken-")?broken.origin:server.url.origin});
for(const rust of [false,true]){
 const init=Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:env(rust)});
 assert.equal(init.exitCode,0,init.stderr.toString());
}
async function run(args:string[],rust:boolean,input=""){
 calls.length=0;
 rmSync(out,{force:true});
 if(mode==="occupied")writeFileSync(out,"existing");
 const cmd=providerCli(rust,args,"picsi::comparison::fixture","picsi");
 const child=Bun.spawn(cmd,{env:{...env(rust),...(remote?clientEnv(remote,rust?"rust":"bun",restricted):{}),PICSI_CASE:https?undefined:JSON.stringify(args)},stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:20000});
 const [status,text,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 if(remote)for(const grant of [remote.token,remote.restricted])assert(!(text+err).includes(grant));
 const stdout=rust&&!https?text.split("BEGIN OUTPUT\n")[1]:text;
 assert(stdout!==undefined&&![token,ticket].some(s=>stdout.includes(s)||err.includes(s)),"credential exposed");
 assert(!readdirSync(home).some(p=>p.startsWith(".tmp")),"leaked temporary file");
 let saved=null;
 if(existsSync(out)){
   const content=readFileSync(out);
   const size=mode==="embedded"?inlineSize:mode==="large"||mode==="compressed"?largeSize:0;
   if(size)assert(content.equals(resultBytes(size)),"Result bytes differ");
   saved=[size?content.length:content.toString("hex"),statSync(out).mode&0o777];
 }
 return {status,stdout,err,calls:calls.slice(),saved};
}
const commands:string[]=require("../catalog.json").docs.commands.map(c=>c.command).filter(c=>c.startsWith("agentio picsi "));
const covered=new Set<string>();
async function compare(args:string[],scenario="",ok=true,profile="demo",input=""){
 mode=scenario;
 const cmd=["picsi",...args,...profile?["--profile",profile]:[]];
 const expected=await run(cmd,false,input),actual=await run(cmd,true,input);
 try{
   if(input){
     for(const result of [actual,expected]){
       assert(result.stdout.startsWith("? Picsi session token")&&result.stdout.includes("✔ Picsi session token"));
       if(input.trim())assert(!(result.stdout+result.err).includes(input.trim()));
     }
   }
   if(scenario.startsWith("broken-")){
     const phase=scenario.split("-")[1];
     assert.equal(expected.calls.length,phase==="result"?3:phase==="image"?2:1);
     assert.equal(expected.saved,null);
   }
   assert.deepEqual(actual,expected);
   assert.equal(expected.status===0,ok,expected.err);
   if(remote){
     if(!ok){
       assert.match(expected.err,/read-only/);
       assert.equal(expected.calls.length,0);
       assert.equal(expected.saved,null);
     }else if(args[0]==="swap"){
       assert(expected.saved);
       assert.equal(expected.calls.filter(c=>c[0]==="/api/morph/image").length,1);
     }else assert.deepEqual(expected.calls,[["/user/info","GET"]]);
   }
   if(ok)covered.add(commands.find(c=>("agentio "+cmd.join(" ")+" ").startsWith(c+" "))!);
   assert(actual.calls.filter(c=>c[0]==="/api/morph/image").length<=1);
 }catch(e){failures++;console.error(args.slice(0,2).join(" "),mode,profile,(e as Error).message.slice(0,1300))}
 count++;
}
const setup=["profile","add","--token",token];
if(!https)await compare(["profile","add"],"",false,"missing-browser");
await compare(setup,"deep",true,"nested");
await compare(["profile","remove"],"",true,"nested");
await compare(setup);
// A failed renewal must point back to the existing profile, even on a
// headless machine. Never suggest creating a second default profile.
if(!https){
 const args=["profile","reauth","picsi","demo"];
 const vault=env(true).AGENTIO_HOME+"/vault.enc",before=readFileSync(vault);
 const child=Bun.spawnSync([process.env.RUST_TEST_BIN!,"--exact","picsi::comparison::signin_cli","--ignored","--nocapture"],{
   env:{...env(true),PICSI_ARGS:JSON.stringify(args)},stdin:"ignore",timeout:6000});
 assert.notEqual(child.exitCode,0);
 assert.match(child.stderr.toString(),/profile reauth picsi 'demo' --no-browser/);
 assert(!child.stderr.toString().includes("profile add"));
 assert(before.equals(readFileSync(vault)));
}
const swap=["swap","--source",source,"--target",target,"-o",out];
for(const scenario of ["image-parameter","large","compressed","embedded"])await compare([...swap,"--json"],scenario);

await compare(["profile","add","--token","\ufeff"+token+"\ufeff"],"",true,"trimmed");
await compare(["profile","remove"],"",true,"trimmed");
// A disposable stand-in verifies the separate browser profile and its cleanup.
// It receives neither vault variables nor the token supplied on the CLI's stdin.
async function browser(fromPath=false){
 const script=home+"/browser",record=home+"/browser.args";
 writeFileSync(script,[
   "#!/bin/sh","set -eu","if env | grep -q '^AGENTIO_'; then exit 2; fi",
   'printf "%s\\n" "$@" > "$HOME/browser.tmp"',
   'mv "$HOME/browser.tmp" "$HOME/browser.args"',
   "exec sleep 12",
 ].join("\n"),{mode:0o700});
 rmSync(record,{force:true});
 if(fromPath)symlinkSync(script,home+"/chromium");
 const browserEnv=fromPath?{AGENTIO_CHROME:"",PATH:relative(process.cwd(),home)+":/bin:/usr/bin"}:{AGENTIO_CHROME:script};
 calls.length=0;
 const args=["picsi","profile","add","--profile","browser"];
 const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","picsi::comparison::fixture","--ignored","--nocapture"],{
   env:{...env(true),...browserEnv,PICSI_CASE:JSON.stringify(args)},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
 for(let i=0;i<200&&!existsSync(record)&&child.exitCode===null;i++)await Bun.sleep(25);
 assert(existsSync(record));
 const flags=readFileSync(record,"utf8").trim().split("\n");
 const profile=flags[0].replace(/^--user-data-dir=/,"");
 assert(profile.includes("/agentio-picsi-signin-")&&existsSync(profile));
 assert.equal(statSync(profile).mode&0o777,0o700);
 assert(flags.includes("https://www.picsi.ai/studio"));
 assert(!flags.some(f=>f.includes("remote-debugging")));
 child.stdin.write(token+"\n");
 child.stdin.end();
 const [status,stdout,stderr]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 assert.equal(status,0,stderr);
 assert(!stdout.includes(token)&&!stderr.includes(token));
 assert(!existsSync(profile));
 assert.deepEqual(calls,[["/user/info","GET"]]);
 assert.equal((await run(["picsi","profile","remove","--profile","browser"],true)).status,0);
}
if(!https){await browser();await browser(true);}

// Exiting the sign-in window must interrupt even a partially typed secret.
async function closeWindow(){
 const script=home+"/close",record=home+"/close.args";
 writeFileSync(script,`#!/bin/sh
printf "%s" "$1" > "$HOME/close.args"
sleep 0.3
`,{mode:0o700});
 calls.length=0;
 const args=["picsi","profile","add","--profile","cancelled"];
 const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","picsi::comparison::fixture","--ignored","--nocapture"],{
   env:{...env(true),AGENTIO_CHROME:script,PICSI_CASE:JSON.stringify(args)},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:6000});
 child.stdin.write(token);
 child.stdin.flush();
 const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 assert.equal(status,2);
 assert(!out.includes(token)&&!err.includes(token));
 assert(err.includes("The Picsi sign-in window was closed before sign-in completed"),err);
 const profile=readFileSync(record,"utf8").replace(/^--user-data-dir=/,"");
 assert(profile.includes("/agentio-picsi-signin-")&&!existsSync(profile));
 assert.deepEqual(calls,[]);
}
if(!https)await closeWindow();

// Verify terminal state in the same PTY after both success and Ctrl-C.
async function terminal(cancel:boolean){
 calls.length=0;
 const args=["picsi","profile","add","--profile","tty"];
 const command=[
   'before=$(stty -g)',
   '"$RUST_TEST_BIN" --exact picsi::comparison::fixture --ignored --nocapture',
   'code=$?',
   '[ "$(stty -g)" = "$before" ] || exit 99',
   'exit "$code"',
 ].join("; ");
 const child=Bun.spawn(["script","-qec",command,"/dev/null"],{
   env:{...env(true),AGENTIO_CHROME:home+"/browser",PICSI_CASE:JSON.stringify(args)},
   stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:10000});
 let transcript="",sent=false;
 for await(const part of child.stdout){
   transcript+=new TextDecoder().decode(part);
   if(!sent&&transcript.includes("? Picsi session token: ")){
     sent=true;
     // Split both a Unicode character and an arrow sequence across reads.
     const leaf=Buffer.from("🌿");
     child.stdin.write(token.slice(0,-1));
     child.stdin.write(leaf.subarray(0,2));
     await child.stdin.flush();
     await Bun.sleep(30);
     child.stdin.write(leaf.subarray(2));
     child.stdin.write(token.slice(-1)+"\x1b[");
     await child.stdin.flush();
     await Bun.sleep(30);
     child.stdin.write("D\x7f");
     if(cancel)child.stdin.write(leaf.subarray(0,2));
     child.stdin.write(cancel?"\x03":"\r");
     child.stdin.flush();
   }
 }
 assert(!transcript.includes(token.slice(0,-1)),"terminal echoed a secret");
 assert(sent);
 assert.equal(await child.exited,cancel?1:0,transcript.slice(-240));
 assert.deepEqual(calls,cancel?[]:[["/user/info","GET"]]);
 if(!cancel)assert.equal((await run(["picsi","profile","remove","--profile","tty"],true)).status,0);
}
if(!https){await terminal(true);await terminal(false);}
await compare(["profile","add","--token=true"],"literal",true,"literal");
await compare(["profile","remove"],"",true,"literal");

for(const flag of ["--token","--no-browser"]){
 const name=flag.slice(2);
 await compare(["profile","add",flag],"",true,name,token+"\n");
 await compare(["profile","remove"],"",true,name);
 await compare(["profile","add",flag],"",false,name,"  \n");
 await compare(["profile","add",flag],"",false,name,"bad value\n");
}
await compare([...setup,"--read-only"],"",true,"reader");
await compare(setup,"expired",false,"bad");
for(const v of [" ","abc def","abc\ndef","naïve","x".repeat(8193)])await compare(["profile","add","--token",v],"",false,"bad");
for(const flags of [[],["--json"]]){
 for(const mode of ["","minimal","unusual","bom","numeric","deep","radix"])await compare(["account",...flags],mode);
 for(const mode of ["empty","empty204","invalid","malformed","anonymous","expired","redirect","400","401","403","404","429","502"])await compare(["account",...flags],mode,false);
}
mode="encoded-refusal";
const denied=await run(["picsi",...swap,"--profile","demo","--json"],true);
assert.equal(denied.status,5);
assert.equal(JSON.parse(denied.stdout).message,"Picsi: rejected [redacted]");
assert.equal(denied.saved,null);
await compare(swap);
if(!https)for(const framing of ["length","chunked"]){
 await compare([...swap,"--json"],"broken-result-"+framing+"-large",false);
 for(const phase of ["info","token","image","result"]){
   await compare([...(phase==="info"?["account"]:swap),"--json"],"broken-"+phase+"-"+framing,false);
 }
}
broken.stop();
for(const scenario of ["deep-ticket","deep-result","chain","decimal-ticket","space-ticket","base64:QR==","base64:Qg","base64:QUJDA"])await compare([...swap,"--json"],scenario);
for(const scenario of ["no-ticket","base64:A","base64:A===","base64:AB_C","base64:QQ=Q"])await compare([...swap,"--json"],scenario,false);
await compare([...swap,"--output","\ufeff"],"",false,"absent");
await compare([...swap,"--json","--at"," 0.125,100 ","--no-dax","--no-optimize","--fix-hairline","--fix-eyes","--fix-ears","--retain-mouth","--fix-occlusion","--fix-jawline","--shapify","1e3"],"inline");
for(const mode of ["inline","redirect","no-credits"])await compare([...swap,"--json"],mode);
for(const mode of ["occupied","incomplete","no-slot","slot-error","refused","submit-redirect","submit-busy","missing","invalid","unsafe","scheme","html","gone","empty","race","race-download"])await compare(swap,mode,false);
for(const at of ["0x+1,2","bad","1,","-1,0","1,2,3","20,101","0,NaN"])await compare([...swap,"--at",at],"",false,"absent");
for(const n of ["0b+1","-1","1.5","bad","1001"])await compare([...swap,"--shapify",n],"",false);
for(const v of [" ",home+"/link.jpg",home+"/absent/result.jpg",source])await compare([...swap,"--output",v],"",false,"absent");
for(const v of ["absent.png","empty.png","big.png","wrong.gif"])await compare([...swap,"--source",home+"/"+v],"",false);
await compare(swap,"",false,"reader");
const local=count;
await profileDaemons(side=>env(side==="rust"),["picsi/demo","picsi/reader"],async hub=>{
 remote=hub;
 restricted=false;
 await compare(["account","--json"]);
 await compare(swap);
 await compare([...swap,"--json"],"inline");
 for(restricted of [false,true]){
   const profile=restricted?"demo":"reader";
   await compare(["account"],"",true,profile);
   await compare(swap,"",false,profile);
 }
 remote=undefined;
});
console.log("Matched",count-local,"Picsi comparisons through both daemons");
await compare(["profile","list"],"",true,"");
await compare(["profile","update","--description","Example"],"",true,"reader");
await compare(["profile","rename","--to","other"],"",true,"reader");
await compare(["profile","remove"],"",true,"other");
await compare(swap,"busy");
assert.equal(failures,0);
assert.deepEqual(commands.filter(c=>!covered.has(c)),[]);
server.stop(true);
console.log("Matched",count,"Picsi cases across",covered.size,"commands");
