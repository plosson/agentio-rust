import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,statSync,chmodSync,writeFileSync} from "node:fs";
import {dirname} from "node:path";
import {createHash} from "node:crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/mcp-cache-");
const digest=(s:string)=>createHash("sha256").update(s).digest("hex");
function entry(version:number){
 const definition={v:1,url:"https://example.test/mcp/"+version,displayName:"Example "+version,
   catalog:{fetchedAt:"now",fromProfile:"one",hash:"fixture",ttlMs:0.000001,tools:[]}};
 return {kind:"mcp",hash:digest(JSON.stringify(definition)),definition};
}
let current=entry(1),visible=true,down=false,calls:string[]=[],count=0;
const hub=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
 const path=new URL(req.url).pathname;
 calls.push(req.method+" "+path);
 if(path==="/v1/profiles")return Response.json({profiles:visible?[{service:"custom",name:"one",hasCredentials:true}]:[],
    canManageProfiles:true,services:visible?[{id:"custom",kind:"mcp",hash:current.hash}]:[]});
 if(path==="/v1/services/custom")return down?Response.json({error:"unavailable"},{status:503}):Response.json(current);
 if(path.endsWith("/credentials"))return Response.json({credentials:{v:1,auth:"none"},readOnly:false});
 return Response.json({error:"Not found"},{status:404});
}});
const url=hub.url.origin;
const token="agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo";
const file=(client:string)=>home+"/"+client+"/cache/mcp/"+digest(url).slice(0,24)+"/custom.json";
async function run(args:string[],client:string){
 calls=[];
 const command=client==="bun"?["bun","../src/index.ts"]:["./target/release/agentio"];
 const env={...process.env,HOME:home,AGENTIO_HOME:home+"/"+client,AGENTIO_TOKEN:token,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
 const proc=Bun.spawn([...command,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
 const [status,out,err]=await Promise.all([proc.exited,new Response(proc.stdout).text(),new Response(proc.stderr).text()]);
 assert(status!==null);
 return {status,out,err,calls};
}
async function check(...args:string[]){
 const expected=await run(args,"bun"),actual=await run(args,"rust");
 assert.deepEqual(actual,expected);
 count++;
 return expected;
}
try{
 const first=await check("custom","--help");
 assert.match(first.out,/Example 1/);
 const warm=await check("custom","tools","--json");
 assert(!warm.calls.includes("GET /v1/services/custom"));
 for(const args of [["profile","help","add"],["profile","reauth","custom","-h"],
    ["--","--","custom","tools"],["custom","--","tools"],["custom","profile","--","list"],["custom","--","profile","list"]]){
   const result=await check(...args);
   assert.equal(result.status,0,result.err);
   assert(!result.calls.includes("GET /v1/services/custom"));
 }
 current=entry(2);
 down=true;
 const stale=await check("custom","--help");
 assert.match(stale.out,/Example 1/);
 const retry=await check("custom","tools","--json");
 assert(retry.calls.includes("GET /v1/services/custom"));
 await check("custom","profile","list");
 for(const args of [["custom","refresh"],["custom","profile","add","--profile","new"]]){
   const refused=await run(args,"rust");
   assert.match(refused.err,/Service definition changed/);
   assert.deepEqual(refused.calls,["GET /v1/profiles","GET /v1/services/custom"]);
 }
 await check("--help");
 await check("mcp","list","--json");
 for(const client of ["bun","rust"]){
   assert.deepEqual(JSON.parse(readFileSync(file(client),"utf8")),entry(1));
   chmodSync(dirname(file(client)),0o755);
 }
 down=false;
 const updated=await check("custom","--help");
 assert.match(updated.out,/Example 2/);
 for(const client of ["bun","rust"]){
   assert.deepEqual(JSON.parse(readFileSync(file(client),"utf8")),current);
   assert.equal(statSync(file(client)).mode&0o777,0o600);
   assert.equal(statSync(dirname(file(client))).mode&0o777,0o700);
   writeFileSync(file(client),"{");
 }
 await check("custom","--help");
 const changed=entry(2);
 changed.definition.displayName="tampered";
 writeFileSync(file("rust"),JSON.stringify(changed));
 const repaired=await run(["custom","--help"],"rust");
 assert.match(repaired.out,/Example 2/);
 assert(repaired.calls.includes("GET /v1/services/custom"));
 visible=false;
 await check("--help");
 await check("custom","--help");
 visible=true;down=true;
 for(const client of ["bun","rust"])rmSync(file(client));
 await check("mcp","list","--json");
 await check("custom","--help");
 await check("custom","tools","--json");
 console.log(count+" MCP cache comparisons passed");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
