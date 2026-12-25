import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,mkdirSync,writeFileSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/discovery-"),dir=home+"/modules";
mkdirSync(dir);
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:"synthetic discovery fixture",AGENTIO_PLUGIN_PATHS:"",
  AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const spec={apiVersion:1,id:"example",displayName:"Example",description:"Discovery fixture",commands:[]};
function save(name:string,source:string){
  const path=home+"/"+name+".ts";
  writeFileSync(path,'console.log('+JSON.stringify(name)+');\n'+source);
  return path;
}
function plugin(name:string,overrides:object={}){
  return save(name,"export default "+JSON.stringify({...spec,...overrides}));
}
let count=0,failures=0;
function compare(args:string[],paths:string[],plugins=""){
  const run=(cmd:string[])=>{
    const child=Bun.spawnSync([...cmd,...args],{env:{...env,AGENTIO_PLUGIN_PATHS:plugins},stdin:"ignore",timeout:10000});
    assert.notEqual(child.exitCode,null);
    return [child.exitCode,child.stdout.toString(),child.stderr.toString()];
  };
  const expected=run(["bun","../src/index.ts"]),actual=run(["./target/release/agentio"]);
  if(plugins){
    assert.equal(expected[0],0,String(expected[2]));
    assert(String(expected[1]).includes("--foo.bar")||String(expected[1]).includes('"foo.bar": "test"'));
  }
  count++;
  if(JSON.stringify(expected)!==JSON.stringify(actual)){
    failures++;
    console.error(count,paths.map(p=>p.replaceAll(home,"")).join(" "));
    console.error("bun",JSON.stringify(expected));
    console.error("rust",JSON.stringify(actual));
  }
}
function verify(...paths:string[]){
  compare(["plugin","verify",...paths],paths);
}
try {
  const valid=plugin("first"),bad=plugin("invalid",{apiVersion:2}),duplicate=plugin("duplicate",{displayName:""});
  const throwing=save("throwing",'throw Error("failed during import")');
  verify(bad,valid);
  verify(bad,throwing);
  verify(valid,duplicate);
  verify(valid,valid,throwing);
  verify(bad,save("missing","export const x=1"));
  verify("\ufeff"+valid+"\ufeff");
  verify("\u0085"+valid+"\u0085");
  plugin("modules/🚀",{id:"rocket"});
  plugin("modules/\ue000",{id:"private"});
  verify(dir);
  for(const [name,value] of Object.entries({displayName:undefined,description:null,id:123,apiVersion:false})){
    verify(plugin(name,{[name]:value}));
  }
  for(const flags of ["--other, --json","--profile, --other","--valid_NAME","--foo.bar","--tag\t--profile",undefined,7]){
    verify(save("flags",'export default {...'+JSON.stringify(spec)+',commands:[{path:"show",description:"Show",examples:["x"],run(){},options:['+JSON.stringify({flags})+']}]}'));
  }
  for(const flags of ["--other, --read-only","--other --no-browser","--profile=foo","--json","--other"]){
    verify(save("setup",'export default {...'+JSON.stringify(spec)+',profile:{setup(){},validate(){},addOptions:['+JSON.stringify({flags})+']}}'));
  }
  const commands=save("entry",`export default {...${JSON.stringify(spec)},commands:[
    {path:"nested\uFEFFshow",description:"Inspect",examples:["x"],options:[
      {flags:"--foo.bar <value>",description:"Foo"},{flags:"--valid_NAME",description:"Valid"}],
      run(input){return input.options}}
  ]}`);
  const plugins="\ufeff"+commands+"\ufeff";
  assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{
    env}).exitCode,0);
  for(const args of [["--help"],["--foo.bar","test","--valid_NAME","--json"]]){
    compare(["example","nested","show",...args],[commands,...args],plugins);
  }
  verify(plugin("builtin",{id:"secrets"}));
  assert.equal(failures,0);
  console.log(count+" plugin loading order, path and registry validation comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
