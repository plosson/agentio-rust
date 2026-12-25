import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/plugin-io-"),file=home+"/fixture.ts";
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PLUGIN_PATHS:file,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:"temporary plugin io fixture"};
writeFileSync(file,`
const commands=["shape","text","jsoninput","silent","empty","nullvalue","complex","numbers","formatted","bigint","emit","log","large","failure"].map(path=>({
 path,description:"Output fixture",examples:["agentio example "+path],
 arguments:[{name:"optional",description:"Optional argument"}],
 input:path==="jsoninput"?"json":path==="text"?"text":"none",
 async run(input,ctx){
   switch(path){
    case "shape":return {fields:Object.keys(input),args:Object.keys(input.args),hasStdin:Object.hasOwn(input,"stdin")};
    case "text":case "jsoninput":return {stdin:input.stdin,negative:Object.is(input.stdin,-0),finite:Number.isFinite(input.stdin)};
    case "silent":return;
    case "empty":return "";
    case "nullvalue":return null;
    case "complex":return {when:new Date(0),absent:undefined,nested:[null,undefined,NaN]};
    case "numbers":return [1e-7,1e-6,1e18,1e21,0.00001234,-0,NaN,Infinity];
    case "formatted":return 12;
    case "bigint":return 12n;
    case "emit":process.stdout.write('{"result":{"raw":"ordinary output"}}\\n');process.stdout.write("progress ");return "done";
    case "log":console.log("standard");ctx.log("diagnostic");return "done";
    case "large":return "x".repeat(256*1024);
    case "failure":console.log("before");ctx.fail("INVALID_PARAMS","Failed","Retry");
   }
 },
 ...(path==="formatted"?{format:v=>"result "+v}:{})
}));
export default {apiVersion:1,id:"example",displayName:"Example",description:"IO fixture",commands};
`);
let count=0,failures=0;
function check(args:string[],stdin?:string|Buffer){
 function run(binary:string[]){
   const child=Bun.spawnSync([...binary,"example",...args],{env,stdin:stdin?Buffer.from(stdin):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
   assert.notEqual(child.exitCode,null);
   return [child.exitCode,child.stdout.toString(),child.stderr.toString()];
 }
 const b=run(["bun","../src/index.ts"]),r=run(["./target/release/agentio"]);
 if(!["bigint","failure","jsoninput"].includes(args[0]))assert.equal(b[0],0,String(b[2]));
 if(args[0]==="large")assert(b[1].length>=256*1024);
 if(args[0]==="emit")assert(String(b[1]).includes("progress "));
 if(args[0]==="failure")assert(String(b[2]).includes("INVALID_PARAMS"));
 count++;
 if(JSON.stringify(b)!==JSON.stringify(r)){
   const brief=(v:any[])=>[v[0],v[1].length,v[1].slice(0,115),v[2].slice(0,120)];
   failures++;console.error(count,args.join(" "),JSON.stringify(brief(b)),JSON.stringify(brief(r)));
 }
}
try{
 assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
 for(const name of ["shape","silent","empty","nullvalue","complex","numbers","formatted","bigint","emit","log","large","failure"])
   for(const flags of [[],["--json"]])check([name,...flags]);
 check(["shape","supplied"]);
 check(["text"],"y".repeat(256*1024));
 for(const raw of ["  test  ","  ","\ufeff leading","\u0085text\u0085",Buffer.from([0x61,0xff,0x62])])check(["text"],raw);
 for(const raw of ["-0","1e9999","1e-7","\ufeff{\"x\":1}",'"\\ud800"',"[1,]",'{"foo":}',"1e","undefined","[","{x:1}"])check(["jsoninput"],raw);
 assert.equal(failures,0);
 console.log(count+" plugin input, output and error comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
