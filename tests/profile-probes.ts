import {withDashboard} from "./with-dashboard";
import {metadataResponse} from "./nested-json";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
import {networkInterfaces} from "node:os";
assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/profile-probes-");
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",NODE_ENV:"test",
  AGENTIO_PASSPHRASE:"temporary profile probes",AGENTIO_NO_AUTO_UPDATE:"1"});
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env:process.env}).exitCode,0);
const {updateVault}=await import("../../src/vault/vault");
const services=["discourse","elastic","kite","memory","metube","notes","pagerio","recommand"];
const secret="synthetic-profile-key";
let mode="";
const requests:any[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url),path=u.pathname;
  const [service]=path.slice(1).split("/");
  const body=await req.text();
  requests.push([req.method,path+u.search,req.headers.get("authorization"),req.headers.get("api-key"),req.headers.get("api-username"),body]);
  if(service==="pagerio"){
    assert.equal(body,"{");
    return new Response(null,{status:400});
  }
  if(mode==="cross"&&["discourse","kite","memory","notes"].includes(service)&&!u.search){
    return new Response(null,{status:307,headers:{location:server.url.origin.replace("127.0.0.1","localhost")+path+"?anonymous=1"}});
  }
  if(service==="recommand" && path.endsWith("/playgrounds/current") && mode.startsWith("team:"))
    return Response.json({success:true,playground:JSON.parse(mode.slice(5))});
  if(service==="kite" && mode.startsWith("email-"))
    return Response.json({email:JSON.parse(mode.slice(6))});
  if(mode==="nullVersion"&&service==="metube")return Response.json(null);
  if(mode==="unavailable")return new Response("<html>Unavailable</html>",{status:503});
  if(mode==="limited")return Response.json({message:"Slow down"},{status:429});
  if(mode==="empty")return new Response(null,{status:204});
  if(mode==="denied")return Response.json({message:"denied",errors:["denied"]},{status:401});
  if(mode==="redirect"&&!u.search&&service!=="recommand")return new Response(null,{status:307,headers:{location:path+"?moved=1"}});
  const data={elastic:{ok:true},discourse:{category_list:{categories:[]}},kite:{email:"demo@example.invalid"},memory:{status:"healthy"},
    metube:{version:"2","yt-dlp":"test"},notes:{folders:[]},recommand:{success:true,playground:{name:"Sample"}}}[service];
  if(!data)return new Response(null,{status:404});
  if(mode==="metadata"&&["metube","memory"].includes(service))return metadataResponse({...data,extra:"@extra@"});
  return new Response((mode==="bom"?"\ufeff":"")+JSON.stringify(data),{headers:{"content-type":"application/json"}});
}});
async function run(cmd:string[],args:string[]){
  requests.length=0;
  const child=Bun.spawn([...cmd,...args],{env:process.env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:30000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert(!(out+err).includes(secret));
  assert.equal(code,0,err);
  return {code,out,err,requests:requests.slice()};
}
function dashboard(cmd:string[]){
  return withDashboard(cmd,async(base,cookie)=>{
    const reports=[];
    for(mode of ["skip","ok","denied"]){
      requests.length=0;
      const res=await fetch(base+(mode==="skip"?"status?test=false":"status"),
        {headers:{cookie},signal:AbortSignal.timeout(30000)});
      const value=await res.json();
      assert.equal(res.status,200,JSON.stringify(value));
      assert(!JSON.stringify(value).includes(secret));
      assert.equal(requests.length===0,mode==="skip");
      for(const id of services)assert.equal(value.services[id].length,id==="elastic"?12:7);
      reports.push({mode,value,requests:requests.slice()});
    }
    async function individual(id:string,name:string){
      requests.length=0;
      const res=await fetch(base+"profiles/"+id+"/"+encodeURIComponent(name)+"/status",
        {headers:{cookie},signal:AbortSignal.timeout(10000)});
      const value=await res.json();
      assert.equal(res.status,200,JSON.stringify(value));
      assert.equal(value.profile,name);
      assert(!JSON.stringify(value).includes(secret));
      reports.push({mode,id,value,requests:requests.slice()});
    }
    for(mode of ["ok","denied","limited","unavailable","empty","bom"]){
      for(const id of services)await individual(id,id==="elastic"?"all":"configured");
    }
    for(const team of [{name:42},{name:false},{name:["North","South"]},{name:{toString:null}},
        {name:"New",useTestNetwork:true},{},null,true,0,[]]){
      mode="team:"+JSON.stringify(team);
      await individual("recommand","configured");
    }
    return reports;
  });
}
try{
  await updateVault(v=>{
    for(const id of services){
      const base=server.url.origin+"/"+id;
      const endpoint={url:base,apiKey:secret};
      const grants=id==="elastic"?{
        blank:{},nil:{elasticsearch:null},empty:{elasticsearch:{}},
        invalid:{elasticsearch:{url:"not-a-url",apiKey:secret}},missingUrl:{elasticsearch:{apiKey:secret}},
        missingKey:{elasticsearch:{url:base}},emptyKey:{elasticsearch:{url:base,apiKey:""}},
        incomplete:{elasticsearch:42,kibana:endpoint},all:{cloud:endpoint,kibana:endpoint,elasticsearch:endpoint},
        cloud:{cloud:endpoint},kb:{kibana:endpoint},fallback:{elasticsearch:null,kibana:endpoint,cloud:endpoint}
      }:{blank:{},nil:{baseUrl:null,url:null},numeric:{baseUrl:42,url:42},empty:{baseUrl:"",url:""},
        invalid:{baseUrl:"not-a-url",url:"not-a-url"},partial:{baseUrl:base,url:base},
        configured:{baseUrl:base+"/",url:base,apiKey:secret,apiSecret:secret,username:"demo",token:secret,environment:"playground"}};
      v.config.profiles[id]=Object.keys(grants).map(name=>({name}));
      v.credentials[id]=grants;
    }
  });
  const reports=await dashboard(reference);
  assert.deepEqual(await dashboard(rust),reports);
  console.log("Matched dashboard accounts, checks and provider requests across",services.length,"services");
  let checked=0;
  for(mode of ["skip","ok","denied","unavailable","limited","empty","redirect","bom","metadata","nullVersion",'email-""',"email-null","email-42"]){
    const args=["status","--json",...mode==="skip"?["--no-test"]:[]];
    const expected=await run(reference,args),actual=await run(rust,args);
    const rows=JSON.parse(expected.out).services;
    for(const id of services){
      assert.equal(rows[id].length,id==="elastic"?12:7);
      checked+=rows[id].length;
      assert.deepEqual(JSON.parse(actual.out).services[id],rows[id],mode+" "+id);
    }
    assert.equal(expected.requests.length===0,mode==="skip");
    assert.deepEqual(actual,expected,mode);
  }
  // Cross-origin checks must drop both bearer tokens and forum headers.
  mode="cross";
  const result=await run(rust,["status","--json"]);
  const anonymous=result.requests.filter(([,path])=>path.endsWith("?anonymous=1"));
  assert.equal(anonymous.length,8);
  for(const entry of anonymous)assert.deepEqual(entry.slice(2),[null,null,null,""]);
  console.log("Matched",checked,"stored-profile status rows and provider requests across",services.length,"services");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
