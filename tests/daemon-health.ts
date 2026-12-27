import {brotliCompressSync,deflateSync,deflateRawSync,gzipSync} from "node:zlib";
import {nestedMetadata,nestedJson} from "./nested-json";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,rmSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/daemon-health-");
const env={...process.env,HOME:home,AGENTIO_HOME:home,NODE_ENV:"test",AGENTIO_TOKEN:"",
  AGENTIO_PASSPHRASE:"",AGENTIO_NO_AUTO_UPDATE:"1"};
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const calls:string[]=[],failures:string[]=[];
let count=0;
const codecs={gzip:gzipSync,br:brotliCompressSync,raw:deflateRawSync,deflate:deflateSync,zstd:Bun.zstdCompressSync};
function probe(port:number){
  return Bun.serve({hostname:"127.0.0.1",port,async fetch(req){
    const path=new URL(req.url).pathname;
    calls.push(req.method+" "+path+(req.headers.has("authorization")?" authenticated":""));
    const codec=path.split("/")[1];
    if(Object.hasOwn(codecs,codec)){
      calls.push("encoding "+req.headers.get("accept-encoding"));
      const encode=codecs[codec as keyof typeof codecs];
      return new Response(encode(Buffer.from('{"locked":true,"uptime":52}')),{
        headers:{"content-encoding":codec==="raw"?"deflate":codec,"content-type":"application/json"}});
    }
    switch(path){
      case "/forward/health":return new Response(null,{status:302,headers:{location:"/zstd/health"}});
      case "/metadata/health":return new Response(' {"locked":true,"uptime":72,"extra":'+nestedJson+'}');
      case "/invalid-metadata/health":return new Response('{"locked":true,"uptime":72,"extra":'+nestedJson+',}');
      case "/extended/health":return new Response('{"locked":false,"uptime":1e400,"locked":true}');
      case "/escaped/health":return new Response('{"locked":true,"uptime":"\\ud800"}');
      case "/redirect/health":return new Response(null,{status:307,headers:{location:"/locked/health"}});
      case "/loop/health":return new Response(null,{status:302,headers:{location:"/loop/health"}});
      case "/deep/health":return Response.json({locked:true,uptime:123,extra:nestedMetadata});
      case "/locked/health":return Response.json({locked:true,uptime:123,other:"PRIVATE"});
      case "/unavailable/health":return Response.json({locked:false},{status:503});
      case "/empty/health":return new Response(null,{status:204});
      case "/broken/health":return new Response("{");
      case "/bom/health":return new Response('\ufeff{"locked":true,"uptime":0}');
      case "/slow/health":await Bun.sleep(2000);break;
      case "/legacy/health":return Response.json({locked:1,uptime:null});
      case "/missing/health":return Response.json({});
      case "/decimal/health":return new Response('{"locked":false,"uptime":60.0}');
      case "/large/health":return new Response('{"locked":false,"uptime":9007199254740993}');
      case "/fraction/health":return new Response('{"locked":true,"uptime":1e-6}');
      case "/false/health":return Response.json(false);
      case "/zero/health":return Response.json(0);
      case "/blank/health":return Response.json("");
      case "/null/health":return Response.json(null);
    }
    return Response.json({locked:false,uptime:45});
  }});
}
const local=probe(7890),custom=probe(0);
async function compare(label:string,record:string|undefined,commands:string[][]){
  const path=home+"/daemon.json";
  if(record===undefined)rmSync(path,{force:true});
  else writeFileSync(path,record);
  for(const args of commands){
    async function run(cmd:string[]){
      calls.length=0;
      const child=Bun.spawn([...cmd,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:6000});
      const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
      assert(!out.includes("PRIVATE")&&!err.includes("PRIVATE"));
      assert(!calls.some(s=>s.endsWith(" authenticated")));
      return {code,out,err,calls:[...calls]};
    }
    const expected=await run(reference),actual=await run(rust);
    count++;
    try{assert.deepEqual(actual,expected)}catch(e){failures.push(label+" "+args.join(" "));console.error(label,e.message.slice(0,480))}
  }
}
try{
  const args=[["daemon","status","--json"],["daemon","status"],["doctor"]];
  const record={pid:process.pid,url:custom.url.origin,token:"PRIVATE"};
  for(const [label,raw] of Object.entries({
    extended:JSON.stringify(record).slice(0,-1)+',"extra":'+nestedJson+'}',
    invalid:JSON.stringify(record).slice(0,-1)+',"extra":'+nestedJson+',}',
    deep:JSON.stringify({...record,extra:nestedMetadata}),absent:undefined,broken:"{",missing:JSON.stringify({url:record.url}),
    dead:JSON.stringify({...record,pid:2147483647}),
    fractional:JSON.stringify({...record,pid:process.pid+.5}),
    decimal:JSON.stringify(record).replace('"pid":'+process.pid,'"pid":'+process.pid+'.0')
  }))await compare(label,raw,args.slice(0,1));
  for(const label of ["forward",...Object.keys(codecs),"metadata","invalid-metadata","extended","escaped","deep","decimal","large","fraction","locked","redirect","unavailable","empty","broken","bom","legacy","missing","false","zero","blank","null","slow"]){
    await compare(label,JSON.stringify({...record,url:record.url+"/"+label}),label==="slow"?args.slice(0,1):args);
  }
  await compare("loop",JSON.stringify({...record,url:record.url+"/loop"}),args.slice(0,1));
  assert.deepEqual(failures,[]);
  console.log(count+" daemon discovery, health and doctor comparisons passed");
}finally{local.stop(true);custom.stop(true);rmSync(home,{recursive:true,force:true})}
