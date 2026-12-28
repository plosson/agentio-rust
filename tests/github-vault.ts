import {profileDaemons,clientEnv,type RemoteProfile} from "./profile-daemons";
import {interruptedProvider} from "./interrupted-provider";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import sodium from "libsodium-wrappers";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
await sodium.ready;
const home=mkdtempSync("/tmp/github-vault-"),phrase="temporary vault test phrase";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
  AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const credentials={accessToken:"synthetic-github-token",username:"demo",email:null};
const keys=sodium.crypto_box_keypair(),format=sodium.base64_variants.ORIGINAL;
let profiles:{name:string,readOnly:boolean}[]=[],readOnly=false,deny=false,calls:string[]=[],key="",exported:any;
const badKeys:Record<string,unknown>={
  "null-response":null,"no-key":{},"null-key":{key:null},"numeric-key":{key:42},
  "empty-key":{key:""},"short-key":{key:"YWJjZA=="},"long-key":{key:"QUJD".repeat(12)},
  "unpadded-key":{key:"YWJjZA"},"invalid-character":{key:"YW JjZA=="}, "bad-padding":{key:"AB=="},
  "invalid-start":{key:"???"},"trailing-input":{key:"AA==!"},"second-key":{key:"not-base64"}
};
let badKey="";
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=new URL(req.url).pathname;
  calls.push(req.method+" "+path);
  if(path==="/v1/profiles")return Response.json({profiles:profiles.map(p=>({...p,service:"github",hasCredentials:true}))});
  if(path==="/v1/profiles/github/demo/credentials")return Response.json({credentials,readOnly});
  assert.equal(req.headers.get("authorization"),"Bearer "+credentials.accessToken);
  assert(path.startsWith("/repos/owner/repo/actions/secrets/"));
  if(req.method==="GET"&&badKey&&(badKey!=="second-key"||key))return Response.json(badKeys[badKey]);
  if(req.method==="GET")return Response.json({key_id:"fixture",key:sodium.to_base64(keys.publicKey,format)});
  if(deny&&path.endsWith("AGENTIO_CONFIG"))return Response.json({message:"Denied"},{status:403});
  if(req.method==="PUT"){
    const value=await req.json();
    assert.equal(value.key_id,"fixture");
    const plain=sodium.to_string(sodium.crypto_box_seal_open(
      sodium.from_base64(value.encrypted_value,format),keys.publicKey,keys.privateKey));
    if(path.endsWith("AGENTIO_KEY"))key=plain;
    else exported=await decryptVault(plain,key);
  }
  return new Response(null,{status:204});
}});
let cutoff="";
const broken=await interruptedProvider(async req=>{
  const path=new URL(req.url).pathname;
  assert.equal(req.headers.get("authorization"),"Bearer "+credentials.accessToken);
  calls.push(req.method+" "+path);
  const lookup=req.method==="GET";
  const complete=lookup?cutoff!=="cut-public":cutoff==="cut-second"&&path.endsWith("AGENTIO_KEY");
  const data=lookup?{key_id:"fixture",key:sodium.to_base64(keys.publicKey,format)}:{};
  return {status:cutoff==="cut-denied"&&!complete?403:200,data,complete,chunked:!complete&&cutoff==="cut-second"};
});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:server.url.origin,kid:"fixture"})).toString("base64url")+".demo";
try{
  assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
  const vault=readFileSync(home+"/vault.path","utf8").trim();
  let count=0,hubChecks=0;
  for(const mode of ["success","reader","missing","invalid","denied","ambiguous","named","cut-public","cut-first","cut-denied","cut-second",...Object.keys(badKeys)]){
    badKey=Object.hasOwn(badKeys,mode)?mode:"";
    cutoff=mode.startsWith("cut-")?mode:"";
    readOnly=mode==="reader";deny=mode==="denied";
    profiles=[{name:"demo",readOnly}];
    if(mode==="ambiguous"||mode==="named")profiles.unshift({name:"other",readOnly:true});
    const success=mode==="success"||mode==="named";
    const data={version:1,config:{profiles:{github:profiles,secrets:["tools"]},extra:{fraction:1e-7,ids:{"2":"two","10":"ten"}}},
      credentials:{github:{demo:credentials,...profiles.length===2?{other:{...credentials,accessToken:"other-token"}}:{}},secrets:{tools:{value:"synthetic-vault-value"}}}};
    // Exercise JSON.stringify order and exponent formatting, even if the
    // stored JSON came from another runtime.
    const raw=JSON.stringify(data).replace('"2":"two","10":"ten"','"10":"ten","2":"two"');
    const seed=await encryptVault(raw,phrase);
    for(const remote of [false,true])for(const op of ["install","uninstall"]){
      if(badKey&&(remote||op!=="install"))continue;
      if(cutoff&&(remote&&op==="install"||mode==="cut-public"&&op==="uninstall"))continue;
      if(remote&&deny&&op==="install")continue;
      const args=["github",op,mode==="invalid"?"broken":"owner/repo"];
      if(mode==="named")args.push("--profile","demo");
      if(mode==="missing")args.push("--profile","missing");
      async function run(native:boolean,hub?:RemoteProfile,restricted=false){
        calls=[];key="";exported=undefined;
        if(!hub)writeFileSync(vault,seed);
        const client=hub?clientEnv(hub,native?"rust":"bun",restricted):{AGENTIO_TOKEN:remote?token:""};
        const cmd=native?[process.env.RUST_TEST_BIN!,"--exact","github::comparison::signin_cli","--ignored","--nocapture"]:
          ["bun","--preload","./tests/github-signin-preload.ts","../src/index.ts",...args];
        const child=Bun.spawn(cmd,{env:{...env,...client,GH_ARGS:JSON.stringify(args),
          GH_HUB_FIXTURE:hub?.origin??server.url.origin,GH_FIXTURE:cutoff?broken.origin:server.url.origin},stdout:"pipe",stderr:"pipe",stdin:"ignore",timeout:10000});
        const [stdout,err,code]=await Promise.all([new Response(child.stdout).text(),new Response(child.stderr).text(),child.exited]);
        const out=native?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
        for(const secret of [client.AGENTIO_TOKEN,token,credentials.accessToken,"synthetic-vault-value",key])
          if(secret)assert(!(out+err).includes(secret));
        if(success&&op==="install"&&!remote)assert.equal(exported,JSON.stringify(data));
        if((remote&&op==="install")||readOnly||mode==="ambiguous")assert(!calls.some(c=>c.includes("/repos/")));
        return {code,out,err,calls};
      }
      const expected=await run(false);
      if(badKey){
        assert.equal(expected.code,1);
        assert.equal(expected.calls.length,badKey==="second-key"?3:1);
        assert.equal(expected.calls.at(-1),"GET /repos/owner/repo/actions/secrets/public-key");
        assert.equal(expected.out,"");
      }
      if(cutoff){
        assert.match(expected.err,/ECONNRESET/);
        const requests=expected.calls.filter(c=>c.includes("/repos/"));
        assert.equal(requests.length,mode==="cut-public"?1:(op==="install"?2:1)*(mode==="cut-second"?2:1));
      }
      assert.equal(expected.code===0,success&&(!remote||op==="uninstall"),JSON.stringify(expected));
      assert.deepEqual(await run(true),expected,mode+" "+op+" remote="+remote);
      count++;
      if(remote&&mode==="success"){
        writeFileSync(vault,seed);
        await profileDaemons(()=>env,["github/demo"],async hub=>{
          for(const restricted of [false,true]){
            const reference=await run(false,hub,restricted);
            assert.deepEqual(await run(true,hub,restricted),reference);
            const allowed=op==="uninstall"&&!restricted;
            assert.equal(reference.code===0,allowed);
            assert.equal(reference.calls.length,allowed?2:0);
            if(allowed)assert(reference.calls.every(c=>c.startsWith("DELETE /repos/owner/repo/actions/secrets/")));
            hubChecks++;
          }
        });
      }
    }
  }
  console.log(hubChecks+" GitHub comparisons through both daemons");
  console.log(count+" GitHub local and remote vault CLI comparisons passed");
}finally{broken.stop();server.stop(true);rmSync(home,{recursive:true,force:true})}
