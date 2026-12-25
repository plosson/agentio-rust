import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/plugin-hooks-"),file=home+"/fixture.ts",phrase="synthetic hook fixture";
const cli=["./target/release/agentio"],reference=["bun","../src/index.ts"];
writeFileSync(file,`
import {appendFileSync} from "node:fs";
const trace=label=>appendFileSync(process.env.HOME+"/trace",label+"\\n");
trace("import");
let step=0;
function event(label){
  trace(label);
  console.log("step",++step,label);
  process.stdout.write('{"result":"ordinary output"}\\n');
}
const payload="λ🚀".repeat(90000);
export default {apiVersion:1,id:"hooks",displayName:"Hooks",description:"Hooks fixture",
 profile:{
   async setup(options,ctx){
     event("setup");
     const label=await ctx.prompt("Label:");
     ctx.log("received");
     return {credentials:{label,payload,old:true},suggestedProfileName:"demo"};
   },
   async reauthenticate(c,name,ctx){
     event("renew");
     const label=await ctx.ask({kind:"text",label:"Replacement"});
     return {...c,label,old:true};
   },
   async validate({credentials}){
     event("validate");
     return {valid:!credentials.old,info:credentials.label};
   },
   refresh:{
     secretFields:["payload"],applies(c){trace("applies");return true},
     isStale(c){trace("stale");return c.old},
     async run(c){event("refresh");return {...c,old:false}}
   }
 },
 commands:[{path:"show",description:"Inspect",examples:["agentio hooks show"],
   async run(_,ctx){event("show");return {label:ctx.credentials.label,size:ctx.credentials.payload.length,step}}}]
};
`);
let count=0;
async function exercise(binary:string[],root:string){
  const env={...process.env,HOME:root,AGENTIO_HOME:root,AGENTIO_PASSPHRASE:phrase,AGENTIO_PLUGIN_PATHS:file,
    AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  assert.equal(Bun.spawnSync([...cli,"vault","init","--no-migrate"],{env}).exitCode,0);
  const output=[];
  for(const [args,input] of [
    [["hooks","profile","add"],"initial\n"],
    [["hooks","show","--json"],""],
    [["profile","reauth","hooks","demo"],"renewed\n"],
    [["status","--json"],""],
    [["hooks","show"],""],
    [["status"],""]
  ] as const){
    writeFileSync(root+"/trace","");
    const child=Bun.spawnSync([...binary,...args],{env,stdin:input?Buffer.from(input):"ignore",timeout:14000});
    const out=child.stdout.toString().replaceAll(root,"HOME"),err=child.stderr.toString().replaceAll(root,"HOME");
    assert.equal(child.exitCode,0,args.join(" ")+" "+err.slice(0,200));
    assert(!out.includes("λ🚀")&&!err.includes("λ🚀"));
    const trace=readFileSync(root+"/trace","utf8");
    assert.equal(trace.split("import\n").length,2,trace);
    const vault=JSON.parse(await decryptVault(readFileSync(root+"/vault.enc","utf8"),phrase));
    const {payload,label,old}=vault.credentials.hooks.demo;
    assert(payload==="λ🚀".repeat(90000));
    output.push({out,err,trace,label,old});
  }
  return output;
}
try{
  const expected=await exercise(reference,home+"/bun"),actual=await exercise(cli,home+"/rust");
  assert.match(expected[1].trace,/refresh\nshow/);
  assert.match(expected[3].trace,/refresh\nvalidate/);
  for(const [i,result] of expected.entries()){assert.deepEqual(actual[i],result);count++}
  console.log(count+" plugin hook output, module state and large credential comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
