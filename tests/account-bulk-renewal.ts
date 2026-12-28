import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
import {https,listener} from "./provider-https";

assert(https);
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/account-bulk-"),phrase="temporary team vault",vault=home+"/vault.enc";
writeFileSync(home+"/vault.path",vault);
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_KEEPALIVE_HOURS:"0",NODE_ENV:"test",TERM:"xterm"};
const bun=["bun","../src/index.ts"],rust=["./target/release/agentio"];
const services=["chatgpt","claude"];
const profiles=Object.fromEntries(services.map(service=>[service,["team","next"].map(name=>({
  name,readOnly:name==="team",description:service+" "+name
}))]));
const credentials=Object.fromEntries(services.map(id=>[id,Object.fromEntries(profiles[id].map(({name})=>[name,{
  model:id+"-"+name,email:"old@example.invalid",refreshToken:"previous-"+id+"-"+name,expiresAt:1,
  ...(id==="chatgpt"?{kind:"chatgpt",accountId:"old",accessToken:"old-access"}:{kind:"account",token:"sk-ant-oat-old"})
}]))]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
const jwt=(v:object)=>"fixture."+Buffer.from(JSON.stringify(v)).toString("base64url")+".test";
const calls:string[]=[],requests=new Map<string,URLSearchParams>();
const server=Bun.serve({...listener,async fetch(req){
  const u=new URL(req.url);
  const id=u.hostname==="auth.openai.com"?"chatgpt":"claude";
  assert.equal(u.pathname,id==="chatgpt"?"/oauth/token":"/v1/oauth/token");
  const body=req.headers.get("content-type")==="application/json"?await req.json():Object.fromEntries(new URLSearchParams(await req.text()));
  if(body.grant_type==="refresh_token"){
    calls.push("refresh "+body.refresh_token);
    return Response.json({error:"invalid_grant"},{status:401});
  }
  assert.equal(body.grant_type,"authorization_code");
  const tag=body.code.slice("answer-".length);
  assert(tag.startsWith(id+"-"));
  const params=requests.get(tag)!;
  assert.equal(body.client_id,params.get("client_id"));
  assert.equal(body.redirect_uri,params.get("redirect_uri"));
  assert.equal(createHash("sha256").update(body.code_verifier).digest("base64url"),params.get("code_challenge"));
  if(id==="claude")assert.equal(body.state,params.get("state"));
  calls.push("exchange "+tag);
  const email=tag+"@example.invalid";
  return Response.json({refresh_token:"replacement-"+tag,...(id==="chatgpt"?{
    access_token:jwt({exp:2100000000}),id_token:jwt({email,"https://api.openai.com/auth":{chatgpt_account_id:tag}})
  }:{access_token:"sk-ant-oat-"+tag,account:{email_address:email},expires_in:3600})});
}});

async function run(cli:string[],phase:"terminal"|"pipe"|"retry"|"valid"){
  const terminal=phase==="terminal";
  const first=terminal||phase==="pipe";
  const start=Date.now();
  const before=readFileSync(vault,"utf8");
  const original=JSON.parse(await decryptVault(before,phrase)).credentials;
  calls.length=0;
  requests.clear();
  const args=terminal?["script","-qec",[
    "before=$(stty -g)",cli.join(" ")+" reauth","code=$?",
    '[ "$(stty -g)" = "$before" ] || exit 99','exit "$code"'
  ].join("; "),"/dev/null"]:[...cli,"reauth","--all"];
  const child=Bun.spawn(args,{env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:18000});
  let log="",cursor=0,selected=false;
  const links:string[]=[];
  async function prompts(stream:ReadableStream<Uint8Array>){
    for await(const part of stream.pipeThrough(new TextDecoderStream())){
      log+=part;
      const pending=log.slice(cursor).replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
      if(terminal&&!selected&&pending.includes("Select profiles to re-authenticate:")){
        selected=true;
        await Bun.sleep(100);
        child.stdin.write("\r");
        await child.stdin.flush();
      }
      const match=pending.match(/again for (claude|chatgpt) \/ (team|next)\.\.\./);
      if(!match)continue;
      const [,id,name]=match,tag=id+"-"+name;
      if(!pending.includes(id==="claude"?"Code shown after signing in":"Redirect URL (or code):"))continue;
      const address=pending.match(/https:\/\/(?:auth.openai.com|claude.com)\/\S+/)?.[0];
      // The hidden prompt uses stdout and can arrive before the link on stderr.
      if(!address)continue;
      cursor=log.length;
      const link=new URL(address);
      const params=link.searchParams;
      const state=params.get("state")!;
      assert(state&&params.get("code_challenge"));
      assert(!requests.has(tag));
      requests.set(tag,new URLSearchParams(params));
      const cancel=first&&name==="team";
      if(id==="chatgpt"){
        if(first){
          // A paste in progress must not leak into the following hidden prompt.
          // Ctrl+C closes the terminal question but leaves the callback active.
          child.stdin.write(terminal&&cancel?"\x03":"unfinished");
          await child.stdin.flush();
          await Bun.sleep(100);
        }
        const callback=new URL(params.get("redirect_uri")!);
        assert.equal(callback.href,"http://localhost:1455/auth/callback");
        callback.searchParams.set("state",state);
        if(cancel)callback.searchParams.set("error","access_denied");
        else callback.searchParams.set("code","answer-"+tag);
        const page=await fetch(callback,{signal:AbortSignal.timeout(3000)});
        assert.equal(page.status,200);
        assert((await page.text()).includes(cancel?"Authorization Failed":"Authorization Successful!"));
      }else{
        await Bun.sleep(80);
        // No part of a cancelled paste may answer the next profile.
        child.stdin.write(cancel?(terminal?"\x03":"\x03stale\n"):"answer-"+tag+"#"+state+(terminal?"\r":"\n"));
        await child.stdin.flush();
      }
      params.delete("state");
      params.delete("code_challenge");
      params.sort();
      links.push(link.href);
    }
  }
  const [status]=await Promise.all([child.exited,prompts(child.stdout),prompts(child.stderr)])
    .finally(()=>{if(child.exitCode===null)child.kill()});
  log=log.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
  assert.equal(status,0,phase);
  assert.doesNotMatch(log,/answer-|previous-|replacement-|sk-ant-oat-/);
  if(terminal)assert.match(log,/Failed to reauth claude \/ team: User force closed the prompt with SIGINT/);
  assert.equal(links.length,first?4:phase==="retry"?2:0);
  const after=readFileSync(vault,"utf8");
  const data=JSON.parse(await decryptVault(after,phrase));
  assert.deepEqual(data.config.profiles,profiles);
  if(phase==="valid"){
    assert.equal(before,after);
    assert(log.includes("All profiles are valid."));
    assert.deepEqual(calls,[]);
  }
  for(const id of services)for(const {name} of profiles[id]){
    const tag=id+"-"+name,grant=data.credentials[id][name];
    const failed=first&&name==="team";
    assert.equal(log.includes("Failed to reauth "+id+" / "+name),failed);
    assert.equal(calls.includes("exchange "+tag),first?!failed:phase==="retry"&&name==="team");
    assert.equal(grant.model,tag);
    if(failed||phase==="valid"||phase==="retry"&&name==="next")assert.deepEqual(grant,original[id][name]);
    else{
      assert.equal(grant.refreshToken,"replacement-"+tag);
      assert.equal(grant.email,tag+"@example.invalid");
      if(id==="claude")assert(grant.expiresAt>=start+3600000&&grant.expiresAt<=Date.now()+3600000);
      else assert.equal(grant.accountId,tag);
    }
    if(id==="claude"&&!failed)delete grant.expiresAt;
  }
  return {calls:calls.slice(),links,errors:log.match(/Failed to reauth [^\r\n]+/g)??[],credentials:data.credentials};
}
async function exercise(first:string[],second:string[],phase:"terminal"|"pipe"){
  writeFileSync(vault,seed,{mode:0o600});
  return [await run(first,phase),await run(second,"retry"),await run(first,"valid")];
}
try{
  for(const phase of ["pipe","terminal"] as const){
    const reference=await exercise(bun,rust,phase);
    assert.deepEqual(await exercise(rust,bun,phase),reference);
  }
  console.log("ChatGPT and Claude bulk sign-in, interruption, terminal restoration and cross-CLI retries matched");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
