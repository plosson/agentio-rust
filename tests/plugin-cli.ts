import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/external-"),dir=home+"/plugins",empty=home+"/empty";
mkdirSync(dir);mkdirSync(empty);
const binary="./target/release/agentio";
const base={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_PASSPHRASE:"Docker plugin tests only",AGENTIO_PLUGIN_PATHS:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const spec=`{apiVersion:1,id:"demo",displayName:"Example",description:"Demo operations",commands:[{
 path:"show",description:"Show stuff",examples:["agentio demo show foo"],
 arguments:[{name:"key",description:"The key",required:true},{name:"rest",description:"Extra",variadic:true}],
 options:[{flags:"-s, --size <n>",description:"Size",defaultValue:"10"},{flags:"--tag <name>",description:"Tag",repeatable:true},{flags:"--no-cache",description:"Skip cache"},{flags:"--style [type]",description:"Style"},{flags:"--ids <id...>",description:"Ids"}],
 input:"json",run(input,context){return {input,profile:context.profile,credentials:context.credentials}}
}]}`;
function save(file:string,value:string){writeFileSync(file,value);return file}
const file=save(dir+"/z.ts","export default "+spec);
const other=save(dir+"/a.mjs","export const plugin="+spec.replace('id:"demo"','id:"second"'));
save(dir+"/skip.d.ts","invalid");save(dir+"/skip.txt","invalid");mkdirSync(dir+"/nested");
const env={...base,AGENTIO_PLUGIN_PATHS:dir};
const profile=save(home+"/account.js",`export default {apiVersion:1,id:"account",displayName:"Accounts",description:"Account management",
 profile:{browserSignIn:true,addOptions:[{flags:"--label <value>",description:"Label"}],refresh:{secretFields:["private"],applies(){return process.env.TEST_STALE==="1"},isStale(){return true},run(){throw Error("denied write refreshed credentials")}},setup(){return {credentials:{label:"mock"},suggestedProfileName:"primary"}},validate(){return {valid:true}}},
 commands:[
 {path:"nested edit",description:"Update an item",examples:["agentio account nested edit"],access:"write",run(){return "done"}},
 {path:"info",description:"Inspect account",examples:["agentio account info"],input:"text",run(s,c){return {profile:c.profile,credentials:c.credentials,...s}}},
 {path:"failure",description:"Error code",examples:["agentio account failure NOT_FOUND"],arguments:[{name:"code",description:"Code",required:true}],run(s,c){c.fail(s.args.code,"failure","retry")}},
 {path:"nested    list",description:"Inspect nested values",examples:["agentio account nested list","agentio account nested list --enabled"],options:[
    {flags:"--enabled",description:"Enable",defaultValue:false},{flags:"--empty <value>",description:"Empty",defaultValue:""},{flags:"--count <n>",description:"Count",defaultValue:"1"}
 ],run(s){return s.options}},
 {path:"fail",description:"Error",examples:["agentio account fail"],run(s,c){c.fail("NOT_FOUND","missing","retry")}},
 {path:"unexpected",description:"Error",examples:["agentio account unexpected"],run(){throw Error("oops")}},
 {path:"format",description:"Format",examples:["agentio account format"],run(){return 123},format(v){return "value="+v}}
 ]}`);
const configured={...base,AGENTIO_PLUGIN_PATHS:profile};
let count=0,failures=0;
function run(args:string[],rust:boolean,context=base,input=""){
 const r=Bun.spawnSync([...(rust?[binary]:["bun","../src/index.ts"]),...args],{env:context,stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
 return {status:r.exitCode,out:r.stdout.toString(),err:r.stderr.toString()}
}
function check(args:string[],context=base,input=""){
 const b=run(args,false,context,input),r=run(args,true,context,input);count++;
 // The module importer is the embedded JS bridge in Rust and a source file in Bun.
 if(args.includes(home+"/missing.ts")){
  b.err=b.err.replace(" imported from /work/src/plugins/external-loader.ts"," imported from <host>");
  r.err=r.err.replace(" imported from /work/rust/[eval]"," imported from <host>");
 }
 if(JSON.stringify(r)!==JSON.stringify(b)){
  failures++;const i=[...b.out].findIndex((c,j)=>c!==r.out[j]);
  const summary=(v:any)=>[v.status,v.err.trim().slice(0,200),v.out.slice(Math.max(0,i-24),i+82)];
  console.error(count,args.join(" "),JSON.stringify(summary(b)),JSON.stringify(summary(r)));
 }
}
try{
 const verify=(...paths:string[])=>check(["plugin","verify",...paths]);
 verify();verify("--bad");verify(empty);verify(file);verify(dir);verify(file,other);verify(file,file);verify("  "+file+" ");verify(other+":"+file);
 verify(home+"/missing");verify(home+"/missing.ts");
 check(["plugin","verify",file],{...env,AGENTIO_SAFE_MODE:"1"});
 for(const bad of [
  "export const x=1","export default {}","throw Error('load failed')",
  ...[["apiVersion:1","apiVersion:2"],["apiVersion:1,",""],['id:"demo"','id:"Bad"'],['id:"demo"','id:"vault"'],['displayName:"Example"','displayName:" "'],['description:"Demo operations"','description:""'],
      ["commands:[","profile:{},commands:["],["commands:[","profile:{refresh:{secretFields:[]}},commands:["],
      ["commands:[","profile:{setup(){},validate(){},addOptions:[{flags:'--profile <name>'}]},commands:["],
      ["commands:[","profile:{setup(){},validate(){},addOptions:[{flags:'-v'}]},commands:["],
      ['path:"show"','path:""'],['path:"show"','path:"Bad path"'],['path:"show"','path:"profile get"'],['description:"Show stuff"','description:""'],['examples:["agentio demo show foo"]','examples:[]'],['run(input','other(input'],['--tag','--json'],['--tag','-x'],['name:"rest"','name:"key"'],['description:"Extra",variadic:true','description:"Extra",required:true'],['name:"rest"','name:"rest",required:true'],['name:"key",description:"The key",required:true},{name:"rest"','name:"key",description:"The key"},{name:"rest",required:true'],['name:"key"','name:"!"'],["commands:[","commands:[{path:'show',description:'D',examples:['abc'],run(){}},"]].map(([a,b])=>"export default "+spec.replace(a,b))
 ]){
   verify(save(home+"/bad.ts",bad));
 }
 check(["demo","show","foo"],env);
 check(["demo","show","foo"],env,"bad");
 check(["account","info"],configured);
 assert.equal(run(["vault","init","--no-migrate"],true).status,0);
 for(const args of [["demo","show"],["demo","show","foo"],["demo","show","foo","bar","z","--json","--tag","x","--tag","y","--no-cache","-s","1"],["demo","show","foo","--unknown"],["demo","show","foo","--tag"]])check(args,env,'{"demo":1}');
 for(const flags of [["--style"],["--style","false"],["--ids","x","y","--tag","a"],["--style","--json"],["--style=two"],["--tag","one","--size","3","--tag","two"]])check(["demo","show","foo",...flags],env);
 for(const input of ["bad","  ","{","true","null","[1,2]"])check(["demo","show","foo","--json"],env,input);
 check(["demo","show","foo"],{...base,AGENTIO_PLUGIN_PATHS:"  "+dir+"  "});
 // A command may have an action, options and children of its own.
 const tree=save(home+"/tree.ts",`export default {apiVersion:1,id:"tree",displayName:"Tree",description:"Nested commands",
   commands:["view","view show","view show raw","view group inspect"].map((path,i)=>({
     path,description:"Show values",examples:["agentio tree "+path],
     options:[{flags:["--parent <value>","--child <value>","--leaf <value>","--kind <value>"][i],description:"Value"}],
     run({options}){return {path,options}},format(value){return "text "+JSON.stringify(value)}
   }))}`);
 const treeEnv={...base,AGENTIO_PLUGIN_PATHS:tree};
 for(const tail of ["--parent show","--parent foo show","show --parent ignore --child test","--json show",
     "show --json","--parent foo show --child raw raw --leaf ok","show raw --child ignore --leaf ok",
     "group inspect --kind name","--parent foo group inspect --kind name","--parent foo group --help",
     "--parent foo group nope","--parent foo group","--parent foo show --help","--parent foo show raw --help"]){
   check(["tree","view",...tail.split(" ")],treeEnv);
 }
 const both={...base,AGENTIO_PLUGIN_PATHS:file+":"+profile};
 for(const path of ["demo","demo show","account","account nested","account nested edit","account nested list","account info","account profile","account profile add","account profile update","account profile remove","account profile list","account profile rename","profile add","profile rename","profile remove","profile reauth"]){
   check([...path.split(" "),"--help"],both);
 }
 for(const args of [[],["--help"],["skill","--list"],["skill","account"],["skill","demo"],["docs","--format","json","--service","demo,account"],["docs","--service","account,demo"],["docs","--format","json"],["docs"]])check(args,both);
 for(const cmd of ["account","account profile","account nested","account nested nope","demo help show","account nested help edit","account nestde","account profil","account help"])check(cmd.split(" "),both);
 check(["account","info"],configured);
 assert.equal(run(["account","profile","add","--read-only"],true,configured).status,0);
 for(const flags of [[],["--enabled"],["--json","--count","2"]])check(["account","nested","list",...flags],configured);
 const stale={...configured,TEST_STALE:"1"};
 check(["account","nested","edit"],stale);
 assert.equal(run(["account","nested","edit"],true,stale).status,2);
 for(const op of ["info","nested edit","fail","unexpected","format"])for(const flags of [[],["--json"]])check(["account",...op.split(" "),...flags],configured,"  example  \n");
 for(const code of ["AUTH_FAILED","AUTH_EXPIRED","TOKEN_EXPIRED","PROFILE_NOT_FOUND","INVALID_PARAMS","API_ERROR","NETWORK_ERROR","PERMISSION_DENIED","READ_ONLY_PROFILE","PREMIUM_REQUIRED","NO_ACTIVE_DEVICE","RATE_LIMITED","QUOTA_EXCEEDED","NOT_FOUND","CONFIG_ERROR"])check(["account","failure",code,"--json"],configured);
 check(["account","info","--profile","missing"],configured);
 check(["account","info","--profile",""],configured);
 check(["account","nested","edit","--profile="],stale);
}finally{rmSync(home,{recursive:true,force:true})}
assert.equal(failures,0);
console.log("Matched "+count+" external plugin verification and command cases");
