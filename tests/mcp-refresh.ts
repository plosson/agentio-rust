import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {createHash} from "node:crypto";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));

const home=mkdtempSync("/tmp/mcp-refresh-"),pass="disposable refresh fixture";
const envs=["bun","rust"].map(client=>({...process.env,HOME:home,AGENTIO_HOME:home+"/"+client,
  AGENTIO_PASSPHRASE:pass,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"}));
let tools:unknown[]=[],calls:string[]=[],count=0;
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const {id,method,params}=await req.json();
 calls.push(method+(params?.cursor?"/"+params.cursor:""));
 const result=method==="server/discover"?{serverInfo:{title:"Example"},supportedVersions:["2026-03-01"]}:
   method==="tools/list"?params.cursor?{tools:tools.slice(1000)}:
     {tools:tools.slice(0,1000),...(tools.length>1000?{nextCursor:"second"}:{})}:
   {content:[{type:"text",text:"done"}]};
 return Response.json({jsonrpc:"2.0",id,result});
}});
const base={name:"getItem",annotations:{readOnlyHint:true}};
const def={v:1,url:server.url.origin,displayName:"Sample",catalog:{fetchedAt:"now",fromProfile:"one",hash:"old",
  tools:[{...base,slug:"get-item",inputSchema:{type:"object"},access:"read"},
    {name:"editItem",slug:"edit-item",inputSchema:{type:"object"},access:"write"}]}};
const vault={version:1,config:{profiles:{sample:[{name:"one",readOnly:true}]},mcp:{sample:def}},
  credentials:{sample:{one:{v:1,auth:"none",headers:{}}}}};
const path=(env:typeof envs[number])=>env.AGENTIO_HOME+"/vault.enc";
const seed=await encryptVault(JSON.stringify(vault),pass);
function reset(){for(const env of envs)writeFileSync(path(env),seed)}
async function run(args:string[],rust:boolean){
 calls=[];
 const env=envs[Number(rust)];
 const command=rust?["./target/release/agentio"]:["bun","../src/index.ts"];
 const child=Bun.spawn([...command,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:25000});
 const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 assert(status!==null);
 const saved=JSON.parse(await decryptVault(readFileSync(path(env),"utf8"),pass));
 const entry=saved.config.mcp.sample;
 if(entry.era)entry.era.checkedAt="now";
 entry.catalog.fetchedAt="now";
 const digest=createHash("sha256").update(JSON.stringify(saved)).digest("hex");
 return {status,out:out.replace(env.AGENTIO_HOME,"<home>"),err,calls,digest};
}
async function check(...args:string[]){
 const expected=await run(args,false),actual=await run(args,true);
 count++;
 assert.deepEqual(actual,expected,args.join(" "));
 return actual;
}
try{
 for(const env of envs)assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
 const refresh=["sample","refresh","--json"];
 reset();
 tools=[base,{...base,name:"editItem"},{...base,name:"newItem"}];
 for(let i=0;i<2;i++){
   const result=await check(...refresh);
   assert.deepEqual(JSON.parse(result.out).held,["editItem","newItem"]);
   assert.deepEqual((await check("sample","edit-item")).calls,[]);
   assert.deepEqual((await check("sample","call","newItem")).calls,[]);
 }
 const accepted=await check(...refresh,"--accept-changes");
 assert((await check("sample","edit-item")).calls.includes("tools/call"));
 tools=[base,null];
 const rejected=await check(...refresh);
 assert.notEqual(rejected.status,0);
 assert.equal(rejected.digest,accepted.digest);
 // Slugs that already contain a numeric suffix must not collide with
 // auto-generated names. Repeated names keep the last prior access rule.
 tools=["editItem","edit_item","edit-item-2","editItem","edit_item"].map(name=>({...base,name}));
 await check(...refresh);
 const rows=JSON.parse((await check("sample","tools","--json")).out);
 assert.deepEqual(rows.map(row=>row.command),["edit-item","edit-item-2","edit-item-2-2","edit-item-3","edit-item-4"]);
 await check(...refresh);
 for(const tool of [{...base,name:"long"+"Tool".repeat(20)},{...base,description:"a".repeat(20001)},
   {...base,outputSchema:null},{...base,annotations:{readOnlyHint:"yes"}}]){
   reset();
   tools=[tool];
   const refreshed=await check(...refresh);
   assert.equal(refreshed.status,0);
   await check("sample","tools","--json");
 }
 reset();
 tools=Array.from({length:2001},(_,i)=>({...base,name:"get"+i}));
 const large=await check(...refresh);
 assert.equal(JSON.parse(large.out).held.length,2001);
 assert(large.calls.includes("tools/list/second"));
 await check(...refresh,"--accept-changes");
 await check("status","--json");
 console.log(count+" catalog refresh, stored revision and access comparisons passed");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
