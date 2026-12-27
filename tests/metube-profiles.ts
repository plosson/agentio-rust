import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";
import {withDashboard} from "./with-dashboard";
import {encryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/metube-profiles-"),phrase="temporary import fixture";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
  AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const secret="synthetic-test-password";
const imports=[
  {name:"plain",username:"demo",password:secret},
  {name:"numeric",username:42,password:123456},
  {name:"nulls",username:null,password:null},
  {name:"disabled",username:false,password:0},
  {name:"array",username:["démo"],password:[secret,12]},
  {name:"object",username:"demo",password:{value:secret}},
  {name:"empty",username:"",password:""},
  {name:"noUser",password:secret},
  {name:"noPassword",username:"demo"},
  {name:"slashes",username:"demo",password:secret},
  {name:"urlList",username:"demo",password:secret},
];
const auth=({username,password}:typeof imports[number])=>
  username===undefined||password===undefined?null:"Basic "+Buffer.from(username+":"+password).toString("base64");
let calls:any[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const path=new URL(req.url).pathname;
  const profile=imports.find(p=>path.split("/")[1]===p.name);
  const accepted=profile!==undefined&&req.headers.get("authorization")===auth(profile);
  calls.push({path,method:req.method,accepted});
  if(!accepted)return new Response("denied",{status:401});
  if(path.endsWith("/version"))return Response.json({version:"2","yt-dlp":"test"});
  if(path.endsWith("/history"))return Response.json({queue:[],pending:[],done:[]});
  return new Response(null,{status:404});
}});
function clean(output:string){
  assert(!output.includes(secret));
  for(const entry of imports)if(auth(entry))assert(!output.includes(auth(entry)!));
}
async function cli(cmd:string[],args:string[]){
  calls=[];
  const child=Bun.spawn([...cmd,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:15000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  clean(out+err);
  return {code,out,err,calls};
}
function dashboard(cmd:string[]){
  return withDashboard(cmd,async(base,cookie)=>{
    const reports=[];
    for(const route of ["status?test=false","status",...imports.map(p=>"profiles/metube/"+p.name+"/status")]){
      calls=[];
      const res=await fetch(base+route,{headers:{cookie},signal:AbortSignal.timeout(10000)});
      assert.equal(res.status,200,route);
      const value=await res.json();
      clean(JSON.stringify(value));
      reports.push({route,value,calls});
    }
    return reports;
  },env);
}
try{
  assert.equal((await cli(rust,["vault","init","--no-migrate"])).code,0);
  const vault=readFileSync(home+"/vault.path","utf8").trim();
  const profiles=imports.map(({name})=>({name,readOnly:true}));
  const credentials=Object.fromEntries(imports.map(({name,...fields})=>{
    const url=server.url.origin+"/"+name+(name==="slashes"?"//":"");
    return [name,{...fields,url:name==="urlList"?[url]:url}];
  }));
  const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{metube:profiles}},credentials:{metube:credentials}}),phrase);
  await Bun.write(vault,seed);
  const expected=await dashboard(reference),actual=await dashboard(rust);
  for(const [i,report] of expected.entries()){
    assert.equal(report.calls.length,i===0?0:i===1?imports.length:1);
    assert(report.calls.every(c=>c.accepted));
    assert.deepEqual(actual[i].calls,report.calls,report.route);
    assert.deepEqual(actual[i].value,report.value,report.route);
  }
  for(const args of [["status","--json"],["status"],...imports.map(({name})=>["metube","list","--json","--profile",name])]){
    const want=await cli(reference,args);
    assert.equal(want.code,0,want.err);
    assert.equal(want.calls.length,args[0]==="status"?imports.length:1);
    assert(want.calls.every(c=>c.accepted));
    assert.deepEqual(await cli(rust,args),want,args.join(" "));
  }
  assert.equal(readFileSync(vault,"utf8"),seed);
  console.log("Matched",imports.length,"imported MeTube profiles across status, dashboard checks and history requests");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
