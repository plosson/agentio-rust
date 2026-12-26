import {tokenVariants} from "./hub-token";
import {strict as assert} from "node:assert";
import {existsSync,mkdirSync,mkdtempSync,readFileSync,rmSync,statSync,writeFileSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/token-source-");
const config=home+"/config",file=config+"/token";
const plugin=home+"/fixture.ts";
const paths=["usage","nested key","vault inspect","nested reauth","nested ordinary","nested usage more","vault status","mcp list","mcp add","mcp remove"];
writeFileSync(plugin,`export default {apiVersion:1,id:"fixture",displayName:"Fixture",description:"Routing test",
  commands:${JSON.stringify(paths)}.map(path=>({
    path,description:"Check dispatch",examples:["agentio fixture "+path],run(){return "called"}
  }))};`);
const env={...process.env,AGENTIO_PLUGIN_PATHS:plugin,HOME:home,AGENTIO_HOME:config,NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",
  AGENTIO_PASSPHRASE:"temporary token selection fixture"};
let calls:string[]=[];
const hub=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const path=new URL(req.url).pathname;
  const source=req.headers.get("authorization")==="Bearer "+stored?"file":
    overrides.has(req.headers.get("authorization")??"")?"env":"unknown";
  calls.push(req.method+" "+path+" "+source);
  if(path!=="/v1/profiles"||source==="unknown")return new Response(null,{status:401});
  return Response.json({profiles:[{service:"secrets",name:source,readOnly:true,hasCredentials:true}],canManageProfiles:source==="env"});
}});
const token=(kid:string)=>"agio1."+Buffer.from(JSON.stringify({v:1,url:hub.url.origin,kid})).toString("base64url")+".demo";
const stored=token("stored"),override=token("override");
const variants=tokenVariants(override);
const overrides=new Set([override,...variants].map(value=>"Bearer "+value));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
async function run(command:string[],args:string[],value=""){
  calls=[];
  const child=Bun.spawn([...command,...args],{env:{...env,AGENTIO_TOKEN:value},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert(code!==null);
  assert(!out.includes("agio1.")&&!err.includes("agio1."));
  const state=!existsSync(file)?"absent":statSync(file).isDirectory()?"directory":
    readFileSync(file,"utf8").trim()===stored?"stored":"other";
  return {code,out,err,calls,state};
}
async function exercise(cmd:string[]){
  const rows=[];
  const add=async(args:string[],value="")=>rows.push(await run(cmd,args,value));
  rmSync(file,{recursive:true,force:true});
  await add(["logout"]);
  await add(["logout"],override);
  writeFileSync(file,"\ufeff "+stored+"\n");
  for(const value of [""," \ufeff ",override,"bad-token"]){
    await add(["vault","status","--json"],value);
    await add(["profile","list","--json"],value);
    await add(["doctor"],value);
  }
  for(const value of variants){
    await add(["profile","list"],value);
    assert.equal(rows.at(-1).code,0,rows.at(-1).err);
    assert.deepEqual(rows.at(-1).calls,["GET /v1/profiles env"]);
  }
  for(const path of paths){
    await add(["fixture",...path.split(" ")]);
  }
  await add(["fixture","mcp","add"],override);
  await add(["logout","unexpected"]);
  await add(["logout"],override);
  assert.equal(rows.at(-1).state,"absent");
  await add(["fixture","usage"]);
  assert.match(rows.at(-1).out,/called/);
  await add(["profile","list","--json"]);
  await add(["profile","list","--json"],override);
  for(const text of [stored,"broken","  \ufeff "]){
    writeFileSync(file,text);
    await add(["logout"]);
  }
  mkdirSync(file);
  await add(["logout"]);
  return rows;
}
try{
  for(const args of [["vault","init","--no-migrate"],["secrets","profile","add","--profile","local"]])
    assert.equal((await run(rust,args)).code,0);
  const expected=await exercise(reference),actual=await exercise(rust);
  for(const [i,row] of expected.entries())if(JSON.stringify(actual[i])!==JSON.stringify(row))console.log(i,row,actual[i]);
  assert.deepEqual(actual,expected);
  console.log(expected.length,"stored login and token source comparisons passed");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
