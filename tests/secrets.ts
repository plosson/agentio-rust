import {encryptVault,decryptVault} from "../../src/vault/crypto";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,writeFileSync,rmSync,readFileSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/secrets-"),binary="./target/release/agentio",file=home+"/input.env";
const envs=["bun","rust"].map(kind=>{
 const env={...process.env,HOME:home,AGENTIO_HOME:home+"/"+kind,AGENTIO_PASSPHRASE:"synthetic secrets passphrase",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",SHARED:"parent",OTHER:"inherited"};
 const init=Bun.spawnSync([binary,"vault","init","--no-migrate"],{env});
 assert.equal(init.exitCode,0,init.stderr.toString());
 return env;
});
const initial={B:"fixture-value",A:"aa"};
let calls:any[]=[],mode="",remote=false,count=0,failures=0;
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const path=new URL(req.url).pathname,method=req.method;
 const body=method==="PUT"?await req.json():null;
 calls.push([method,path,body,Object.keys(body?.credentials?.values??{}),req.headers.get("authorization")==="Bearer "+token,req.headers.get("x-agentio-command")]);
 const json=Response.json;
 if(path==="/v1/profiles")return json({profiles:[{service:"secrets",name:"app",readOnly:mode==="reader"}],canManageProfiles:true,services:[]});
 if(path==="/v1/profiles/secrets/app/credentials"){
   if(mode==="missing")return json({code:"NOT_FOUND",error:"No credentials stored for secrets/app"},{status:404});
   if(mode==="denied")return json({code:"PERMISSION_DENIED",error:"Not allowed",suggestion:"ask owner"},{status:403});
   return json({credentials:{values:initial,stale:"discard"},readOnly:mode==="reader"});
 }
 if(method==="PUT"&&path==="/v1/profiles/secrets/app"){
   if(mode==="put-error")return json({code:"PERMISSION_DENIED",error:"Denied"},{status:403});
   return json({ok:true});
 }
 return new Response("unexpected path",{status:404});
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:server.url.origin,kid:"fixture"})).toString("base64url")+".synthetic";
async function run(args:string[],rust:boolean,input:string){
 calls=[];
 const env={...envs[Number(rust)],AGENTIO_TOKEN:remote?token:""};
 const child=Bun.spawn([...(rust?[binary]:["bun","../src/index.ts"]),"secrets",...args],{env,stdin:input?new Blob([input]):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
 const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 assert(status!==null&&!err.includes("fixture-value")&&!err.includes(token)&&!out.includes(token));
 return {status,out,err,calls};
}
async function check(args:string[],status=0,input="",scenario=""){
 mode=scenario;
 const before=readFileSync(envs[1].AGENTIO_HOME+"/vault.enc");
 const expected=await run(args,false,input),actual=await run(args,true,input);
 try{
   assert.deepEqual(actual,expected);
   assert.equal(status===0,expected.status===0,expected.err);
   if(status>1)assert.equal(actual.status,status);
   assert(actual.calls.every(c=>c[4]));
   if(remote||status!==0)assert(before.equals(readFileSync(envs[1].AGENTIO_HOME+"/vault.enc")),"unexpected local vault change");
 }catch(e){failures++;console.error(args.slice(0,2).join(" "),scenario,remote,(e as Error).message.slice(0,900))}
 count++;
}
await check(["set","1bad","fixture-value"],1);
await check(["exec"],1);
await check(["list"],1);
await check(["profile","add"]);
await check(["list"]);
await check(["list","--json"]);
await check(["get","EMPTY"],1);
await check(["unset","EMPTY"],1);
for(const key of ["","A=B","A B","bad-name","é","99"])await check(["set",key,"fixture-value"],1);
for(const value of ["","\n","\r\n"])await check(["set","EMPTY"],1,value);
for(const value of ["line1\r\nline2\r\n","\n\n","  padded  ","end\r"]){
 await check(["set","MULTI"],0,value);
 await check(["get","MULTI"]);
}
for(const key of ["__proto__","constructor","toString","_2","Z9","SHARED"])await check(["set",key,"fixture-value"]);
for(const value of ["--profile","--help","-h","--not-a-flag"])await check(["set","DASH","--",value]);
for(const value of ["--profile","--help","-h","--","two words"]){
 await check(["--","set","DASH",value]);
 await check(["--","get","DASH"]);
 assert.equal((await run(["get","DASH"],true,"")).out,value);
}
await check(["profile remove","--profile","default"],1);
await check(["set","EMPTY",""]);
await check(["get","EMPTY"]);
await check(["get","DASH"]);
await check(["get","ABSENT"],1);
for(const flags of [[],["--json"],["--reveal"],["--reveal","--json"]])await check(["list",...flags]);
await check(["unset","Z9"]);
await check(["unset","Z9"],1);
const valid='\ufeffexport\tM=1\r\n# skip\nexport X=  # empty\nX=value # comment\nM=last\nQ="line\\nnext\\t" # ok\nE=\' x # y\'\nSHARED=a=b#c\n';
for(const text of [valid,"","GOOD=1\nBROKEN","GOOD=1\nBAD-NAME=fixture-value","A='unclosed","B=\"missing","A='b'#comment","A=\"x\" after"]){
 writeFileSync(file,text);
 await check(["import",file],text===valid||!text?0:1);
}
// A line break embedded in a quoted value's trailing comment is not
// part of that comment. Reject the file before writing even its first key.
for(const separator of ["\r","\u2028","\u2029"]){
 writeFileSync(file,'FIRST=fixture-value\nSECOND="quoted" # comment'+separator+'THIRD=fixture-value');
 await check(["import",file],1);
}
await check(["import",home],1);
await check(["import",home+"/missing"],1);
await check(["list","--reveal","--json"]);
const exec=["exec","--"];
await check(exec,1);
await check([...exec,"printenv","__proto__","SHARED","MULTI","OTHER"]);
await check([...exec,"sh","-c",'printf "%s|" "$@"',"sh","--profile","x","--help"]);
await check([...exec,"cat"],0,"pipeline input\n");
await check([...exec,"sh","-c","echo warning >&2; exit 7"],7);
await check([...exec,"sh","-c","kill -TERM $$"],143);
for(const cmd of ["missing-fixture-executable",home+"/absent",file])await check([...exec,cmd],1);
// Saving a map keeps insertion order. Sorting applies only to the listing.
async function storedNames(index:number){
 const env=envs[index];
 const data=JSON.parse(await decryptVault(readFileSync(env.AGENTIO_HOME+"/vault.enc","utf8"),env.AGENTIO_PASSPHRASE));
 return Object.keys(data.credentials.secrets.default.values);
}
const order=await storedNames(0);
if(JSON.stringify(order)!==JSON.stringify(await storedNames(1))){failures++;console.error("Stored names changed order")}
for(const text of ['export\ufeffLABEL=ok','LABEL\ufeff=ok','VALUE=\ufeff"quoted"\ufeff# comment','TRIM=text\ufeff# comment','NEL=a\u0085#keep']){
 writeFileSync(file,text);
 await check(["import",file]);
}
await check(["list","--json","--reveal"]);
for(const env of envs){
 const path=env.AGENTIO_HOME+"/vault.enc";
 const data=JSON.parse(await decryptVault(readFileSync(path,"utf8"),env.AGENTIO_PASSPHRASE));
 data.config.profiles.secrets.push("bad/name","absent","legacy");
 Object.assign(data.credentials.secrets,{
   "bad/name":{values:{A:"sample"}},absent:false,
   legacy:{values:{"\uE000":"one","😀":"two","10":"ten","2":"two",skip:42}}
 });
 writeFileSync(path,await encryptVault(JSON.stringify(data),env.AGENTIO_PASSPHRASE));
}
for(const op of [["list"],["get","A"],["set","A","ok"]])await check([...op,"--profile","absent"],1);
await check(["set","A","ok","--profile","bad/name"],1);
for(const op of [["list"],["list","--json"],["list","--reveal","--json"],["get","NONE"]])
 await check([...op,"--profile","legacy"],op[0]==="get"?1:0);
for(const name of ["bad/name","absent","legacy"])await check(["profile","remove","--profile",name]);
await check(["profile","update","--profile","default","--read-only"]);
for(const args of [["set","X"],["unset","M"],["import","absent"]])await check(args,1);
await check([...exec,"printenv","M"]);
await check(["profile","add"]);
await check(["list","--json"],1);
await check(["get","M","--profile","default-2"],1);
await check(["profile","list"]);
await check(["profile","rename","--profile","default-2","--to","other"]);
await check(["profile","remove","--profile","other"]);
remote=true;
writeFileSync(file,valid);
for(const args of [["set","A","new"],["set","C","abc"],["unset","B"],["import",file],["list","--json"],["get","B"],[...exec,"printenv","B"]]){
 await check(args);
 await check(args,["set","unset","import"].includes(args[0])?1:0,"","reader");
}
for(const args of [["set","bad-key","x"],["set","A"],["import",home],["unset","C"],["get","M"],["exec"]])await check(args,1);
for(const scenario of ["missing","denied","put-error"])await check(["set","A","new"],1,"",scenario);
server.stop(true);
remote=false;
assert.equal((await run(["profile","update","--no-read-only","--profile","default"],true,"")).status,0);
async function prompt(change:string[],reject:boolean){
 const child=Bun.spawn(["script","-qec",binary+" secrets set HIDDEN --profile default","/dev/null"],{
   env:envs[1],stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:15000
 });
 const stream=child.stdout.getReader();
 let output="";
 while(!output.includes("Value for HIDDEN: ")){
   const {done,value}=await stream.read();
   assert(!done,output);
   output+=Buffer.from(value).toString();
 }
 const other=await run(change,true,"");
 assert.equal(other.status,0,other.err);
 child.stdin.write(reject?"fixture-hidden-2\n":"  fixture-hidden  \n");
 await child.stdin.flush();
 while(true){
   const {done,value}=await stream.read();
   if(done)break;
   output+=Buffer.from(value).toString();
 }
 assert.equal((await child.exited)===0,!reject,output);
 assert(!output.includes("fixture-hidden"));
 assert.equal((await run(["get","HIDDEN"],true,"")).out,"  fixture-hidden  ");
 assert.equal((await run(["get","OTHER"],true,"")).out,"updated");
}
await prompt(["set","OTHER","updated"],false);
await prompt(["profile","update","--profile","default","--read-only"],true);
rmSync(home,{recursive:true,force:true});
assert.equal(failures,0);
console.log("Matched "+count+" local and remote secrets CLI cases");
