import {tokenVariants} from "./hub-token";
import assert from "node:assert/strict";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {existsSync,mkdtempSync,readFileSync,writeFileSync} from "node:fs";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {createInterface} from "node:readline";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"], bun=["bun","../src/index.ts"];
const phrase="synthetic key test vault";
const children:ReturnType<typeof spawn>[]=[];
const timeout=setTimeout(()=>{for(const child of children)child.kill();process.exit(1)},150000);
const fixture=()=>({...process.env,HOME:mkdtempSync("/tmp/hub-keys-"),AGENTIO_HOME:mkdtempSync("/tmp/owner-"),
  AGENTIO_PASSPHRASE:phrase,AGENTIO_KEEPALIVE_HOURS:"0",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
function cli(cmd:string[],env:ReturnType<typeof fixture>,args:string[]){
  const r=Bun.spawnSync([...cmd,...args],{env,stdin:"ignore",timeout:10000});
  return {status:r.exitCode,out:r.stdout.toString(),err:r.stderr.toString()};
}
function init(){
  const env=fixture();
  for(const args of [["vault","init","--no-migrate"],["secrets","profile","add","--profile","one"]]){
    const r=cli(rust,env,args);
    assert.equal(r.status,0,r.err);
  }
  return env;
}
// Alternate clients on one disposable vault. A CLI rotation changes the
// issued token and origin but must preserve the owner's latest settings.
async function keyLifecycle(creator:string[],editor:string[]){
  const env=init();
  const saved=async()=>{
    const path=readFileSync(env.AGENTIO_HOME+"/vault.path","utf8").trim();
    return JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase)).config.apiKeys;
  };
  const run=(cmd:string[],...args:string[])=>{
    const result=cli(cmd,env,["key",...args]);
    assert.equal(result.status,0,result.err);
    assert(!result.err.includes("agio1."));
    return result;
  };
  const first=run(creator,"create","desk","--url","https://owner.example","--all");
  const [initial]=await saved();
  const id=initial.id;
  const edit=run(editor,"update",id,"--name","build box","--profiles","secrets/one",
    "--read-only","--can-manage-profiles","--requests-per-minute","27");
  const [before]=await saved();
  assert.equal(before.name,"build box");
  assert.deepEqual(before.allowedProfiles,["secrets/one"]);
  assert(before.readOnly&&before.canManageProfiles);
  assert.equal(before.requestsPerMinute,27);
  const rotate=run(creator,"rotate",id,"--url","https://BOX.example:443/a?b=c");
  const [after]=await saved();
  const {hint,secretHash,...metadata}=after;
  assert(secretHash!==before.secretHash);
  assert.deepEqual({...metadata,hint:before.hint,secretHash:before.secretHash},before);
  const token=rotate.out.trim();
  assert(token!==first.out.trim()&&token.endsWith(hint));
  const parts=token.split(".");
  assert(parts.length===3&&parts[0]==="agio1");
  assert.deepEqual(JSON.parse(Buffer.from(parts[1],"base64url").toString()),
    {v:1,url:"https://box.example",kid:id});
  const list=run(editor,"list");
  assert(!list.out.includes(token)&&!list.out.includes(secretHash));
  assert.deepEqual(list,run(creator,"list"));
  const revoke=run(editor,"revoke",id);
  assert.equal((await saved()).length,0);
  assert.deepEqual(run(creator,"list"),run(editor,"list"));
  return [first.err,edit.out,rotate.err,revoke.out].map(text=>text.replace(id,"<id>"));
}
let count=0;
async function exercise(cmd:string[]){
  const env=init();
  const seed=Bun.spawnSync(["bun","-e",`import {updateVault} from "../src/vault/vault";await updateVault(v=>{v.config.apiKeys=[{id:"legacy",name:"migration",createdAt:"2022-01-01T00:00:00.000Z",hint:"demo",secretHash:"fixture",allowedProfiles:"*",readOnly:false,canAddProfiles:true,requestsPerMinute:0}];});`],{env});
  assert.equal(seed.exitCode,0,seed.stderr.toString());
  // JSON encoders may write a whole-number limit with a decimal point.
  // Read the same encrypted fixture through the CLI and the running hub.
  const limited=cli(rust,env,["key","create","limited","--url","https://example.test","--all","--requests-per-minute","2"]);
  assert.equal(limited.status,0,limited.err);
  const vault=readFileSync(env.AGENTIO_HOME+"/vault.path","utf8").trim();
  const plain=await decryptVault(readFileSync(vault,"utf8"),phrase);
  const encoded=plain.replace(/"requestsPerMinute":\s*2\b/,'"requestsPerMinute":2.0');
  assert.notEqual(encoded,plain);
  writeFileSync(vault,await encryptVault(encoded,phrase));
  const listing=cli(cmd,env,["key","list"]);
  assert.equal(listing.status,0,listing.err);
  const hub=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--host","127.0.0.1","--port","0","--json"],{env});
  children.push(hub);
  const lines=createInterface({input:hub.stdout!});
  const {url}=JSON.parse((await once(lines,"line"))[0]);
  let cookie="";
  const events:any[]=[];
  async function call(path:string,body?:any,method=body===undefined?"GET":"POST",status=200,token=""){
    const response=await fetch(url+path,{method,headers:{"content-type":"application/json",cookie,origin:url,...(token?{authorization:"Bearer "+token}:{})},
      body:body===undefined?undefined:JSON.stringify(body),signal:AbortSignal.timeout(6000)});
    if(response.headers.has("set-cookie"))cookie=response.headers.get("set-cookie")!.split(";")[0];
    const value=response.status===204?null:await response.json();
    assert.equal(response.status,status,method+" "+path+" "+(value?.error??""));
    assert(!JSON.stringify(value).includes("secretHash"));
    if(status>=400)events.push(value);
    return value;
  }
  const record=(key:any)=>{
    assert(!("canAddProfiles" in key));
    assert(!key.id.startsWith("-") && key.hint.length===4 && Number.isFinite(Date.parse(key.createdAt)));
    const {id,hint,createdAt,lastUsedAt,...publicFields}=key;
    events.push(publicFields);
  };
  await call("/ui/api/unlock",{passphrase:phrase});
  const keys="/ui/api/keys", create={name:"\uFEFF  lab  \uFEFF",url,allowedProfiles:["secrets/one","secrets/one"]};
  for(const invalid of [{name:"\uFEFF"},{name:"  "},{name:"😀".repeat(33)},{url:"relative"},{url:"file:///tmp"},
    {readOnly:"true"},{canManageProfiles:1},{requestsPerMinute:100001},{requestsPerMinute:1.2},
    {allowedProfiles:[]},{allowedProfiles:["secrets/gone","notes/other"]},{allowedProfiles:[1]}]){
    await call(keys,{...create,...invalid},"POST",400);
  }
  const initial=(await call(keys)).keys;
  const limitedKey=initial.find((key:any)=>key.name==="limited");
  assert.equal(limitedKey.requestsPerMinute,2);
  for(const status of [200,200,429])await call("/v1/profiles",undefined,"GET",status,limited.out.trim());
  assert.match(listing.out,/limited .*2\/min requests/);
  await call(keys+"/"+limitedKey.id,undefined,"DELETE",204);
  record(initial[0]);
  record(await call(keys+"/legacy",{name:"migrated"},"PATCH"));
  await call(keys+"/legacy",undefined,"DELETE",204);
  const first=await call(keys,create,"POST",201);
  record(first.key);
  assert.equal(first.key.name,"lab");
  assert.equal(first.key.requestsPerMinute,120);
  assert.deepEqual(first.key.allowedProfiles,["secrets/one"]);
  const variants=tokenVariants(first.token);
  for(const token of variants){
    const result=await call("/v1/profiles",undefined,"GET",200,token);
    assert.deepEqual(result.profiles.map((p:any)=>p.name),["one"]);
  }
  const path=keys+"/"+first.key.id;
  for(const patch of [{name:"edited",requestsPerMinute:0,canManageProfiles:true},{readOnly:true,requestsPerMinute:400},{allowedProfiles:"*",requestsPerMinute:null}]){
    const changed=await call(path,patch,"PATCH");
    record(changed);
    assert.deepEqual((await call(keys)).keys,[changed]);
  }
  await call(path,{name:"not saved",allowedProfiles:["absent"]},"PATCH",400);
  assert.equal((await call(keys)).keys[0].name,"edited");
  const device="/v1/device", auth="/ui/api/authorize";
  for(const invalid of [{name:"\uFEFF"},{name:""},{nameIsDefault:"yes"},{scopes:[]},{scopes:[3]},{scopes:Array(17).fill("profiles:read")},{scopes:["x","y","x"]}]){
    await call(device,{name:"client",...invalid},"POST",400);
  }
  const start=await call(device,{name:"workstation",nameIsDefault:true,replaces:variants.at(-1),scopes:["profiles:manage","profiles:read","profiles:read"]},"POST",201);
  const later=await call(device,{name:"laptop"},"POST",201);
  const code=auth+"/"+start.userCode.toLowerCase().replace("-","%20");
  const pending=await call(code);
  assert.equal(pending.replaces.id,first.key.id);
  assert.equal(pending.name,"edited");
  events.push(pending.scopes);
  const list=async()=>events.push((await call(auth)).requests.map((r:any)=>r.name));
  await list();
  const next=await call(path+"/rotate",{url});
  record(next.key);
  assert.notEqual(next.token,first.token);
  // The hub returns 401 for the first five rejected requests per minute
  // and 429 thereafter. The newly issued key must still work immediately.
  for(const [index,token] of [first.token,...variants].entries()){
    await call("/v1/profiles",undefined,"GET",index<5?401:429,token);
  }
  await call("/v1/profiles",undefined,"GET",200,next.token);
  const stale=await call(code);
  assert.equal(stale.name,"workstation");
  assert(!stale.replaces);
  await list();
  const approval=await call(code,{approve:true,url,allowedProfiles:[],readOnly:false},"POST",201);
  assert.equal(approval.replaced,null);
  assert.equal(approval.key.readOnly,true);
  record(approval.key);
  await call("/v1/profiles",undefined,"GET",200,next.token);
  await call(code,undefined,"GET",404);
  const poll=await call(device+"/token",{deviceCode:start.deviceCode});
  assert.equal(poll.key.id,approval.key.id);
  await call(device+"/token",{deviceCode:start.deviceCode},"POST",404);
  await call(auth+"/"+later.userCode,{approve:false},"POST",204);
  await call(path,undefined,"DELETE",204);
  await call(keys+"/missing",{readOnly:true},"PATCH",404);
  await call(keys+"/missing",undefined,"DELETE",404);
  await call(keys+"/missing/rotate",{url},"POST",404);
  const profile="/ui/api/profiles/secrets/one";
  for(const patch of [{},{description:4},{readOnly:"no"},{name:2},{description:"line\nbreak"},{name:"constructor"}])await call(profile,patch,"PATCH",400);
  events.push(await call(profile,{description:"  label   ",readOnly:true},"PATCH"));
  events.push(await call("/ui/api/profiles"));
  await call("/ui/api/profiles/secrets/missing",{readOnly:true},"PATCH",404);
  await call("/ui/api/profiles/secrets/missing/status",undefined,"GET",404);
  await call("/v1/profiles/secrets/one",{name:4},"PATCH",400,poll.token);
  await call("/v1/profiles/secrets/one",{readOnly:"no",credentials:{ok:true}},"PUT",400,poll.token);
  await call("/v1/profiles/secrets/missing",{credentials:{ok:true},replaceOnly:true},"PUT",404,poll.token);
  await call("/ui/api/lock",{},"POST",204);
  await call("/v1/profiles",undefined,"GET",503,poll.token);
  return events;
}
try{
  const [expected,actual]=await Promise.all([exercise(bun),exercise(rust)]);
  assert.deepEqual(actual,expected);
  console.log(expected.length+" Bun and Rust dashboard key and device response comparisons passed");
  const env=init();
  const token=cli(rust,env,["key","create","fixture","--url","https://example.test","--all"]).out.trim();
  const id=JSON.parse(Buffer.from(token.split(".")[1],"base64url").toString()).kid;
  for(const args of [
    ["list"],["create","empty","--url","https://example.test"],["create","x","--url","bad","--all"],
    ["create","y","--url","https://example.test","--profiles","notes/absent,secrets/gone"],
    ["update",id],["update",id,"--name","x".repeat(65)],["update",id,"--profiles","bad"],
    ["update",id,"--requests-per-minute","1.5"],["update",id,"--requests-per-minute","100001"],
    ["update",id,"--profiles","\uFEFFsecrets/one\uFEFF","--requests-per-minute","\uFEFF20","--name","\uFEFFbox"],
    ["update",id,"--name","\uFEFF"],["update",id,"--requests-per-minute","\u008520"],
    ["update",id,"--requests-per-minute","000"],["update",id,"--requests-per-minute","none"],
    ["update",id,"--profiles","secrets/one,secrets/one","--read-only","--no-read-only","--no-can-manage-profiles","--can-manage-profiles"],
    ["update","bad","--name","demo"],["rotate","bad","--url","https://example.test"],["revoke","bad"],["list"]]){
    const command=["key",...args];
    assert.deepEqual(cli(rust,env,command),cli(bun,env,command),command.join(" "));
    count++;
  }
  console.log(count+" CLI key comparisons passed");
  assert.deepEqual(await keyLifecycle(rust,bun),await keyLifecycle(bun,rust));
  console.log("Both CLI key creation, update, rotation, listing and revocation sequences matched");
}finally{
  clearTimeout(timeout);
  for(const child of children)child.kill();
}
