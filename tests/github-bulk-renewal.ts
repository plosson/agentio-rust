import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/github-bulk-"),phrase="temporary GitHub renewal fixture";
const vault=home+"/vault.enc";
writeFileSync(home+"/vault.path",vault);
const profiles={github:["healthy","declined","broken","expired","missing"].map(name=>({
  name,readOnly:name!=="broken",description:"Keep "+name
})),notes:[{name:"manual"}]};
const original=Object.fromEntries(profiles.github.filter(p=>p.name!=="missing").map(({name})=>
  [name,{accessToken:"old-"+name,username:name,email:name+"@example.invalid"}]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials:{github:original}}),phrase);
const calls:string[]=[];
const redirects=new Map<string,string>();
const provider=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  if(new URL(req.url).pathname==="/login/oauth/access_token"){
    const grant=await req.json();
    const name=grant.code.slice("answer-".length);
    assert.deepEqual(grant,{client_id:"demo-id",client_secret:"demo-secret",code:"answer-"+name,redirect_uri:redirects.get(name)});
    calls.push("exchange "+name);
    if(name==="broken")return Response.json({error:"bad_verification_code",error_description:"Code expired"},{status:400});
    return Response.json({access_token:"new-"+name});
  }
  assert.equal(new URL(req.url).pathname,"/user");
  const token=req.headers.get("authorization")!.slice("Bearer ".length);
  calls.push("check "+token);
  if(token==="old-healthy"){
    // Status consumes only login. Unused data must not start a sign-in.
    return new Response('{"login":"healthy","email":"\\ud800"}',{headers:{"content-type":"application/json"}});
  }
  if(token.startsWith("old-"))return Response.json({message:"Expired"},{status:401});
  return Response.json({login:token,email:token+"@example.invalid"});
}});
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:phrase,
  STATUS_PORT:String(provider.port),GH_FIXTURE:provider.url.origin,AGENTIO_GITHUB_CLIENT_ID:"demo-id",
  AGENTIO_GITHUB_CLIENT_SECRET:"demo-secret",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const bun=["bun","--preload","./tests/github-signin-preload.ts","../src/index.ts"];
const rust=[process.env.RUST_TEST_BIN!,"--exact","github::comparison::signin_cli","--ignored","--nocapture"];
async function run(native:boolean,args:string[]){
  calls.length=0;
  redirects.clear();
  writeFileSync(vault,seed,{mode:0o600});
  const child=Bun.spawn(native?rust:[...bun,...args],{env:{...env,GH_ARGS:JSON.stringify(args)},
    stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:20000});
  let err="",start=0;
  const prompts=async()=>{
    for await(const part of child.stderr.pipeThrough(new TextDecoderStream())){
      err+=part;
      const pending=err.slice(start);
      if(!pending.includes("? Redirect URL (or code): "))continue;
      start=err.length;
      const name=pending.match(/Re-authenticating github \/ (\w+)\.\.\./)![1];
      assert(!redirects.has(name));
      const auth=new URL(pending.match(/https:\/\/github\.com\/login\/oauth\/authorize\?\S+/)![0]);
      const redirect=auth.searchParams.get("redirect_uri")!;
      redirects.set(name,redirect);
      const url=new URL(redirect);
      url.hostname="127.0.0.1";
      url.searchParams.set("state",auth.searchParams.get("state")!);
      if(name==="declined"||name==="healthy")url.searchParams.set("error","access_denied");
      else url.searchParams.set("code","answer-"+name);
      if(name==="missing"){
        child.stdin.write(url.searchParams.get("code")+"\n");
        await child.stdin.flush();
      }else{
        const page=await fetch(url,{signal:AbortSignal.timeout(3000)});
        assert.equal(page.status,200);
        if(native)assert.equal(page.headers.get("connection"),"close");
        const html=await page.text();
        assert(html.includes(name==="declined"?"Authorization Failed":"Authorization Successful!"));
      }
    }
  };
  const [status,stdout]=await Promise.all([child.exited,new Response(child.stdout).text(),prompts()])
    .finally(()=>{if(child.exitCode===null)child.kill()});
  const out=native?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
  assert.equal(status,0,err);
  err=err.replace(/https:\/\/github\.com\/login\/oauth\/authorize\?\S+/g,"<authorize>");
  const data=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
  assert.deepEqual(data.config.profiles,profiles);
  return {prompts:[...redirects.keys()],calls:calls.slice(),out,err,grants:data.credentials.github};
}
async function dashboard(native:boolean){
  writeFileSync(vault,seed,{mode:0o600});
  calls.length=0;
  const daemon=native?[rust[0],"--exact","status::comparison::probe_cli","--ignored","--nocapture"]:bun;
  return withDashboard(daemon,async(base,cookie)=>{
    const reports=[];
    for(const route of ["status","profiles/github/healthy/status"]){
      const response=await fetch(base+route,{headers:{cookie},signal:AbortSignal.timeout(10000)});
      assert.equal(response.status,200);
      reports.push(await response.json());
    }
    assert.equal(readFileSync(vault,"utf8"),seed);
    return {reports,calls:calls.slice()};
  },env);
}
try{
  for(const args of [["reauth","--all"],["reauth"]]){
    const expected=await run(false,args);
    assert.deepEqual(expected.prompts,["declined","broken","expired","missing"]);
    assert.deepEqual(expected.calls,[
      "check old-healthy","check old-declined","check old-broken","check old-expired",
      "exchange broken","exchange expired","check new-expired","exchange missing","check new-missing"
    ]);
    assert.match(expected.err,/Skipping notes \/ manual/);
    for(const name of ["healthy","declined","broken"])assert.deepEqual(expected.grants[name],original[name]);
    for(const name of ["expired","missing"])assert.equal(expected.grants[name].accessToken,"new-"+name);
    assert.deepEqual(await run(true,args),expected);
  }
  const expected=await dashboard(false);
  assert.equal(expected.reports[1].status,"ok");
  assert.equal(expected.reports[1].info,"healthy");
  assert.deepEqual(await dashboard(true),expected);
  console.log("GitHub bulk renewal matched for failed, skipped and successful sign-ins with and without --all");
}finally{provider.stop(true);rmSync(home,{recursive:true,force:true})}
