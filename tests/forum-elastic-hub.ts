import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/forum-elastic-"),phrase="temporary forum and search profiles";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
  AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const values:Record<string,string>={ascii:"user",accent:"Renée",upper:"ÿ",space:"  tester\t ",
  wide:"東京",emoji:"🦊",tab:"team\tuser"};
const key="fixture-server-key";
const category={id:3,name:"Team",slug:"team",description:"Welcome",topic_count:1,post_count:2};
const topic={id:7,title:"Topic",slug:"topic",posts_count:2,reply_count:1,views:17,like_count:8,
  category_id:3,created_at:"2026-03-01",last_posted_at:"2026-03-02",pinned:false,closed:false,archived:false};
let calls:any[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const [,service,name,...parts]=u.pathname.split("/");
  const value=values[name];
  const forum=service==="forum";
  const accepted=forum?req.headers.get("api-key")===key&&req.headers.get("api-username")===value.trim():
    req.headers.get("authorization")===("ApiKey "+key+"-"+service+"-"+value).trim();
  calls.push({path:u.pathname+u.search,method:req.method,body:await req.text(),accepted,
    xsrf:req.headers.get("kbn-xsrf"),type:req.headers.get("content-type")});
  if(!accepted)return Response.json({errors:["Rejected"]},{status:401});
  if(parts[0]==="moved")return Response.redirect(server.url.origin+"/unexpected",307);
  if(parts[0]==="unavailable")return Response.json({message:"Try again"},{status:503});
  if(parts[0]==="compressed")return new Response(Bun.zstdCompressSync(Buffer.from('{"hits":["one","two"]}')),
    {headers:{"content-encoding":"zstd","content-type":"application/json"}});
  if(parts[0]==="stream"){
    return new Response(new ReadableStream({async start(controller){
      controller.enqueue(Buffer.from('{"hits":["'));
      await Bun.sleep(10);
      controller.enqueue(Buffer.from('one","two"]}'));
      controller.close();
    }}));
  }
  if(!forum)return Response.json({status:"green",items:[{name:"sample"}]});
  const path=parts.join("/");
  if(path==="categories.json")return Response.json({category_list:{categories:[category]}});
  if(path.endsWith("latest.json"))return Response.json({topic_list:{topics:[topic]}});
  if(path.startsWith("t/"))return Response.json({...topic,post_stream:{posts:[]}});
  return new Response(null,{status:404});
}});
const entries=Object.keys(values).map(name=>({name}));
const credentials:Record<string,Record<string,unknown>>={discourse:{},elastic:{}};
for(const {name} of entries){
  const endpoint=(id:string)=>({url:server.url.origin+"/"+id+"/"+name,apiKey:key+"-"+id+"-"+values[name]});
  credentials.discourse[name]={baseUrl:server.url.origin+"/forum/"+name,username:values[name],apiKey:key};
  credentials.elastic[name]={elasticsearch:endpoint("es"),kibana:endpoint("kb"),cloud:endpoint("cloud")};
}
async function run(client:string[],args:string[],token=""){
  calls=[];
  const child=Bun.spawn([...client,...args],{env:{...env,AGENTIO_TOKEN:token,
    AGENTIO_HOME:token?home+"/client":home},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:15000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert(!(out+err).includes(key)&&(!token||!(out+err).includes(token)));
  return {code,out,err,calls};
}
function local(cmd:string[],...args:string[]){
  const p=Bun.spawnSync([...cmd,...args],{env,stdin:"ignore",timeout:15000});
  assert.equal(p.exitCode,0,p.stderr.toString());
  return p.stdout.toString().trim();
}
try{
  local(rust,"vault","init","--no-migrate");
  const file=readFileSync(home+"/vault.path","utf8").trim();
  const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{discourse:entries,elastic:entries}},credentials}),phrase);
  writeFileSync(file,seed);
  const status=["status","--json"];
  const expected=await run(bun,status);
  const actual=await run(rust,status);
  assert.equal(expected.code,0,expected.err);
  assert.deepEqual(actual,expected);
  for(const {name} of entries)for(const probe of [["discourse","categories"],["elastic","info","--json"]]){
    const args=[...probe,"--profile",name];
    const want=await run(bun,args);
    if(["wide","emoji"].includes(name)){
      assert.notEqual(want.code,0);
      assert.equal(want.calls.length,0);
    }else{
      assert.equal(want.code,0,want.err+want.out);
      assert.equal(want.calls.length,1);
      assert(want.calls[0].accepted);
    }
    assert.deepEqual(await run(rust,args),want,args.join(" "));
  }
  console.log("Matched",entries.length*2,"status rows and local commands for Discourse and Elastic");
  for(const path of ["/moved","/unavailable","/stream","/compressed"]){
    const args=["elastic","kb","GET",path,"--json","--profile","accent"];
    const want=await run(bun,args);
    assert.equal(want.code===0,path==="/stream"||path==="/compressed");
    assert.equal(want.calls.length,1);
    assert(want.calls[0].accepted);
    assert.deepEqual(await run(rust,args),want,path);
  }
  const operations=[
    ...[["categories"],["list","--category","team"],["get","7"]].map(args=>["discourse",...args]),
    ...[["info"],["health"],["indices","logs-*"],["mapping","logs"],["get","logs","id"],
      ["search","logs","--query","test"],["esql","FROM logs"],["index","logs","doc","--body",'{"value":1}'],
      ["delete","logs","id","--force"],["es","HEAD","/logs"],["kb","GET","/api/status"],
      ["cloud","GET","/api/v1/deployments"],["es","POST","/_bulk","--body","{}\n"],
      ["kb","POST","/api/example"],["cloud","PATCH","/api/example","--body","{}"]].map(args=>["elastic",...args,"--json"])
  ];
  const cases=[];
  for(const cmd of operations){
    const args=[...cmd,"--profile","accent"];
    const want=await run(bun,args);
    assert.equal(want.code,0,want.err+want.out);
    assert(want.calls.length>0&&want.calls.every(c=>c.accepted));
    assert.deepEqual(await run(rust,args),want,args.join(" "));
    cases.push({args,want});
  }
  assert.equal(readFileSync(file,"utf8"),seed);
  let count=0;
  for(const daemon of [bun,rust]){
    writeFileSync(file,seed);
    await withDashboard(daemon,async(base,cookie)=>{
      const grant=(label:string,...flags:string[])=>local(daemon,"key","create",label,
        "--url",new URL(base).origin,"--profiles","discourse/accent,elastic/accent",
        "--requests-per-minute","unlimited",...flags);
      const writer=grant("writer"),reader=grant("reader","--read-only");
      for(const id of ["elastic","discourse"]){
        calls=[];
        const res=await fetch(base+"profiles/"+id+"/accent/status",{headers:{cookie}});
        assert.equal(res.status,200);
        assert.equal((await res.json()).status,"ok");
        assert.equal(calls.length,1);
        assert(calls[0].accepted);
      }
      for(const {args,want} of cases){
        // Search and ES|QL use POST but do not modify the index.
        const blocked=["index","delete"].includes(args[1])||
          ["es","kb","cloud"].includes(args[1])&&!["GET","HEAD"].includes(args[2]);
        const results=[];
        for(const client of [bun,rust]){
          assert.deepEqual(await run(client,args,writer),want,args.join(" "));
          const read=await run(client,args,reader);
          if(blocked){
            assert.notEqual(read.code,0);
            assert.match(read.out+read.err,/PERMISSION_DENIED/);
            assert.deepEqual(read.calls,[]);
          }else assert.deepEqual(read,want);
          results.push(read);
          count+=2;
        }
        assert.deepEqual(results[0],results[1]);
      }
    },env);
  }
  assert(!existsSync(home+"/client/vault.path"));
  console.log("Matched",count,"scoped Discourse and Elastic operations with both clients and hubs");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
