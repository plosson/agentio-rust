import assert from "node:assert/strict";
import {generateKeyPairSync,verify} from "node:crypto";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {https,listener} from "./provider-https";
import {keepalivePass} from "./with-dashboard";

assert(https);
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const home=mkdtempSync("/tmp/provider-keepalive-"),vault=home+"/vault.enc",phrase="temporary keepalive vault";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_ATLASSIAN_CLIENT_ID:"demo-id",AGENTIO_ATLASSIAN_CLIENT_SECRET:"demo-secret"};
const bun=["bun","--preload","./tests/atlassian-test-app.ts","../src/index.ts"],rust=["./target/release/agentio"];
const {privateKey,publicKey}=generateKeyPairSync("rsa",{modulusLength:2048});
const now=Date.now();
const services=["jira","confluence","dropbox","falco","revolut","spotify"];
const names=["fresh","soon","expired","unknown","denied","imported","absent"];
const profiles:any={},credentials:any={};
for(const id of services){
  profiles[id]=names.map(name=>({name,readOnly:true,description:id+" "+name}));
  credentials[id]={};
  const fields=id==="revolut"?{clientId:"demo",environment:"sandbox",redirectUri:"https://example.test/return",
    privateKey:privateKey.export({format:"pem",type:"pkcs8"})}:
    id==="spotify"?{clientId:"demo",authorizedAt:new Date(now).toISOString(),scopes:["original"],readOnly:true}:
    id==="dropbox"?{appKey:"demo"}:id==="falco"?{organizationId:"org",refreshExpiryDate:now+86400000}:
    {siteUrl:"https://example.test",cloudId:"org"};
  for(const name of names){
    if(name==="absent")continue;
    const token="private-"+id+"-"+name;
    credentials[id][name]={...fields,accessToken:"old-"+id+"-"+name,refreshToken:name==="imported"?[token]:token,
      expiryDate:name==="fresh"?now+3600000:name==="soon"?now+480000:name==="unknown"?undefined:1};
  }
}
writeFileSync(home+"/vault.path",vault);
const initial=JSON.parse(JSON.stringify({version:1,config:{profiles},credentials}));
const seed=await encryptVault(JSON.stringify(initial),phrase);
const calls:any[]=[];
const server=Bun.serve({...listener,async fetch(req){
  const u=new URL(req.url);
  const fields=req.headers.get("content-type")?.includes("application/json")?await req.json():Object.fromEntries(await req.formData());
  assert.equal(req.method,"POST");
  assert.equal(fields.grant_type,"refresh_token");
  if(fields.client_assertion){
    const [header,payload,signature]=fields.client_assertion.split(".");
    assert(verify("sha256",Buffer.from(header+"."+payload),publicKey,Buffer.from(signature,"base64url")));
    delete fields.client_assertion;
  }
  calls.push({url:u.origin+u.pathname,fields});
  const token=String(fields.refresh_token);
  if(token.endsWith("-denied"))return Response.json({error:"invalid_grant"},{status:400});
  return Response.json({access_token:"new-"+token,refresh_token:token+"-rotated",expires_in:3600,
    metadata:token.endsWith("-expired")?"x".repeat(1024*1024):undefined,
    refresh_token_expires_in:7200,token_type:"bearer"});
}});
async function pass(cmd:string[],locked:boolean){
  calls.length=0;
  const logs=await keepalivePass(cmd,env,locked,()=>assert.deepEqual(calls,[]));
  assert(!/private-|demo-secret|BEGIN PRIVATE KEY/.test(logs));
  const saved=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
  assert.deepEqual(saved.config.profiles,profiles);
  const renewed:string[]=[];
  for(const id of services)for(const name of names){
    const grant=saved.credentials[id][name];
    if(!grant?.accessToken.startsWith("new-")){
      assert.deepEqual(grant,initial.credentials[id][name]);
      continue;
    }
    const token="private-"+id+"-"+name;
    renewed.push(id+"/"+name);
    assert.equal(grant.accessToken,"new-"+token);
    assert(grant.expiryDate>=now+3600000&&grant.expiryDate<=Date.now()+3600000);
    if(id==="falco")assert.equal(grant.refreshExpiryDate-grant.expiryDate,3600000);
    delete grant.expiryDate;
    delete grant.refreshExpiryDate;
  }
  return {events:logs.match(/keepalive (?:profile|outcome)=.*/g),requests:calls.slice(),renewed,saved};
}
try{
  for(const locked of [false,true]){
    writeFileSync(vault,seed);
    const first=await pass(bun,locked);
    assert.deepEqual(first.renewed,services.flatMap(id=>names
      .filter(name=>["soon","expired","imported"].includes(name)||name==="unknown"&&!["jira","confluence"].includes(id))
      .map(name=>id+"/"+name)));
    assert.equal(first.requests.length,28);
    assert.equal(first.events?.at(-1),"keepalive outcome=pass refreshed=22 fresh=8 skipped=6 failed=6");
    const bunVault=readFileSync(vault);
    const second=await pass(bun,!locked);
    assert.deepEqual(second.saved,first.saved);
    assert.equal(second.requests.length,services.length);
    assert(second.requests.every(c=>String(c.fields.refresh_token).endsWith("-denied")));
    writeFileSync(vault,seed);
    const actual=await pass(rust,locked);
    assert.deepEqual(actual.events,first.events);
    assert.deepEqual(actual.renewed,first.renewed);
    assert.deepEqual(actual.requests,first.requests);
    assert.deepEqual(actual.saved,first.saved);
    const rustVault=readFileSync(vault);
    assert.deepEqual(await pass(rust,!locked),second);
    writeFileSync(vault,bunVault);
    assert.deepEqual(await pass(rust,!locked),second);
    writeFileSync(vault,rustVault);
    assert.deepEqual(await pass(bun,!locked),second);
  }
  console.log(services.length*names.length,"profile keepalive checks passed across locked and unlocked starts and cross-daemon restarts");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
