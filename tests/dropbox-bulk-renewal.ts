import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {https,listener} from "./provider-https";
import {withDashboard} from "./with-dashboard";

assert(https);
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/dropbox-renewal-"),phrase="temporary Dropbox test vault";
const vault=home+"/vault.enc";
writeFileSync(home+"/vault.path",vault);
const profiles={dropbox:["fresh","stale","broken","expired","missing"].map(name=>({
  name,readOnly:name!=="broken",description:"Keep "+name
}))};
const original=Object.fromEntries(profiles.dropbox.slice(0,-1).map(({name})=>[name,{
  appKey:"app-"+name,accessToken:"old-"+name,refreshToken:"refresh-"+name,
  accountId:"previous-"+name,email:name+"@example.invalid",extra:"keep",
  expiryDate:name==="stale"||name==="expired"?1:Date.now()+86400000
}]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials:{dropbox:original}}),phrase);
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:phrase,
  AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const calls:string[]=[],challenges:string[]=[];
let cancel=false;
const server=Bun.serve({...listener,async fetch(req){
  const path=new URL(req.url).pathname;
  assert.equal(req.method,"POST");
  if(path==="/oauth2/token"){
    const fields=Object.fromEntries(new URLSearchParams(await req.text()));
    const name=fields.client_id.slice(4);
    if(fields.grant_type==="refresh_token"){
      calls.push("refresh "+name);
      assert.equal(fields.refresh_token,"refresh-"+name);
      if(name==="stale")return Response.json({access_token:"auto-stale",expires_in:3600});
      return Response.json({error:"invalid_grant"},{status:400});
    }
    calls.push("exchange "+name);
    assert.equal(fields.grant_type,"authorization_code");
    assert.equal(fields.code,"fixture-"+name);
    challenges.push(createHash("sha256").update(fields.code_verifier).digest("base64url"));
    if(!cancel&&name==="broken")return Response.json({error:"invalid_grant"},{status:400});
    return Response.json({access_token:"new-"+name,refresh_token:"replacement-"+name,expires_in:3600});
  }
  assert.equal(path,"/2/users/get_current_account");
  const token=req.headers.get("authorization")!.slice("Bearer ".length);
  calls.push("check "+token);
  if(["old-broken","old-expired"].includes(token))return Response.json({error_summary:"expired_access_token/"},{status:401});
  return Response.json({account_id:"id-"+token,email:token+"@example.invalid",name:{display_name:"User "+token}});
}});

