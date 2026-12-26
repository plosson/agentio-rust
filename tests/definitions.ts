import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, writeFileSync, readFileSync, rmSync } from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const phrase="temporary hub definition passphrase";
const tool={access:"read",inputSchema:{type:"object"},slug:"search",name:"search"};
const catalog={tools:[tool],hash:"fixture",fromProfile:"team",fetchedAt:"now"};
const def={displayName:"Example",catalog,url:"https://example.invalid/mcp",v:1};
async function exercise(cmd:string[]){
  const home=mkdtempSync("/tmp/definitions-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
  function cli(args:string[]){
    const child=Bun.spawnSync([...rust,...args],{env,timeout:10000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  cli(["vault","init","--no-migrate"]);
  cli(["secrets","profile","add","--profile","one"]);
  const plugin=home+"/fixture.ts";
  writeFileSync(plugin,`export default {apiVersion:1,id:"fixture",displayName:"External",description:"Offline plugin",
    brand:{color:"#34bcdf"},commands:[{path:"hello",description:"Say hello",examples:["agentio fixture hello"],run:async()=>({ok:true})}]}`);
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env:{...env,AGENTIO_PLUGIN_PATHS:plugin}});
  const timer=setTimeout(()=>child.kill("SIGKILL"),60000);
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  let log="";
  child.stderr!.on("data",chunk=>log+=chunk);
  const events:any[]=[];
  try {
    const {url}=JSON.parse((await once(lines,"line"))[0]);
    const {token}=JSON.parse(readFileSync(home+"/daemon.json","utf8"));
    const create=["--url",url,"--profiles","secrets/one"];
    const reader=cli(["key","create","reader",...create]);
    const manager=cli(["key","create","manager",...create,"--can-manage-profiles"]);
    async function request(method:string,path:string,body?:any,key=token){
      const response=await fetch(url+"/v1/"+path,{method,headers:{"content-type":"application/json",authorization:"Bearer "+key},
        body:body?JSON.stringify(body):undefined,signal:AbortSignal.timeout(6000)});
      const value=response.status===204?null:await response.json();
      assert(!JSON.stringify(value).includes("discard-me"));
      events.push({method,path,status:response.status,value});
      return value;
    }
    const unlock=await fetch(url+"/ui/api/unlock",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({passphrase:phrase})});
    assert.equal(unlock.status,200);
    const cookie=unlock.headers.get("set-cookie")!.split(";")[0];
    async function dashboard(){
      const res=await fetch(url+"/ui/api/services",{headers:{cookie}});
      const {services}=await res.json();
      assert.equal(services.fixture.displayName,"External");
      events.push({method:"GET",path:"/ui/api/services",status:res.status,value:{fixture:services.fixture,sample:services.sample}});
    }
    await dashboard();
    const route="services/sample";
    const put=(definition:any,ifHash?:any,key=token)=>request("PUT",route,{kind:"mcp",definition,ifHash},key);
    for(const id of ["bad.name","constructor","gmail","absent","sample"])await request("GET","services/"+id);
    await request("POST",route,{});
    await request("PUT",route,{kind:"unknown"});
    await put(def,123);
    await put({...def,displayName:"x".repeat(3*1024*1024)});
    await put({...def,displayName:"😀".repeat(101)});
    await put({...def,catalog:{...catalog,tools:Array(2001).fill(tool)}});
    await request("PUT",route,[]);
    await request("PUT",route,{kind:"mcp"});
    await put(def,null,reader);
    await request("DELETE",route,undefined,reader);
    for(const id of ["gmail","docs","profile","vault","config","setup","fixture"])await request("PUT","services/"+id,{kind:"mcp",definition:def});
    for(const change of [{v:2},{url:"http://example.invalid"},{url:"file:///example"},{displayName:""},
      {era:{kind:"future"}},{catalog:[]},{catalog:{...catalog,ttlMs:-1}},{catalog:{...catalog,tools:[tool,tool]}},
      {catalog:{...catalog,fetchedAt:""}},{catalog:{...catalog,hash:23}},{catalog:{...catalog,instructions:false}}])await put({...def,...change});
    for(const change of [{access:"admin"},{name:""},{slug:"Bad Slug"},{slug:"profile"},{slug:"tools"},{held:1},{inputSchema:null},
        {outputSchema:[]},{title:1},{description:false},{annotations:"bad"},{annotations:{readOnlyHint:"yes"}}]){
      await put({...def,catalog:{...catalog,tools:[{...tool,...change}]}});
    }
    // A definition that cannot produce commands must not reserve its name.
    for(const inputSchema of [{required:3},{required:{}},{required:false},
      {properties:{x:{enum:true}}},{properties:{x:{enum:{}}}},{properties:{x:{enum:"yes"}}},
      {properties:[{}]},{properties:"abc"},{properties:[{type:"boolean"}]}]){
      await put({...def,catalog:{...catalog,tools:[{...tool,inputSchema}]}});
    }
    await request("GET",route);
    await dashboard();
    for(const inputSchema of [{required:"x",properties:{x:{}}},{properties:{x:{enum:null}}}]){
      await put({...def,catalog:{...catalog,tools:[{...tool,inputSchema}]}});
    }
    const extra={...def,extra:"discard-me",era:{checkedAt:"now",kind:"modern",protocolVersion:"2025-11-25",extra:"discard-me"},
      catalog:{...catalog,ttlMs:100,instructions:"hello",extra:"discard-me",tools:[{...tool,extra:"discard-me",held:false,
        title:"Search",description:"Find things",annotations:{title:"Title",readOnlyHint:true,extra:"discard-me"}}]}};
    await dashboard();
    await put({...def,catalog:{...catalog,tools:[tool,{...tool,name:"change",slug:"change",access:"write"},
      {...tool,name:"pending",slug:"pending",held:true}]}});
    await dashboard();
    const first=await put(extra);
    await dashboard();
    assert.equal(first.kind,"mcp");
    assert.equal(first.id,"sample");
    await request("GET",route);
    await request("PUT","profiles/sample/team",{credentials:{auth:"none",headers:{},v:1}});
    await request("GET",route);
    await request("GET",route,undefined,reader);
    await put(def,first.hash,manager);
    await request("DELETE",route,undefined,manager);
    await put(def);
    await put(def,"stale");
    await put(def,first.hash);
    await request("GET",route);
    await request("DELETE",route);
    await request("DELETE","profiles/sample/team");
    await request("DELETE",route);
    await request("DELETE",route);
    await dashboard();
    assert(!log.includes("discard-me")&&!log.includes(token)&&!log.includes(phrase));
    return events;
  } finally {child.kill();await exit;clearTimeout(timer);rmSync(home,{force:true,recursive:true});}
}
const expected=await exercise(reference),actual=await exercise(rust);
let failures=0;
for(const [i,event] of expected.entries()){
  try {assert.deepEqual(actual[i],event)} catch {
    console.error(i,event.path,event.status,JSON.stringify(event.value).slice(0,200),"got",actual[i].status,JSON.stringify(actual[i].value).slice(0,120));
    failures++;
  }
}
assert.equal(failures,0);
console.log("Matched "+expected.length+" MCP definition requests, including canonical hashes and scoped writes");
