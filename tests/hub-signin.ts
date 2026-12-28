import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv") && process.env.RUST_TEST_BIN);
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const phrase="temporary hub sign-in fixture";
const services=["github","dropbox","picsi"];
const cases=["renew","denied","edited","deleted","reader"];
const profiles=Object.fromEntries(services.map(id=>[id,cases.map(name=>({name,readOnly:true,description:"Original"}))]));
const credentials=Object.fromEntries(services.map(id=>[id,Object.fromEntries(cases.map(name=>[name,id==="picsi"?
  {token:"old-session",name:"Previous",email:"old@example.org"}:{
  accessToken:"old-access",email:"old@example.org",...(id==="github"?{username:"previous"}:
    {refreshToken:"old-refresh",appKey:"test-app",expiryDate:1,accountId:"previous",custom:42})
}]))]));
const initial=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
const rust=["./target/release/agentio"], bun=["bun","../src/index.ts"];

async function exercise(server:string[],native:boolean){
  const home=mkdtempSync("/tmp/hub-signin-"),vault=home+"/vault.enc";
  writeFileSync(home+"/vault.path",vault);
  writeFileSync(vault,initial,{mode:0o600});
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  try{
    return await withDashboard(server,async(base,cookie)=>{
      const url=new URL(base).origin;
      function owner(...args:string[]){
        const result=Bun.spawnSync([...server,...args],{env,stdin:"ignore",timeout:12000});
        assert.equal(result.exitCode,0,result.stderr.toString());
        return result.stdout.toString().trim();
      }
      const create=["--url",url,"--all","--requests-per-minute","unlimited"];
      const manager=owner("key","create","manager",...create,"--can-manage-profiles");
      const reader=owner("key","create","reader",...create);
      const results=[];
      for(const id of services)for(const name of cases){
        const github=id==="github", picsi=id==="picsi", prefix=github?"GH":id.toUpperCase();
        const exchange=github?"/login/oauth/access_token":"/oauth2/token";
        const identity=picsi?"/user/info":github?"/user":"/2/users/get_current_account";
        const calls:string[]=[];
        let challenge="";
        const provider=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
          const endpoint=new URL(req.url).pathname;
          calls.push(endpoint);
          if(picsi||endpoint===exchange){
            if(picsi){
              assert.equal(endpoint,identity);
              assert.equal(req.headers.get("uk"),"new-session");
              assert.equal(req.headers.get("authorization"),null);
            }else{
              assert.equal(req.method,"POST");
              const fields=github?await req.json():Object.fromEntries(new URLSearchParams(await req.text()));
              assert.equal(fields.code,"fixture-code");
              assert.equal(fields.client_id,github?"demo-id":"test-app");
              if(!github)challenge=createHash("sha256").update(fields.code_verifier).digest("base64url");
            }
            // Race an owner operation against the client's pending sign-in.
            if(name==="edited")owner(id,"profile","update","--profile",name,"--no-read-only","--description","Owner edit");
            if(name==="deleted"){
              const removed=await fetch(url+"/v1/profiles/"+id+"/"+name,{method:"DELETE",headers:{authorization:"Bearer "+manager}});
              assert.equal(removed.status,204);
            }
            if(picsi)return Response.json(name==="denied"?{code:90401,message:"Rejected new-session"}:
              {code:0,data:{uid:123,name:"New User",email:"next@example.org",creditsAll:10,creditsRemain:5}});
            if(name==="denied")return Response.json({error:"invalid_grant"},{status:400});
            return Response.json({access_token:"new-access",...(!github?{refresh_token:"new-refresh",expires_in:3600}:{})});
          }
          assert.equal(endpoint,identity);
          assert.equal(req.headers.get("authorization"),"Bearer new-access");
          return Response.json({email:"next@example.org",...(github?{login:"next"}:{account_id:"replacement",name:{display_name:"New User"}})});
        }});
        try{
          const args=["profile","reauth",id,name,"--no-browser"];
          const cmd=native?[process.env.RUST_TEST_BIN!,"--exact",id+"::comparison::signin_cli","--ignored","--nocapture"]:
            ["bun","--preload","./tests/"+id+"-signin-preload.ts","../src/index.ts",...args];
          const client={...env,AGENTIO_TOKEN:name==="reader"?reader:manager,AGENTIO_PASSPHRASE:"",
            HOME:home+"/client",AGENTIO_HOME:home+"/client",AGENTIO_GITHUB_CLIENT_ID:"demo-id",AGENTIO_GITHUB_CLIENT_SECRET:"demo-secret",
            [prefix+"_ARGS"]:JSON.stringify(args),[prefix+"_FIXTURE"]:provider.url.origin,[prefix+"_HUB_FIXTURE"]:url};
          const start=Date.now();
          const child=Bun.spawn(cmd,{env:client,stdin:Buffer.from(picsi?"new-session\n":"fixture-code\n"),stdout:"pipe",stderr:"pipe",timeout:15000});
          const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
          assert(![reader,manager,"old-session","new-session","old-refresh","new-refresh","old-access","new-access","demo-secret","fixture-code"].some(v=>(out+err).includes(v)));
          const success=name==="renew"||name==="edited";
          assert.equal(code===0,success,id+" "+name+" "+err);
          assert.deepEqual(calls,name==="reader"?[]:picsi?[identity]:name==="denied"?[exchange]:[exchange,identity],err);
          const link=err.match(/https:\/\/(?:github\.com|www\.dropbox\.com)\/\S+/)?.[0];
          assert.equal(!!link,!picsi&&name!=="reader",err);
          const params=link?new URL(link).searchParams:undefined;
          if(link&&!github)assert.equal(params!.get("code_challenge"),challenge);
          if(success)assert(err.includes("Stored on the vault hub at "+url));
          if(name==="deleted")assert.match(err,/no longer exists/);
          const data=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
          const grant=data.credentials[id][name];
          const profile=data.config.profiles[id].find((p:any)=>p.name===name);
          if(name==="deleted"){
            assert.equal(profile,undefined);
            assert.equal(grant,undefined);
          }else{
            assert.deepEqual(profile,name==="edited"?{name,description:"Owner edit"}:{name,description:"Original",readOnly:true});
            if(!success)assert.deepEqual(grant,credentials[id][name]);
            else{
              if(picsi)assert.deepEqual(grant,{token:"new-session",name:"New User",email:"next@example.org"});
              else assert.equal(grant.accessToken,"new-access");
              assert.equal(grant.email,"next@example.org");
              // The next client should see the replacement immediately, but
              // the daemon retains sole custody of the Dropbox refresh token.
              const response=await fetch(url+"/v1/profiles/"+id+"/"+name+"/credentials?refresh=false",
                {method:"POST",headers:{authorization:"Bearer "+reader}});
              assert.equal(response.status,200);
              const row=await response.json();
              assert.equal(row.readOnly,name!=="edited");
              if(picsi)assert.deepEqual(row.credentials,grant);
              else assert.equal(row.credentials.accessToken,grant.accessToken);
              assert(!JSON.stringify(row).includes("new-refresh"));
              if(github)assert.equal(grant.username,"next");
              else if(!picsi){
                assert.equal(grant.accountId,"replacement");
                assert.equal(grant.refreshToken,"new-refresh");
                assert.equal(grant.custom,42);
                assert(grant.expiryDate>=start+3600000&&grant.expiryDate<=Date.now()+3600000);
                delete grant.expiryDate;
              }
            }
          }
          results.push({id,name,code,out:native?out.split("BEGIN OUTPUT\n")[1]:out,scope:params?.get("scope"),
            err:(link?err.replace(link,"AUTH-URL"):err).replaceAll(url,"HUB"),grant});
        }finally{provider.stop(true)}
      }
      const response=await fetch(base+"status?test=false",{headers:{cookie}});
      assert.equal(response.status,200);
      const status=await response.json();
      for(const id of services)assert.deepEqual(status.services[id].map((p:any)=>p.profile).sort(),cases.filter(n=>n!=="deleted").sort());
      assert(!existsSync(home+"/client/vault.path"));
      for(const row of status.services.picsi){
        assert.equal(row.account,["renew","edited"].includes(row.profile)?"next@example.org":"old@example.org");
      }
      console.log(native?"Rust":"Bun","client against",server[0],"hub passed",results.length,"GitHub, Dropbox and Picsi renewals");
      return results;
    },env);
  }finally{rmSync(home,{recursive:true,force:true})}
}
const reference=await exercise(bun,false);
for(const server of [bun,rust])for(const native of [false,true]){
  if(server===bun&&!native)continue;
  assert.deepEqual(await exercise(server,native),reference);
}