async function run(cli:string[],interactive:boolean){
  writeFileSync(vault,seed,{mode:0o600});
  calls.length=challenges.length=0;
  const start=Date.now();
  const cmd=interactive?["script","-qec",cli.join(" ")+" reauth","/dev/null"]:[...cli,"reauth","--all"];
  const child=Bun.spawn(cmd,{env:{...env,TERM:"xterm"},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:20000});
  let out="",answered=0,selected=false,cursor=0;
  async function prompts(){
    for await(const part of child.stdout.pipeThrough(new TextDecoderStream())){
      out+=part;
      if(interactive&&!selected&&out.includes("Select profiles to re-authenticate:")){
        selected=true;
        await Bun.sleep(100);
        child.stdin.write("a21\r");
        await child.stdin.flush();
      }
      if(answered===2)continue;
      // Every character redraws the masked question. Wait for a new
      // account heading (or the end of the first piped prompt).
      if(answered===1){
        const marker=interactive?"Re-authenticating dropbox / expired":"\x1b[?25h";
        const next=out.indexOf(marker,cursor);
        if(next<0)continue;
        cursor=next;
      }
      const pending=out.slice(cursor).replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
      if(pending.includes("? Code Dropbox shows after you allow access")){
        cursor=out.length;
        const name=["broken","expired"][answered++];
        assert(name,out);
        child.stdin.write(cancel&&name==="expired"?"\x03":"fixture-"+name+(interactive?"\r":"\n"));
        await child.stdin.flush();
      }
    }
  }
  const [status,err]=await Promise.all([child.exited,new Response(child.stderr).text(),prompts()])
    .finally(()=>{if(child.exitCode===null)child.kill()});
  const log=(err+out).replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
  assert.equal(status,0,log);
  assert.equal(answered,2,log);
  assert.doesNotMatch(log,/fixture-|replacement-|refresh-/);
  assert.doesNotMatch(log,/Code Dropbox shows after you allow access:/);
  assert.deepEqual(calls,[
    "check old-fresh","refresh stale","check auto-stale","check old-broken","refresh broken",
    "refresh expired","exchange broken",...(cancel?["check new-broken"]:["exchange expired","check new-expired"])
  ]);
  if(cancel){
    assert.match(log,/Failed to reauth dropbox \/ expired: User force closed the prompt with SIGINT/);
    assert.match(log,/Done \(new-broken@example.invalid\)/);
  }else{
    assert.match(log,/Failed to reauth dropbox \/ broken/);
    assert.match(log,/Done \(new-expired@example.invalid\)/);
  }
  assert.equal(log.includes("Dropbox app key is missing"),!interactive);
  const links=[...log.matchAll(/https:\/\/www\.dropbox\.com\/oauth2\/authorize\?\S+/g)].map(m=>new URL(m[0]));
  assert.equal(links.length,2);
  assert.deepEqual(links.slice(0,cancel?1:2).map(url=>url.searchParams.get("code_challenge")),challenges);
  const snapshot=readFileSync(vault,"utf8");
  const data=JSON.parse(await decryptVault(snapshot,phrase));
  assert.deepEqual(data.config.profiles,profiles);
  const grants=data.credentials.dropbox;
  assert.deepEqual(grants.fresh,original.fresh);
  const unchanged=cancel?"expired":"broken",renewed=cancel?"broken":"expired";
  assert.deepEqual(grants[unchanged],original[unchanged]);
  assert.equal(grants.missing,undefined);
  assert.equal(grants.stale.accessToken,"auto-stale");
  assert.equal(grants[renewed].refreshToken,"replacement-"+renewed);
  assert.equal(grants[renewed].accountId,"id-new-"+renewed);
  for(const name of ["stale",renewed]){
    assert(grants[name].expiryDate>=start+3600000&&grants[name].expiryDate<=Date.now()+3600000);
    delete grants[name].expiryDate;
  }
  return {snapshot,result:{grants,calls:calls.slice(),links:links.map(url=>{
    url.searchParams.delete("code_challenge");
    return url.href;
  })}};
}

async function dashboard(cli:string[],snapshot:string){
  writeFileSync(vault,snapshot);
  calls.length=0;
  return withDashboard(cli,async(base,cookie)=>{
    const reports=[];
    for(const route of ["status","profiles/dropbox/expired/status","profiles/dropbox/stale/status"]){
      const response=await fetch(base+route,{headers:{cookie}});
      assert.equal(response.status,200);
      const report=await response.json();
      delete report.version;
      reports.push(report);
    }
    assert.equal(readFileSync(vault,"utf8"),snapshot);
    return {reports,calls:calls.slice()};
  },env);
}
try{
  for(const interactive of [false,true]){
    const expected=await run(bun,interactive);
    const actual=await run(rust,interactive);
    assert.deepEqual(actual.result,expected.result);
    const checked=await dashboard(bun,actual.snapshot);
    assert.deepEqual(checked.reports[0].services.dropbox.map(row=>row.status),["ok","ok","invalid","ok","no-creds"]);
    assert.deepEqual(await dashboard(rust,expected.snapshot),checked);
  }
  cancel=true;
  const interrupted=await run(bun,true);
  assert.deepEqual((await run(rust,true)).result,interrupted.result);
  console.log("Dropbox bulk renewal, terminal selection, automatic refresh and cross-CLI dashboard checks matched");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
