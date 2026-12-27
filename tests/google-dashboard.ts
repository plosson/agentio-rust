import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
const home=mkdtempSync("/tmp/google-dashboard-"),phrase="temporary dashboard fixture";
const services=["gmail","gcal","gtasks","gchat","gdrive","gdocs","gsheets","gslides","gscript"];
const cases=["legacy","missing","fresh","stale","revoked"];
const profiles:Record<string,unknown[]>={},credentials:Record<string,Record<string,unknown>>={};
const expiry=Date.now()+3600000;
for(const id of services){
  const snake=["gmail","gcal","gtasks"].includes(id);
  profiles[id]=cases.map(name=>({name,readOnly:true}));
  credentials[id]={};
  for(const name of cases){
    const tag=id+"-"+name;
    credentials[id][name]={email:"owner@example.org",...(id==="gchat"?{type:"oauth"}:{}),
      [snake?"access_token":"accessToken"]:name==="missing"?undefined:"old-"+tag,
      [snake?"refresh_token":"refreshToken"]:"refresh-"+tag,
      [snake?"expiry_date":"expiryDate"]:name==="stale"?1:name==="fresh"?expiry:undefined};
  }
}
let calls:string[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  if(u.pathname==="/token"){
    const form=new URLSearchParams(await req.text());
    const refresh=form.get("refresh_token")!;
    calls.push(refresh);
    if(refresh.endsWith("-revoked"))return Response.json({error:"invalid_grant"},{status:400});
    return Response.json({access_token:refresh.replace("refresh-","new-"),expires_in:3600});
  }
  const access=req.headers.get("authorization")!;
  calls.push([access,decodeURIComponent(u.pathname),[...u.searchParams].sort()].join(" "));
  if(access.startsWith("Bearer old-"))return Response.json({error:{message:"Access expired"}},{status:access.endsWith("-revoked")?403:401});
  assert(access.startsWith("Bearer new-"));
  return Response.json({emailAddress:"owner@example.org",id:"owner@example.org",files:[],spaces:[]});
}});
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"test-secret",GOOGLE_FIXTURE:server.url.origin,
  NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
try{
  assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
  const vault=readFileSync(home+"/vault.path","utf8").trim();
  const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
  async function run(native:boolean,dashboard:boolean){
    calls=[];
    writeFileSync(vault,seed);
    const cmd=native?[process.env.RUST_TEST_BIN!,"--exact","status::comparison::probe_cli","--ignored","--nocapture"]:
      ["bun","--preload","./tests/google-dashboard-preload.ts","../src/index.ts"];
    async function cli(){
      const args=["status","--json"];
      const child=Bun.spawn(native?cmd:[...cmd,...args],{env:{...env,STATUS_ARGS:JSON.stringify(args)},
        stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:60000});
      const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
      assert.equal(code,0,err);
      assert(!/refresh-g|new-g|old-g/.test(out+err));
      return JSON.parse(native?out.split("BEGIN OUTPUT\n")[1]:out).services;
    }
    const rows=dashboard?await withDashboard(cmd,async(base,cookie)=>{
      const response=await fetch(base+"status",{headers:{cookie},signal:AbortSignal.timeout(60000)});
      assert.equal(response.status,200);
      const data=await response.json();
      assert(!/refresh-g|new-g|old-g/.test(JSON.stringify(data)));
      return data.services;
    },env):await cli();
    const saved=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase)).credentials;
    for(const id of services)for(const name of cases){
      const grant=saved[id][name];
      for(const field of ["expiryDate","expiry_date"])if(grant[field]>expiry)grant[field]="renewed";
    }
    return {rows,saved,calls};
  }
  for(const dashboard of [true,false]){
    const expected=await run(false,dashboard);
    const actual=await run(true,dashboard);
    for(const id of services){
      assert.deepEqual(expected.rows[id].map(row=>row.status),["ok","ok","ok","ok","invalid"],id);
      assert.match(expected.rows[id].at(-1).error,/expired, re-authenticate/);
      assert.deepEqual(actual.rows[id],expected.rows[id],id);
      assert.deepEqual(actual.saved[id],expected.saved[id],id);
      for(const name of ["legacy","missing","revoked"]){
        // The SDK probe must not replace the grant in the encrypted vault.
        assert.deepEqual(actual.saved[id][name],JSON.parse(JSON.stringify(credentials[id][name])));
      }
      for(const name of ["fresh","stale"]){
        const grant=actual.saved[id][name];
        assert.equal(grant.access_token??grant.accessToken,"new-"+id+"-"+name);
        assert.equal(grant.expiry_date??grant.expiryDate,"renewed");
      }
    }
    assert.deepEqual(actual.calls,expected.calls);
    assert.equal(actual.calls.length,services.length*12);
    console.log(services.length*cases.length+" Google "+(dashboard?"dashboard":"CLI")+" rows, provider requests and persisted grants matched Bun");
  }
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
