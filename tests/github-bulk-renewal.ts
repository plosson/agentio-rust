import {strict as assert} from "node:assert";
import {mkdtempSync,readFileSync,renameSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

import {https,listener} from "./provider-https";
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
const provider=Bun.serve({...listener,async fetch(req){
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
  ...(https?{}:{STATUS_PORT:String(provider.port),GH_FIXTURE:provider.url.origin}),
  AGENTIO_GITHUB_CLIENT_ID:"demo-id",
  AGENTIO_GITHUB_CLIENT_SECRET:"demo-secret",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const bun=["bun","--preload",https?"./tests/github-registration.ts":"./tests/github-signin-preload.ts","../src/index.ts"];
const rust=https?["./target/release/agentio"]:[process.env.RUST_TEST_BIN!,"--exact","github::comparison::signin_cli","--ignored","--nocapture"];
async function run(native:boolean,args:string[],keys?:string,repair=false){
  calls.length=0;
  redirects.clear();
  writeFileSync(vault,seed,{mode:0o600});
  const expectedProfiles=structuredClone(profiles);
  const cmd=native&&!https?rust:[...(native?rust:bun),...args];
  const terminal=["script","-qec",[
    "before=$(stty -g)",cmd.join(" "),"code=$?",
    '[ "$(stty -g)" = "$before" ] || exit 99','exit "$code"',
  ].join("; "),"/dev/null"];
  const child=Bun.spawn(keys?terminal:cmd,{env:{...env,TERM:"xterm",GH_ARGS:JSON.stringify(args)},
    stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:20000});
  let err="",start=0,selected=false;
  const prompts=async()=>{
    for await(const part of (keys?child.stdout:child.stderr).pipeThrough(new TextDecoderStream())){
      err+=part;
      const pending=err.slice(start).replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
      if(keys&&!selected&&pending.includes("Select profiles to re-authenticate:")){
        assert(!pending.includes("Re-authenticating github"));
        selected=true;
        await Bun.sleep(100);
        child.stdin.write(keys);
        await child.stdin.flush();
        continue;
      }
      if(!pending.includes("? Redirect URL (or code): "))continue;
      start=err.length;
      const name=pending.match(/Re-authenticating github \/ (\w+)\.\.\./)![1];
      assert(!redirects.has(name));
      if(repair&&name==="declined"){
        // While the first sign-in is open another writer repairs both a
        // rejected grant and an empty profile, and edits only metadata on a third.
        const data=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
        for(const target of ["broken","missing"]){
          data.credentials.github[target]={accessToken:"repaired-"+target,username:target};
        }
        const profile=expectedProfiles.github.find(p=>p.name==="expired")!;
        profile.description="New label";
        profile.readOnly=false;
        data.config.profiles=expectedProfiles;
        writeFileSync(vault+".new",await encryptVault(JSON.stringify(data),phrase),{mode:0o600});
        renameSync(vault+".new",vault);
      }
      const auth=new URL(pending.match(/https:\/\/github\.com\/login\/oauth\/authorize\?\S+/)![0]);
      const redirect=auth.searchParams.get("redirect_uri")!;
      redirects.set(name,redirect);
      const url=new URL(redirect);
      url.hostname=name==="expired"?"[::1]":"127.0.0.1";
      url.searchParams.set("state",auth.searchParams.get("state")!);
      if(name==="declined"||name==="healthy")url.searchParams.set("error","access_denied");
      else url.searchParams.set("code","answer-"+name);
      if(name==="missing"){
        child.stdin.write(url.searchParams.get("code")+(keys?"\r":"\n"));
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
  const [status,stdout]=await Promise.all([child.exited,new Response(keys?child.stderr:child.stdout).text(),prompts()])
    .finally(()=>{if(child.exitCode===null)child.kill()});
  const out=keys?stdout:native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
  const cancelled=keys==="\x03"||keys==="a\r";
  assert.equal(status,cancelled?1:0,err);
  if(keys){
    assert(selected);
    if(cancelled){
      assert.equal(readFileSync(vault,"utf8"),seed);
      assert(!err.includes("Done."));
      assert(err.includes(keys==="\x03"?"User force closed the prompt with SIGINT":"At least one option must be selected"));
    }else{
      assert(err.includes("Done."));
      assert(err.includes("Failed to reauth github / broken"));
      assert(!err.includes("Skipping notes / manual"));
    }
    // A browser callback closes the paste question without Enter. A
    // manually submitted code moves the completion message to a new line.
    const plain=err.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
    if(!cancelled){
      assert.match(plain,/Redirect URL \(or code\): +Done \(new-expired\)/);
      assert.match(plain,/[\r\n] +Done \(new-missing\)/);
    }
    err=plain.split(/[\r\n]+/).map(line=>line.trim())
      .filter(line=>/^(Failed to reauth|Re-authenticating|Done|\? Redirect URL)/.test(line)).join("\n");
  }
  err=err.replace(/https:\/\/github\.com\/login\/oauth\/authorize\?\S+/g,"<authorize>");
  const data=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
  assert.deepEqual(data.config.profiles,expectedProfiles);
  return {prompts:[...redirects.keys()],calls:calls.slice(),out,err,grants:data.credentials.github};
}
async function dashboard(native:boolean,snapshot=seed){
  writeFileSync(vault,snapshot,{mode:0o600});
  calls.length=0;
  const daemon=!native?bun:https?rust:[rust[0],"--exact","status::comparison::probe_cli","--ignored","--nocapture"];
  return withDashboard(daemon,async(base,cookie)=>{
    const reports=[];
    for(const route of ["status","profiles/github/healthy/status"]){
      const response=await fetch(base+route,{headers:{cookie},signal:AbortSignal.timeout(10000)});
      assert.equal(response.status,200);
      const report=await response.json();
      if(route==="status"){
        // The packaged test uses the unmodified upstream release.
        const version=native?Bun.TOML.parse(readFileSync("Cargo.toml","utf8")).package.version:
          JSON.parse(readFileSync("../package.json","utf8")).version;
        assert.equal(report.version,version);
        delete report.version;
      }
      reports.push(report);
    }
    assert.equal(readFileSync(vault,"utf8"),snapshot);
    return {reports,calls:calls.slice()};
  },env);
}
try{
  const concurrent=await run(true,["reauth","--all"],undefined,true);
  assert.deepEqual(concurrent.prompts,["declined","expired"]);
  for(const name of ["broken","missing"]){
    assert.equal(concurrent.grants[name].accessToken,"repaired-"+name);
    assert(concurrent.err.includes("Failed to reauth github / "+name+": Profile changed since validation"));
    assert(!concurrent.err.includes("repaired-"+name));
  }
  assert.equal(concurrent.grants.expired.accessToken,"new-expired");
  assert.deepEqual(concurrent.calls,["check old-healthy","check old-declined","check old-broken","check old-expired",
    "exchange expired","check new-expired"]);
  console.log("Bulk renewal preserved concurrently repaired grants and retained metadata-only edits");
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
  // The checked set must drive the actual hooks in profile order even
  // when the user selected them in reverse order. A failed exchange must
  // not stop the next browser callback or the final pasted response.
  for(const keys of ["a432\r","a\r","\x03"]){
    const expected=await run(false,["reauth"],keys);
    const fromBun=readFileSync(vault,"utf8");
    const chosen=keys==="a432\r";
    assert.deepEqual(expected.prompts,chosen?["broken","expired","missing"]:[]);
    assert.deepEqual(expected.calls,[
      "check old-healthy","check old-declined","check old-broken","check old-expired",
      ...(chosen?["exchange broken","exchange expired","check new-expired","exchange missing","check new-missing"]:[])
    ]);
    if(chosen){
      for(const name of ["healthy","declined","broken"])assert.deepEqual(expected.grants[name],original[name]);
      for(const name of ["expired","missing"])assert.equal(expected.grants[name].accessToken,"new-"+name);
    }
    assert.deepEqual(await run(true,["reauth"],keys),expected);
    if(chosen){
      // Each daemon reads the vault written by the opposite CLI.
      const fromRust=readFileSync(vault,"utf8");
      const checked=await dashboard(false,fromRust);
      assert.deepEqual(checked.calls,["check old-healthy","check old-declined","check old-broken",
        "check new-expired","check new-missing","check old-healthy"]);
      assert.deepEqual(checked.reports[0].services.github.map(row=>[row.profile,row.status]),[
        ["healthy","ok"],["declined","invalid"],["broken","invalid"],["expired","ok"],["missing","ok"]
      ]);
      assert.deepEqual(await dashboard(true,fromBun),checked);
    }
  }
  const expected=await dashboard(false);
  assert.equal(expected.reports[1].status,"ok");
  assert.equal(expected.reports[1].info,"healthy");
  assert.deepEqual(await dashboard(true),expected);
  console.log("GitHub bulk renewal matched for pipes, --all, terminal selection, cancellation and cross-CLI dashboard checks");
}finally{provider.stop(true);rmSync(home,{recursive:true,force:true})}
