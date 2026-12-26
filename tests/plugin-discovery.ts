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
function compare(args:string[],paths:string[],plugins="",marker=""){
  const run=(cmd:string[])=>{
    const child=Bun.spawnSync([...cmd,...args],{env:{...env,AGENTIO_PLUGIN_PATHS:plugins},stdin:"ignore",timeout:10000});
    assert.notEqual(child.exitCode,null);
    return [child.exitCode,child.stdout.toString(),child.stderr.toString()];
  };
  const expected=run(["bun","../src/index.ts"]),actual=run(["./target/release/agentio"]);
  if(plugins){
    assert.equal(expected[0],0,String(expected[2]));
    assert((marker&&String(expected[1]).includes(marker))||String(expected[1]).includes("--foo.bar")||String(expected[1]).includes('"foo.bar": "test"'));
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
  // Later modules can extend a previously exported plugin before registration.
  const base=save("base",'export default '+JSON.stringify({...spec,id:"base"}));
  const extension=save("extension",`
    import base from "./base.ts";
    base.commands.push({path:"added",description:"Added by extension",examples:["x"],run(){return "registered command"}});
    export default ${JSON.stringify({...spec,id:"extension"})};
  `);
  verify(base,extension);
  compare(["base","added"],[base,extension],base+":"+extension,"registered command");
  // Only public SDK fields should cross the host boundary. Methods and
  // getters can live on a prototype and private module state may be cyclic.
  const instance=save("instance",`
    class Command {
      constructor(){this.owner=this}
      get path(){return "show"}
      get description(){return "Show"}
      get examples(){return ["x"]}
      get options(){return [{flags:"--item <text>",description:"Item",owner:this}]}
      run(input){return "instance "+input.options.item}
    }
    export default {...${JSON.stringify(spec)},commands:[new Command()]};
  `);
  verify(instance);
  compare(["example","show","--item","value"],[instance],instance,"instance value");
  const guarded=save("guarded",`
    class Edit {
      path="edit";description="Edit";examples=["x"];
      get access(){return "write"}
      run(){throw Error("read-only command ran")}
    }
    export default {...${JSON.stringify(spec)},profile:{
      setup(){return {credentials:{ok:true},suggestedProfileName:"primary"}},
      validate(){return {valid:true}}
    },commands:[new Edit()]};
  `);
  const guardedEnv={...env,AGENTIO_PLUGIN_PATHS:guarded};
  assert.equal(Bun.spawnSync(["./target/release/agentio","example","profile","add","--read-only"],{
    env:guardedEnv,stdin:"ignore",timeout:10000}).exitCode,0);
  for(const cmd of [["bun","../src/index.ts"],["./target/release/agentio"]]){
    const result=Bun.spawnSync([...cmd,"example","edit"],{env:guardedEnv,stdin:"ignore",timeout:10000});
    assert.equal(result.exitCode,2);
    assert.match(result.stderr.toString(),/read.only/i);
  }
  count++;
  const deferred=save("deferred",`export default {...${JSON.stringify(spec)},get displayName(){throw Error("late metadata error")}}`);
  verify(deferred,throwing);
  verify(bad,deferred);
  verify(plugin("builtin",{id:"secrets"}));
  assert.equal(failures,0);
  console.log(count+" plugin loading order, path and registry validation comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
