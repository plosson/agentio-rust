import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv") && process.env.RUST_TEST_BIN);
const home=mkdtempSync("/tmp/google-renewal-");
const phrase="temporary Google renewal passphrase";
const code="fixture+code/123";
let scenario="",calls:string[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=new URL(req.url).pathname;
  calls.push(path);
  if(path==="/token"){
    const form=new URLSearchParams(await req.text());
    assert.equal(form.get("code"),code);
    assert.equal(form.get("client_secret"),"test-secret");
    if(scenario==="no-token")return Response.json({refresh_token:"new-refresh"});
    if(scenario==="rejected")return Response.json({error:"invalid_grant"},{status:400});
    return Response.json({access_token:"new-access",...(scenario==="no-refresh"?{}:{refresh_token:"new-refresh"})});
  }
  assert.equal(path,"/oauth2/v2/userinfo");
  assert.equal(req.headers.get("authorization"),"Bearer new-access");
  return Response.json(scenario==="no-email"?{}:{email:"replacement@example.org"});
}});
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"test-secret",
  GOOGLE_FIXTURE:server.url.origin,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
try{
  assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
  const vault=readFileSync(home+"/vault.path","utf8").trim();
  const entry={name:"demo",readOnly:true,description:"preserved"};
  let count=0;
  for(const id of ["gmail","gdrive","gchat"]){
    const original={custom:42,scope:"old",email:"old@example.org",...(id==="gmail"
      ?{access_token:"old-access",refresh_token:"old-refresh",expiry_date:1}
      :{accessToken:"old-access",refreshToken:"old-refresh",expiryDate:1,
        ...(id==="gdrive"?{accessLevel:"full"}:{type:"oauth"})})};
    const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{[id]:[entry]}},
      credentials:{[id]:{demo:original}}}),phrase);
    async function run(native:boolean){
      calls=[];
      writeFileSync(vault,seed);
      const cmd=native?[process.env.RUST_TEST_BIN!,"--exact","google::comparison::renewal_cli","--ignored","--nocapture"]:
        ["bun","--preload","./tests/google-oauth-preload.ts","../src/index.ts","profile","reauth",id,"demo","--no-browser"];
      const child=Bun.spawn(cmd,{env:{...env,GOOGLE_SERVICE:id},stdin:Buffer.from(code+"\n"),stdout:"pipe",stderr:"pipe",timeout:12000});
      const [status,stdout,stderr]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
      const out=native?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
      const err=stderr.replace(/https:\/\/accounts\.google\.com\/\S+/,"AUTH-URL");
      assert(![code,"test-secret","old-refresh","new-access","new-refresh"].some(s=>(out+err).includes(s)));
      assert.deepEqual(calls,["rejected","no-token"].includes(scenario)?["/token"]:["/token","/oauth2/v2/userinfo"],err);
      const after=readFileSync(vault,"utf8");
      if(["rejected","no-token","no-email"].includes(scenario)){
        assert.notEqual(status,0);
        assert(after===seed,"failed sign-in changed the vault");
        return {status,out,err};
      }
      assert.equal(status,0,err);
      const data=JSON.parse(await decryptVault(after,phrase));
      assert.deepEqual(data.config.profiles[id],[entry]);
      const grant=data.credentials[id].demo;
      assert.equal(grant.email,"replacement@example.org");
      assert.equal(grant.custom,42);
      assert.equal(grant[id==="gmail"?"refresh_token":"refreshToken"],scenario==="no-refresh"?undefined:"new-refresh");
      return {status,out,err,grant};
    }
    for(scenario of ["rejected","no-token","no-email","success","no-refresh"]){
      const expected=await run(false);
      assert.deepEqual(await run(true),expected,id+" "+scenario);
      count++;
    }
  }
  console.log(count+" Google CLI renewal and encrypted vault comparisons passed");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
