import {googleCli} from "./google-terminal";
import {strict as assert} from "node:assert";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {createInterface} from "node:readline";
import {decryptVault,encryptVault} from "../../src/vault/crypto";

import {https,listener} from "./provider-https";
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const rust=["./target/release/agentio"], bun=["bun","../src/index.ts"];
const phrase="temporary hub renewal fixture";
const services=["gmail","gcal","gtasks","gchat","gdrive","gdocs","gsheets","gslides","gscript"];
const snake=(id:string)=>["gmail","gcal","gtasks"].includes(id);
const profiles:Record<string,unknown[]>={}, credentials:Record<string,Record<string,unknown>>={};
const cases=[];
for(const id of services){
  credentials[id]={};
  profiles[id]=[];
  for(const name of ["renew","typed",...(["gmail","gdrive","gchat"].includes(id)?["denied","deleted","no-refresh","edited","invalid-email","extra-data"]:[])]){
    profiles[id].push({name,readOnly:true,description:"Owner settings",custom:id});
    credentials[id][name]={custom:42,email:"old@example.org",scope:"old",
      ...(id==="gdrive"?{accessLevel:"full"}:id==="gchat"?{type:"oauth"}:{}),
      ...(snake(id)?{access_token:"old-access",refresh_token:"old-refresh",expiry_date:1}:
        {accessToken:"old-access",refreshToken:"old-refresh",expiryDate:1})};
    cases.push({id,name});
  }
}
const initial=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
async function exercise(server:string[],native:boolean){
  const home=mkdtempSync("/tmp/google-hub-"),vault=home+"/vault.enc";
  writeFileSync(home+"/vault.path",vault);
  writeFileSync(vault,initial,{mode:0o600});
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:phrase,
    AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  const daemon=spawn(server[0],[...server.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
  const exit=once(daemon,"exit"),lines=createInterface({input:daemon.stdout!});
  daemon.stderr!.resume();
  const timer=setTimeout(()=>daemon.kill("SIGKILL"),120000);
  let provider:ReturnType<typeof Bun.serve>|undefined;
  try{
    const {url}=JSON.parse((await once(lines,"line",{signal:AbortSignal.timeout(15000)}))[0]);
    const key=Bun.spawnSync([...server,"key","create","fixture","--url",url,"--all","--can-manage-profiles",
      "--requests-per-minute","unlimited"],{env,stdin:"ignore",timeout:12000});
    assert.equal(key.exitCode,0,key.stderr.toString());
    const token=key.stdout.toString().trim();
    const headers={authorization:"Bearer "+token};
    let scenario="",path="",service="";
    const calls:string[]=[];
    provider=Bun.serve({...listener,async fetch(req){
      const endpoint=new URL(req.url).pathname;
      calls.push(endpoint);
      if(endpoint==="/token"){
        const form=new URLSearchParams(await req.text());
        assert.equal(form.get("grant_type"),"authorization_code");
        assert.equal(form.get("code"),"test-code");
        if(scenario==="edited"){
          // The late credentials PUT must inherit the owner's latest metadata.
          const edit=Bun.spawnSync([...server,service,"profile","update","--profile",scenario,
            "--no-read-only","--description","Owner edit"],{env,stdin:"ignore",timeout:12000});
          assert.equal(edit.exitCode,0,edit.stderr.toString());
        }
        if(scenario==="deleted"){
          // The owner deletes the profile after the client reads it but before sign-in finishes.
          const removed=await fetch(path,{method:"DELETE",headers});
          assert.equal(removed.status,204);
        }
        if(scenario==="typed")return Response.json({access_token:12345,refresh_token:67890});
        if(scenario==="denied")return Response.json({error:"invalid_grant"},{status:400});
        return Response.json({access_token:"new-access",...(scenario==="no-refresh"?{}:{refresh_token:"new-refresh"})});
      }
      assert.equal(endpoint,"/oauth2/v2/userinfo");
      assert.equal(req.headers.get("authorization"),scenario==="typed"?"Bearer 12345":"Bearer new-access");
      if(scenario==="invalid-email")return Response.json({email:{toString:false}});
      if(scenario==="extra-data")return new Response('{"extra":1e400,"email":"renewed@example.org"}');
      return Response.json({email:"renewed@example.org"});
    }});
    const clientEnv={...env,AGENTIO_PASSPHRASE:"",AGENTIO_TOKEN:token,HOME:home+"/client",AGENTIO_HOME:home+"/client",
      AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"test-secret",...(https?{}:{GOOGLE_FIXTURE:provider.url.origin})};
    const results=[];
    for(const {id,name} of cases){
      scenario=name;
      service=id;
      path=url+"/v1/profiles/"+id+"/"+name;
      calls.length=0;
      const args=["profile","reauth",id,name,"--no-browser"];
      const cmd=googleCli(native,args);
      const child=Bun.spawn(cmd,{env:{...clientEnv,GOOGLE_ARGS:JSON.stringify(args)},stdin:Buffer.from("test-code\n"),
        stdout:"pipe",stderr:"pipe",timeout:15000});
      const [code,stdout,stderr]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
      assert(![token,"old-refresh","new-refresh","old-access","new-access","test-secret"].some(s=>(stdout+stderr).includes(s)));
      const auth=stderr.match(/https:\/\/accounts\.google\.com\/\S+/)?.[0];
      assert(auth,id+" "+name+" "+stderr);
      const scope=new URL(auth).searchParams.get("scope");
      assert(scope?.includes("userinfo.email"));
      if(id==="gdrive")assert(scope.split(" ").includes("https://www.googleapis.com/auth/drive"));
      const err=stderr.replace(auth,"AUTH-URL").replaceAll(url,"HUB");
      assert.deepEqual(calls,name==="denied"?["/token"]:["/token","/oauth2/v2/userinfo"],err);
      const success=["renew","typed","no-refresh","edited","extra-data"].includes(name);
      assert.equal(code===0,success,err);
      if(name==="deleted")assert.match(err,/no longer exists/);
      if(success)assert(stderr.includes("Stored on the vault hub at "+url));
      results.push({id,name,code,scope,err,out:native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout});
    }
    const data=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
    for(const id of services){
      const expected=profiles[id].filter((p:any)=>p.name!=="deleted").map((p:any)=>{
        if(p.name!=="edited")return p;
        const {readOnly,...rest}=p;
        return {...rest,description:"Owner edit"};
      });
      assert.deepEqual(data.config.profiles[id],expected);
      const grants=data.credentials[id];
      assert(!Object.hasOwn(grants,"deleted"));
      assert.deepEqual(grants.denied,credentials[id].denied);
      assert.deepEqual(grants["invalid-email"],credentials[id]["invalid-email"]);
      for(const name of ["renew","typed","no-refresh","edited","extra-data"]){
        if(!credentials[id][name])continue;
        const grant=grants[name];
        assert.equal(grant.custom,42);
        assert.equal(grant.email,"renewed@example.org");
        const access=name==="typed"?12345:"new-access";
        assert.equal(grant[snake(id)?"access_token":"accessToken"],access);
        assert.equal(grant[snake(id)?"refresh_token":"refreshToken"],name==="no-refresh"?undefined:name==="typed"?67890:"new-refresh");
        if(id==="gdrive")assert.equal(grant.accessLevel,"full");
        const response=await fetch(url+"/v1/profiles/"+id+"/"+name+"/credentials?refresh=false",{method:"POST",headers});
        assert.equal(response.status,200);
        const row=await response.json();
        assert.equal(row.readOnly,name!=="edited");
        assert.equal(row.credentials[snake(id)?"access_token":"accessToken"],access);
        assert(!Object.hasOwn(row.credentials,snake(id)?"refresh_token":"refreshToken"));
        assert(!JSON.stringify(row).includes("new-refresh"));
      }
    }
    assert(!existsSync(clientEnv.AGENTIO_HOME+"/vault.path"));
    console.log(native?"Rust":"Bun","client against",server[0],"hub passed",results.length,"Google renewals");
    return {results,credentials:data.credentials};
  }finally{
    provider?.stop(true);
    daemon.kill();
    await exit;
    clearTimeout(timer);
    rmSync(home,{recursive:true,force:true});
  }
}
const reference=await exercise(bun,false);
for(const server of [bun,rust])for(const native of [false,true]){
  if(server===bun&&!native)continue;
  const actual=await exercise(server,native);
  assert.deepEqual(actual.credentials,reference.credentials);
  for(const [i,result] of actual.results.entries())assert.deepEqual(result,reference.results[i]);
}
