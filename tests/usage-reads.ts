import {strict as assert} from "node:assert";
import {Database} from "bun:sqlite";
import {existsSync,mkdtempSync,mkdirSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/usage-reads-"),config=home+"/config",plugins=home+"/plugins";
const phrase="temporary usage passphrase",secret="PRIVATE_FIXTURE";
const env={...process.env,HOSTNAME:"ignored-override",HOME:home,AGENTIO_HOME:config,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_PLUGIN_PATHS:plugins,NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const file=config+"/usage.db",vault=config+"/vault.enc";
function run(cmd:string[],args:string[]){
  const p=Bun.spawnSync([...cmd,...args],{env,stdin:"ignore",timeout:14000});
  assert.notEqual(p.exitCode,null);
  const stdout=p.stdout.toString(),stderr=p.stderr.toString();
  for(const s of [secret,phrase])assert(!(stdout+stderr).includes(s));
  return {stdout,stderr,code:p.exitCode};
}
function events(){
  if(!existsSync(file))return [];
  const db=new Database(file);
  try{
    const rows=db.query("SELECT service,profile,command,host,key_id,key_name,outcome,refreshed,version FROM events ORDER BY service,profile").all();
    assert(!JSON.stringify(rows).includes(secret));
    db.run("DELETE FROM events");
    return rows;
  }finally{db.close()}
}
let count=0;
try{
  mkdirSync(plugins);
  writeFileSync(plugins+"/sample.ts",`
export default {
  apiVersion:1,id:"sample",displayName:"Sample",description:"Credential use fixture",
  profile:{
    async setup(){return {credentials:{},suggestedProfileName:"demo"}},
    async validate(){return {valid:false,error:"expired"}},
    async reauthenticate(){return {value:"renewed"}},
    refresh:{secretFields:["refreshToken"],applies:()=>true,isStale:()=>true,
      async run(){throw Error("refresh failed")}}
  },
  commands:[{path:"show",description:"Show",examples:["agentio sample show"],async run(){return {}}}]
}`);
  assert.equal(run(rust,["vault","init","--no-migrate"]).code,0);
  const data=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
  const profiles=data.config.profiles;
  profiles.secrets=[{name:"one"},{name:"two"}];
  data.credentials.secrets={one:{values:{EXAMPLE:secret}}};
  profiles.sample=[{name:"demo"},{name:"absent"}];
  data.credentials.sample={demo:{refreshToken:secret}};
  let seed=await encryptVault(JSON.stringify(data),phrase);
  function compare(command:string,expectedCount:number){
    const args=command.split(" ");
    function exercise(cmd:string[]){
      writeFileSync(vault,seed);
      events();
      const result=run(cmd,args);
      return {events:events(),result};
    }
    const expected=exercise(reference),actual=exercise(rust);
    assert.deepEqual(actual.events,expected.events,command+" "+JSON.stringify({actual:actual.events,expected:expected.events}));
    assert.equal(expected.events.length,expectedCount,command+" "+JSON.stringify(expected));
    assert.deepEqual(actual.result,expected.result);
    count++;
  }
  compare("profile list",0);
  compare("status --json --no-test",4);
  compare("status --json",4);
  compare("status --no-test",4);
  compare("profile reauth secrets one",0);
  compare("profile reauth sample absent",1);
  compare("profile reauth sample demo",1);
  compare("sample show --profile demo",1);
  compare("reauth --all",4);
  compare("doctor",0);
  // Legacy non-object grants can be present without containing any string values.
  for(const grant of [false,0,"","legacy",[]]){
    data.credentials.secrets.two=grant;
    seed=await encryptVault(JSON.stringify(data),phrase);
    compare("secrets list --profile two",1);
  }
  delete data.credentials.secrets.two;
  profiles.spotify=[{name:"fresh"},{name:"missing"}];
  data.credentials.spotify={fresh:{authorizedAt:new Date().toISOString()}};
  seed=await encryptVault(JSON.stringify(data),phrase);
  compare("doctor",2);
  compare("status --json --no-test",6);
  // Remote status asks the hub for a grant. Only the hub records the use.
  const calls:unknown[]=[];
  const hub=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
    const path=new URL(req.url).pathname;
    if(path==="/v1/profiles")return Response.json({profiles:[{service:"secrets",name:"one",readOnly:true,hasCredentials:true}]});
    if(path!=="/v1/profiles/secrets/one/credentials")return new Response(null,{status:404});
    calls.push(["command","host","version"].map(key=>req.headers.get("x-agentio-"+key)));
    return Response.json({credentials:{values:{EXAMPLE:secret}},refreshed:false,readOnly:true});
  }});
  try{
    const token="agio1."+Buffer.from(JSON.stringify({v:1,url:hub.url.origin,kid:"fixture"})).toString("base64url")+".demo";
    async function remote(cmd:string[]){
      calls.length=0;
      const p=Bun.spawn([...cmd,"status","--json"],{env:{...env,AGENTIO_TOKEN:token},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
      const [code,out,err]=await Promise.all([p.exited,new Response(p.stdout).text(),new Response(p.stderr).text()]);
      assert.equal(code,0,err);
      assert.equal(calls.length,1);
      assert(!out.includes(secret));
      assert.deepEqual(events(),[]);
      return {out,err,headers:calls[0]};
    }
    const expected=await remote(reference);
    assert.deepEqual(await remote(rust),expected);
    count++;
  }finally{hub.stop(true)}
  console.log(count,"usage comparisons matched including status, diagnostics, failed refresh, renewal and hub headers");
}finally{rmSync(home,{recursive:true,force:true})}
