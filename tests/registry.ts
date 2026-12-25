import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/service-registry-");
const calls:string[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
 const {pathname}=new URL(req.url);
 calls.push(req.method+" "+pathname);
 if(pathname==="/v1/profiles")return Response.json({profiles:[],canManageProfiles:true});
 if(pathname==="/feed")return new Response('<rss version="2.0"><channel><title>Fixture</title></channel></rss>',{headers:{"content-type":"application/rss+xml"}});
 return new Response(null,{status:404});
}});
const token=(url:string)=>"agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo";
async function run(args:string[],client:string,key:string){
 calls.length=0;
 const command=client==="bun"?["bun","../src/index.ts"]:["./target/release/agentio"];
 const env={...process.env,HOME:home,AGENTIO_HOME:home+"/"+client,AGENTIO_TOKEN:key,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
 const proc=Bun.spawn([...command,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
 const [status,out,err]=await Promise.all([proc.exited,new Response(proc.stdout).text(),new Response(proc.stderr).text()]);
 assert(status!==null);
 return {status,out,err,calls:[...calls]};
}
let count=0;
try{
 for(const key of ["","invalid",token("http://127.0.0.1:1"),token(server.url.origin)]){
   for(const args of [["rss","info",server.url.origin+"/feed"],["rss","articles",server.url.origin+"/feed"],["rss","get",server.url.origin+"/feed","missing"],["profile","list","rss"],["profile","add","rss"],["secrets","list","--json"],["profile","list","unknown"],["profile","add","whatsapp"],["whatsapp","status"],["profile","remove","whatsapp","missing"]]){
     const expected=await run(args,"bun",key),actual=await run(args,"rust",key);
     if(key==="invalid"&&args[0]==="rss"&&args[1]==="info"){
       assert.equal(expected.status,0);
       assert.deepEqual(expected.calls,["GET /feed","GET /feed"]);
     }
     if(key==="invalid"&&args[0]==="secrets")assert.equal(expected.status,3);
     assert.deepEqual(actual,expected);
     count++;
   }
 }
 console.log(count+" stateless, profile and session routing comparisons passed");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
