import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/imported-servers-"),phrase="temporary server profile fixtures";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
  AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const secret="synthetic-local-value";
const values:Record<string,unknown>={plain:secret,array:[secret+"-éÿ"],number:37029,object:{legacy:true},
  blank:"",disabled:false,nil:null,missing:undefined};
const probes:Record<string,string[]>={notes:["folders"],memory:["search","project"],kite:["workspaces","list"]};
const services=Object.keys(probes);
const note={id:"p1",name:"Team",folder:"Work",modified:"today",body:"Plan"};
let calls:any[]=[];
let denied=false;
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const [,service,name,...parts]=u.pathname.split("/");
  const path=parts.join("/");
  const accepted=req.headers.get("authorization")===("Bearer "+String(values[name])).trim();
  calls.push({service,name,path:path+u.search,method:req.method,body:await req.text(),accepted});
  const reply=(body:object,status=200)=>name==="array"
    ?new Response(Bun.gzipSync(Buffer.from(JSON.stringify(body))),{
      status,headers:{"content-encoding":"gzip","content-type":"application/json"}})
    :Response.json(body,{status});
  if(!accepted||denied)return reply({message:"Rejected"},401);
  if(path==="api/auth/me")return reply({email:"reader@example.test"});
  if(path==="api/workspaces")return reply({workspaces:[{id:"ws",name:"Team",count:1}]});
  if(path==="healthcheck")return reply({status:"healthy"});
  if(path==="search")return reply({facts:[]});
  if(path==="v1/folders")return reply({folders:[{id:"f",name:"Team"}]});
  if(path==="v1/notes"&&req.method==="GET")return reply({notes:[note],total:1});
  if(path==="v1/notes"||path==="v1/notes/p1")return reply(req.method==="DELETE"?{id:"p1"}:{note});
  return new Response(null,{status:404});
}});
const profiles:Record<string,unknown>={},credentials:Record<string,unknown>={};
for(const id of services){
  profiles[id]=Object.keys(values).map(name=>({name}));
  credentials[id]=Object.fromEntries(Object.entries(values).map(([name,value])=>[name,{
    baseUrl:server.url.origin+"/"+id+"/"+name+"///",[id==="notes"?"apiKey":"token"]:value
  }]));
}
async function run(client:string[],args:string[],token=""){
  calls=[];
  const child=Bun.spawn([...client,...args],{env:{...env,AGENTIO_TOKEN:token,
    AGENTIO_HOME:token?home+"/client":home},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:15000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert(!(out+err).includes(secret)&&(!token||!(out+err).includes(token)));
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
  const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
  writeFileSync(file,seed);
  const status=["status","--json"];
  const expected=await run(bun,status);
  assert.equal(expected.code,0,expected.err);
  assert.equal(expected.calls.length,services.length*Object.keys(values).length);
  assert(expected.calls.every(c=>c.accepted));
  assert.deepEqual(await run(rust,status),expected);
  const commands=[];
  for(const id of services)for(const name of Object.keys(values)){
    const args=[id,...probes[id],"--profile",name,"--json"];
    const want=await run(bun,args);
    assert.equal(want.code,0,want.err+want.out);
    assert.equal(want.calls.length,1);
    assert(want.calls[0].accepted);
    assert.deepEqual(await run(rust,args),want,args.join(" "));
    if(name==="array")commands.push({args,want});
  }
  // A correctly formatted header does not guarantee that the server accepts it.
  denied=true;
  const rejected=await run(bun,status);
  assert.equal(rejected.calls.length,expected.calls.length);
  assert.deepEqual(await run(rust,status),rejected);
  for(const id of services)for(const name of ["array","blank","missing"]){
    const args=[id,...probes[id],"--profile",name,"--json"];
    const want=await run(bun,args);
    assert.notEqual(want.code,0);
    assert.equal(want.calls.length,1);
    assert(want.calls[0].accepted);
    assert.deepEqual(await run(rust,args),want,args.join(" "));
  }
  denied=false;
  for(const op of [["list"],["search","plan"],["get","p1"],["create","--title","Plan"],
      ["update","p1","--title","New"],["delete","p1"]]){
    const args=["notes",...op,"--profile","array","--json"];
    const want=await run(bun,args);
    assert.equal(want.code,0,want.err+want.out);
    assert(want.calls.length&&want.calls.every(c=>c.accepted));
    assert.deepEqual(await run(rust,args),want);
    commands.push({args,want});
  }
  assert.equal(readFileSync(file,"utf8"),seed);
  console.log("Matched imported Notes, Memory and Kite profiles in 48 status checks and 39 local commands");
  let count=0;
  for(const daemon of [bun,rust]){
    writeFileSync(file,seed);
    await withDashboard(daemon,async(base,cookie)=>{
      const grant=(label:string,...flags:string[])=>local(daemon,"key","create",label,
        "--url",new URL(base).origin,"--profiles",services.map(id=>id+"/array").join(","),
        "--requests-per-minute","unlimited",...flags);
      const writer=grant("writer"),reader=grant("reader","--read-only");
      for(const id of services){
        calls=[];
        const res=await fetch(base+"profiles/"+id+"/array/status",{headers:{cookie}});
        assert.equal(res.status,200);
        const row=await res.json();
        assert.equal(row.status,"ok");
        assert.equal(calls.length,1);
        assert(calls[0].accepted);
      }
      for(const {args,want} of commands){
        const blocked=["create","update","delete"].includes(args[1]);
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
  console.log("Matched",count,"scoped operations with both clients and hubs");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
