import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync,writeFileSync} from "node:fs";
import {metadataResponse,nestedJson} from "./nested-json";
import {encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/status-sessions-"),phrase="temporary session passphrase";
const unprintable={toString:null};
const sessions={
  "desk + café":{state:"open",account:"+12345678"},
  offline:{state:"closed",detail:""},
  connecting:{state:"connecting",detail:"retrying"},
  pairing:{state:"pairing",detail:null},
  sparse:{},denied:{},expired:{},multiline:{},empty:null,malformed:null,
  numeric:{state:"open",account:42,readOnly:1},
  unusual:{state:null,detail:["lost","connection"]},
  badState:{state:unprintable},
  badDetail:{state:"closed",detail:["lost",unprintable]},
  ignoredDetail:{state:"open",account:"Ready",detail:unprintable},
  extended:{state:"open",account:"Example",extra:"@extra@"},
  last:{state:"open",account:""},
};
const profiles=Object.keys(sessions).map(name=>({name,readOnly:name==="offline"}));
const calls:string[]=[];
let change=false,local=false,badAccount=false,count=0,failed=0;
function token(url:string){
  return "agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".demo";
}
const other=Bun.serve({hostname:"127.0.0.1",port:0,fetch(){
  calls.push("wrong hub");
  return Response.json({state:"closed"});
}});
const hub=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const path=new URL(req.url).pathname;
  assert.equal(req.headers.get("authorization"),"Bearer "+(local?"local-demo":token(hub.url.origin)));
  calls.push(req.method+" "+path);
  if(path==="/v1/profiles"){
    if(change)writeFileSync(home+"/token",token(other.url.origin));
    return Response.json({canManageProfiles:false,profiles:profiles.map(p=>({...p,service:"whatsapp",hasCredentials:true}))});
  }
  assert(path.startsWith("/v1/sessions/whatsapp/"));
  const name=decodeURIComponent(path.split("/").at(-1)!);
  if(change && local && name==="desk + café")writeFileSync(home+"/token",token(other.url.origin));
  if(name==="denied")return Response.json({code:"AUTH_FAILED",error:"Denied"},{status:401});
  if(name==="expired")return Response.json({code:"TOKEN_EXPIRED",error:"Expired"},{status:409});
  if(name==="multiline")return Response.json({code:"API_ERROR",
    error:"Busy\nSuggestion: from proxy",suggestion:"Retry"},{status:503});
  if(name==="empty")return new Response(null,{status:204});
  if(name==="malformed")return new Response("not JSON");
  if(name==="extended")return metadataResponse(sessions[name]);
  if(name==="last"&&badAccount)return Response.json({state:"open",account:[unprintable]});
  return Response.json(sessions[name]);
}});
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
async function run(binary:string[],args:string[]){
  if(local)rmSync(home+"/token",{force:true});
  else writeFileSync(home+"/token",token(hub.url.origin));
  calls.length=0;
  const c=Bun.spawn([...binary,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,out,err]=await Promise.all([c.exited,new Response(c.stdout).text(),new Response(c.stderr).text()]);
  assert.notEqual(code,null);
  assert(!out.includes("agio1.")&&!err.includes("agio1."));
  return {code,out,err,calls:[...calls]};
}
async function check(args:string[]){
  const expected=await run(reference,args),actual=await run(rust,args);
  assert(!expected.calls.includes("wrong hub"));
  if(args[0]==="status"){
    assert.equal(expected.code,badAccount&&!args.includes("--json")?1:0,expected.err);
    assert.equal(expected.calls.filter(path=>path.includes("/sessions/")).length,args.includes("--no-test")?0:profiles.length);
  }
  try{assert.deepEqual(actual,expected)}
  catch(e){failed++;console.error({local,change,args},e.message.slice(0,1700))}
  count++;
}
try{
  const credentials=Object.fromEntries(profiles.map(p=>[p.name,{}]));
  const data={version:1,config:{profiles:{whatsapp:profiles}},credentials:{whatsapp:credentials}};
  writeFileSync(home+"/vault.path",home+"/vault.enc");
  writeFileSync(home+"/vault.enc",await encryptVault(JSON.stringify(data),phrase));
  writeFileSync(home+"/daemon.json",JSON.stringify({url:hub.url.origin,pid:process.pid,token:"local-demo"}));
  for(local of [true,false]){
    for(const flags of [[],["--json"],["--no-test"],["--no-test","--json"]])await check(["status",...flags]);
    for(const name of ["desk + café","offline","sparse","numeric","unusual","empty","malformed","extended","badState","badDetail","ignoredDetail"])
      await check(["whatsapp","status","--profile",name]);
    // An open session passes account data through to JSON. Only printing
    // the account as text requires converting it to a string.
    badAccount=true;
    await check(["status"]);
    await check(["status","--json"]);
    await check(["whatsapp","status","--profile","last"]);
    badAccount=false;
  }
  // The local daemon record may carry metadata added by a newer version.
  // Both the aggregate check and a direct session call must still find it.
  local=true;
  const record=JSON.stringify({url:hub.url.origin,pid:process.pid,token:"local-demo",extra:"@extra@"});
  writeFileSync(home+"/daemon.json",record.replace('"@extra@"',nestedJson));
  await check(["status","--json"]);
  await check(["whatsapp","status","--profile","desk + café"]);
  change=true;
  for(local of [true,false])await check(["status","--json"]);
  assert.equal(failed,0);
  console.log(count,"local and remote session status comparisons including a login change passed");
}finally{hub.stop(true);other.stop(true);rmSync(home,{recursive:true,force:true})}
