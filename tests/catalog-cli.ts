import {strict as assert} from "node:assert";
import {existsSync,mkdirSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {dirname,resolve} from "node:path";
import {createProgram} from "../../src/cli";
import {renderDocs} from "../../src/commands/docs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/catalog-cli-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",NODE_ENV:"test",
  AGENTIO_PASSPHRASE:"catalog test fixture",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_TOKEN:"",AGENTIO_PLUGIN_PATHS:""};
const rust=[resolve("./target/release/agentio")],bun=["bun",resolve("../src/index.ts")];
let comparisons=0,failures=0;
function run(binary:string[],args:string[]){
  const child=Bun.spawnSync([...binary,...args],{env,cwd:home,stdin:"ignore",timeout:15000});
  assert.notEqual(child.exitCode,null,args.join(" "));
  return {code:child.exitCode,out:child.stdout.toString(),err:child.stderr.toString()};
}
function compare(args:string[]){
  const expected=run(bun,args),actual=run(rust,args);
  comparisons++;
  if(expected.code!==actual.code||expected.out!==actual.out||expected.err!==actual.err){
    failures++;
    const brief=(r:typeof actual)=>[r.code,r.out.slice(0,100),r.err.slice(-180)];
    console.error(JSON.stringify([args,brief(expected),brief(actual)]));
  }
  return expected;
}
try{
  assert.equal(run(rust,["vault","init","--no-migrate"]).code,0);
  for(const name of ["","--list","--all","--help","--","gmail","unknown"])compare(["skill","--",name]);
  for(const service of [""," , ","gmail, gmail,gtasks"," \ufeffgmail\ufeff, \tclaude ","notes\u0085","\u0085spotify,  gdrive","status,docs,profile","unknown"]){
    for(const format of ["markdown","json"])compare(["docs","--format",format,"--service",service]);
  }
  compare(["docs","--service","gmail","--service","slack","--format","json"]);
  const ids=compare(["skill","--list"]).out.trim().split("\n");
  assert(ids.includes("gmail")&&ids.includes("whatsapp"));
  const file=(id:string)=>"claude/skills/agentio-"+id+"/SKILL.md";
  const root=home+"/claude";
  for(const blocker of ["claude","claude/skills",dirname(file(ids[1])),file(ids[2])]){
    const outputs=[];
    for(const binary of [bun,rust]){
      rmSync(root,{recursive:true,force:true});
      const path=home+"/"+blocker;
      if(blocker.endsWith("SKILL.md"))mkdirSync(path,{recursive:true});
      else{
        mkdirSync(dirname(path),{recursive:true});
        writeFileSync(path,"keep");
      }
      const result=run(binary,["skill","--all"]);
      assert.notEqual(result.code,0);
      if(!blocker.endsWith("SKILL.md"))assert.equal(readFileSync(path,"utf8"),"keep");
      assert(!existsSync(home+"/"+file(ids[3])));
      outputs.push(result);
    }
    comparisons++;
    if(JSON.stringify(outputs[0])!==JSON.stringify(outputs[1])){
      failures++;
      console.error(blocker,JSON.stringify(outputs));
    }
  }
  rmSync(root,{recursive:true,force:true});
  const before=run(bun,["skill","--all"]);
  assert.equal(before.code,0);
  const contents=ids.map(id=>readFileSync(home+"/"+file(id),"utf8"));
  rmSync(root,{recursive:true});
  assert.deepEqual(run(rust,["skill","--all"]),before);
  const program=createProgram();
  for(const [i,id] of ids.entries()){
    assert.equal(readFileSync(home+"/"+file(id),"utf8"),contents[i],id);
    assert.deepEqual(run(rust,["skill",id]),{code:0,out:contents[i]+"\n",err:""},id);
    comparisons++;
    for(const format of ["markdown","json"]){
      const out=renderDocs(program,{service:[id],format})+"\n";
      assert.deepEqual(run(rust,["docs","--service",id,"--format",format]),{code:0,out,err:""},id+" "+format);
      comparisons++;
    }
  }
  assert.equal(failures,0);
  console.log("Matched",comparisons,"catalog CLI cases and",ids.length,"generated skill files");
}finally{rmSync(home,{recursive:true,force:true})}
