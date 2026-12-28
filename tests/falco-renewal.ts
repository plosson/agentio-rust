import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

import {https,listener,providerCli} from "./provider-https";
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const phrase="temporary remote renewal fixture";
const falco={userEmail:"user@example.test",userId:"u1",organizationId:"org",organizationName:"Old",
  accessToken:"old-access",refreshToken:"old-refresh",expiryDate:1,refreshExpiryDate:4102444800000};
const credentials={
  falco:{denied:falco,malformed:falco,renew:falco},
  revolut:{demo:{accessToken:"bank-access",refreshToken:"bank-refresh",privateKey:"private-fixture",environment:"sandbox"}}
};
const profiles=Object.fromEntries(Object.entries(credentials).map(([id,rows])=>
  [id,Object.keys(rows).map(name=>({name,readOnly:true,description:"Original"}))]));
const initial=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];

async function exercise(server:string[],native:boolean){
  const home=mkdtempSync("/tmp/remote-renew-"),vault=home+"/vault.enc";
  writeFileSync(home+"/vault.path",vault);
  writeFileSync(vault,initial,{mode:0o600});
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  try{
    return await withDashboard(server,async base=>{
      const url=new URL(base).origin;
      const key=Bun.spawnSync([...server,"key","create","fixture","--url",url,"--can-manage-profiles",
        "--profiles","falco/renew,falco/denied,falco/malformed,revolut/demo","--requests-per-minute","unlimited"],{env,stdin:"ignore",timeout:12000});
      assert.equal(key.exitCode,0,key.stderr.toString());
      const token=key.stdout.toString().trim();
      const results=[];
      for(const [id,rows] of Object.entries(credentials))for(const name of Object.keys(rows)){
        const calls:string[]=[];
        const provider=Bun.serve({...listener,async fetch(req){
          const path=new URL(req.url).pathname;
          calls.push(path);
          if(path==="/login"){
            const body=await req.json();
            assert.equal(body.userName,falco.userEmail);
            assert.equal(body.password,"fixture-secret");
            if(name==="denied")return Response.json({error:"invalid_credentials"},{status:401});
            if(!body.twoFaCode)return Response.json({error:"two_factor_required"},{status:401});
            assert.equal(body.twoFaCode,"478291");
            return Response.json({access_token:"new-access",refresh_token:"new-refresh",expires_in:3600,refresh_token_expires_in:7200});
          }
          if(path==="/user/me"){
            assert.equal(req.headers.get("authorization"),"Bearer new-access");
            return Response.json({id:"u1",email:falco.userEmail,firstName:"Demo",lastName:"User",
              organizations:[{name:name==="malformed"?{toString:null}:"New",id:"org",vatNumber:"BE123"}]});
          }
          return new Response(null,{status:404});
        }});
        try{
          const args=["profile","reauth",id,name,"--no-browser"];
          const fixture=!https&&native&&id==="falco";
          const cmd=id==="falco"?providerCli(native,args,"falco::comparison::fixture","falco"):
            [...(native?rust:bun),...args];
          const client={...env,AGENTIO_TOKEN:token,AGENTIO_PASSPHRASE:"",HOME:home+"/client",AGENTIO_HOME:home+"/client",
            FALCO_CASE:JSON.stringify(args),FALCO_FIXTURE:provider.url.origin,FALCO_HUB_FIXTURE:url};
          const start=Date.now();
          const child=Bun.spawn(cmd,{env:client,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:15000});
          const answers=new Map([["? Password","fixture-secret"],["? Two-factor code: ","478291"]]);
          async function capture(stream:ReadableStream<Uint8Array>){
            let text="";
            for await(const part of stream){
              text+=Buffer.from(part).toString();
              for(const [prompt,answer] of answers)if(text.includes(prompt)){
                answers.delete(prompt);
                child.stdin.write(answer+"\n");
                await child.stdin.flush();
              }
            }
            return text;
          }
          const [code,out,err]=await Promise.all([child.exited,capture(child.stdout),capture(child.stderr)]);
          assert(![token,"old-refresh","new-refresh","old-access","new-access","fixture-secret","478291",
            "bank-access","bank-refresh","private-fixture"].some(v=>(out+err).includes(v)));
          const data=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
          const grant=data.credentials[id][name];
          assert.deepEqual(data.config.profiles[id],profiles[id]);
          if(name==="renew"){
            assert.equal(code,0,err);
            assert.deepEqual(calls,["/login","/login","/user/me","/user/me"]);
            assert.equal(grant.organizationName,"New");
            assert.equal(grant.accessToken,"new-access");
            assert.equal(grant.refreshToken,"new-refresh");
            assert(grant.expiryDate>=start+3600000&&grant.expiryDate<=Date.now()+3600000);
            assert.equal(grant.refreshExpiryDate,grant.expiryDate+3600000);
            delete grant.expiryDate;
            delete grant.refreshExpiryDate;
          }else{
            assert.equal(code,id==="falco"?2:1,err);
            if(name==="malformed"){
              assert.deepEqual(calls,["/login","/login","/user/me"]);
              assert.match(err,/Could not use this profile: No default value/);
            }else assert.deepEqual(calls,id==="falco"?["/login"]:[]);
            assert.deepEqual(grant,rows[name]);
            if(id==="revolut")assert.match(err,/Run on the hub: agentio profile reauth revolut demo/);
          }
          const response=await fetch(url+"/v1/profiles/"+id+"/"+name+"/credentials?refresh=false",
            {method:"POST",headers:{authorization:"Bearer "+token}});
          assert.equal(response.status,200);
          const row=await response.json();
          assert.equal(row.readOnly,true);
          assert.equal(row.credentials.accessToken,grant.accessToken);
          assert(!("privateKey" in row.credentials||"refreshToken" in row.credentials));
          results.push({id,name,code,out:fixture?out.split("BEGIN OUTPUT\n")[1]:out,err:err.replaceAll(url,"HUB"),grant});
        }finally{provider.stop(true)}
      }
      assert(!existsSync(home+"/client/vault.path"));
      return results;
    },env);
  }finally{rmSync(home,{recursive:true,force:true})}
}
const reference=await exercise(bun,false);
for(const server of [bun,rust])for(const native of [false,true]){
  if(server===bun&&!native)continue;
  assert.deepEqual(await exercise(server,native),reference);
}
console.log("16 Falco and Revolut remote renewal checks passed");
