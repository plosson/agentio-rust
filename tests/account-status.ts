import {withDashboard} from "./with-dashboard";
import assert from "node:assert/strict";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
import {metadataResponse} from "./nested-json";
import {https,listener,providerCli} from "./provider-https";
const home=mkdtempSync("/tmp/account-status-"),phrase="temporary account probes";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
  AGENTIO_TOKEN:"",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const services=["github","slack","dropbox","spotify","revolut","jira","confluence","falco","jev","picsi","higgsfield"];
const scenarios=["normal","redirect303","redirect307","unicode","padded","missing","blank","nil","false","number","array","object","empty","zero","null","bad","denied","forbidden","deniedNull","limited"];
const additional:Record<string,string[]>={
  github:["userMetadata","rejectedMetadata"],
  dropbox:["accountMetadata","denialMetadata","invalidEmail","invalidType","unusedName"],
  spotify:["expired","legacy","numericYear","warning","badDate","emptyIdentity","missingIdentity"],
  slack:["missingScope","revoked","inactive","unusedAccountFields","revokedWithMetadata"],
  jira:["fallback","siteOnly","identityMetadata","emailMetadata","unusedEmail","brokenIdentity"],
  revolut:["none","mixed","currencyMetadata","brokenAccount"],
  falco:["noOrg","otherOrg","nullOrg","noOrgs","badOrgs","nullOrgs","noEmail"],
  picsi:["bom","large","small","micro","noAccount","expiredSession","paddedSession","invalidSession"],
  jev:["bom","customModel","modelNumber","noAnswer","largeUsage","invalidAnswer"],
  higgsfield:["notFound","unavailable","bom"],
};
const cases=(service:string)=>scenarios.concat(additional[service]??[],
  service==="picsi"?[]:["importedToken"],
  ["slack","falco","higgsfield"].includes(service)?["nullToken","absentToken"]:[]);
const profiles:any[]=[],credentials:any={},config:any={profiles:{}};
for(const service of services){
  credentials[service]={};
  config.profiles[service]=[];
  for(const name of cases(service)){
    const token="synthetic-"+service+"-"+name;
    const profile={name,readOnly:true};
    profiles.push({service,...profile,hasCredentials:true});
    config.profiles[service].push(profile);
    // Imported vaults can contain a JSON value where setup writes a string.
    // Compare the actual request headers, including the service-specific prefix.
    const stored=(value:string)=>name==="importedToken"?[value]:
      name==="nullToken"?null:name==="absentToken"?undefined:value;
    const common={accessToken:stored(token),expiryDate:Date.now()+3600000};
    credentials[service][name]=service==="slack"?{type:"token",token:stored(token)}:
      service==="falco"?{...common,organizationId:"org"}:
      service==="jev"?{apiKey:stored(token),model:name==="modelNumber"?123:name==="customModel"?"custom":undefined}:
      service==="picsi"?{token:name==="paddedSession"?"\ufeff"+token+"\ufeff":name==="invalidSession"?"\u0085"+token:token}:
      service==="higgsfield"?{key:stored(name==="bom"?token:"fixture-id:"+token)}:
      service==="spotify"?{...common,authorizedAt:name==="badDate"?"invalid":
        name==="legacy"?"Thu Jan 02 2020 10:00:00 GMT+0100 (Central European Standard Time)":
        name==="numericYear"?2020:
        new Date(Date.now()-({expired:190,warning:177}[name]??0)*86400000).toISOString()}:
      service==="revolut"?{...common,environment:"sandbox"}:
      ["jira","confluence"].includes(service)?{...common,cloudId:"cloud",siteUrl:"https://site.example"}:common;
  }
}
let calls:any[]=[];
const server=Bun.serve({...listener,async fetch(req){
  const url=new URL(req.url);
  // The injected mode gives Spotify and Revolut a synthetic API root.
  const path=url.hostname==="api.spotify.com"&&url.pathname==="/v1/me"?"/me":
    url.hostname==="sandbox-b2b.revolut.com"?"/sandbox"+url.pathname:url.pathname;
  const credential=req.headers.get("authorization")??req.headers.get("uk");
  calls.push([req.method,url.pathname+url.search,await req.text(),credential,url.hostname]);
  if(path==="/v1/profiles")return Response.json({profiles});
  if(path.startsWith("/v1/profiles/")){
    const [,,,service,name]=path.split("/");
    return Response.json({credentials:credentials[service][name],readOnly:true});
  }
  const service={"/user/me":"falco","/user/info":"picsi","/v1/systemone":"jev",
    "/requests/00000000-0000-0000-0000-000000000000/status":"higgsfield","/me":"spotify","/sandbox/api/1.0/accounts":"revolut",
    "/ex/jira/cloud/rest/api/3/myself":"jira","/ex/jira/cloud/rest/api/3/project/search":"jira",
    "/ex/confluence/cloud/wiki/api/v2/spaces":"confluence","/user":"github","/api/auth.test":"slack","/2/users/get_current_account":"dropbox"}[path];
  const auth=credential!;
  if((service==="falco"&&auth==="Bearer")||
    (service==="slack"&&["Bearer null","Bearer undefined"].includes(auth))||
    (service==="higgsfield"&&["Key null","Key undefined"].includes(auth))){
    return Response.json({message:"Rejected",ok:false,error:"not_authed"},{status:401});
  }
  const name=auth.split("-").at(-1)!;
  const prefix=service==="picsi"?"":service==="higgsfield"?(name==="bom"?"Key ":"Key fixture-id:"):"Bearer ";
  assert.equal(auth,prefix+"synthetic-"+service+"-"+name);
  if(name.startsWith("redirect")&&!url.searchParams.has("follow")){
    return new Response(null,{status:Number(name.slice(8)),headers:{location:"?follow=1"}});
  }
  if(name==="expired")throw Error("Expired Spotify grant reached provider");
  if(name==="missingScope")return Response.json({ok:false,error:"missing_scope",needed:"users:read"});
  if(name==="revoked")return Response.json({ok:false,error:"token_revoked"});
  if(name==="unusedAccountFields")return metadataResponse({ok:true,user:"alice",team:"Engineering",user_id:"@extra@",url:"unused\ud800"});
  if(name==="revokedWithMetadata")return metadataResponse({ok:false,error:"token_revoked",user:"@extra@",team:"@extra@"});
  if(name==="inactive")return Response.json({ok:false,error:"account_inactive"});
  if(name==="emptyIdentity")return Response.json({display_name:"",id:""});
  if(name==="missingIdentity"||name==="siteOnly")return Response.json({});
  if(name==="fallback"&&path.endsWith("/myself"))return new Response(null,{status:403});
  if(name==="identityMetadata")return metadataResponse({displayName:"Alice",avatarUrls:"@extra@"});
  if(name==="emailMetadata")return metadataResponse({displayName:"",emailAddress:"me@example.org",groups:"@extra@"});
  if(name==="unusedEmail")return metadataResponse({displayName:"Bob",emailAddress:"@extra@"});
  if(name==="currencyMetadata")return metadataResponse([{currency:"USD",balance:"@extra@"},{currency:"EUR",extra:"@extra@"}]);
  if(name==="brokenIdentity")return new Response('{"displayName":"Alice","groups":[1,]}');
  if(name==="brokenAccount")return new Response('[{"currency":"USD","extra":[1,]}]');
  if(name==="none")return Response.json([]);
  if(name==="mixed")return Response.json([{}, {currency:null}, {},{currency:""},{currency:"USD"},{currency:["USD"]},{currency:10},{currency:"10"}]);
  if(name==="empty")return new Response(null,{status:204});
  if(name==="zero")return new Response("");
  if(name==="null")return Response.json(null);
  if(name==="bad")return new Response("not JSON");
  if(name==="deniedNull")return Response.json(null,{status:401});
  if(name==="userMetadata")return metadataResponse({login:"demo",extra:"@extra@"});
  if(name==="rejectedMetadata")return metadataResponse({message:"Rejected",extra:"@extra@"},401);
  if(name==="invalidEmail")return Response.json({email:{toString:false}});
  if(name==="invalidType")return Response.json({email:"reader",account_type:{".tag":[{toString:null}]}});
  if(name==="unusedName")return Response.json({email:"reader",name:{display_name:{toString:null}}});
  if(name==="accountMetadata")return metadataResponse({email:"demo@example.org",account_type:{".tag":"basic",extra:"@extra@"}});
  if(name==="denialMetadata")return metadataResponse({error_summary:"expired_access_token",extra:"@extra@"},401);
  if(["denied","forbidden","limited"].includes(name)){
    const status={denied:401,forbidden:403,limited:429}[name]!;
    return Response.json({message:"Rejected",ok:false,error:"invalid_auth",error_summary:"rejected"},
      {status,headers:{"retry-after":"0.001"}});
  }
  const value={normal:"sample",redirect303:"sample",redirect307:"sample",unicode:"Équipe 東京 🛰️",padded:"  Sample \u00a0",blank:"",nil:null,false:false,number:42,array:["a","b"],object:{a:true}}[name];
  const json=(data:unknown)=>new Response((name==="bom"?"\ufeff":"")+JSON.stringify(data),{headers:{"content-type":"application/json"}});
  if(service==="falco"){
    const organizations={noOrg:[],otherOrg:[{id:"different"}],nullOrg:[null],noOrgs:undefined,badOrgs:{},nullOrgs:null};
    return json({email:name==="noEmail"?undefined:"demo@example.org",
      organizations:name in organizations?organizations[name]:[{id:"org",name:value}]});
  }
  if(service==="picsi"){
    if(name==="expiredSession")return json({code:90401,message:"Expired"});
    const quantity=name==="large"?1e25:name==="small"?1e-7:name==="micro"?1e-6:12;
    return json({code:0,data:name==="noAccount"?null:{uid:123,name:value,role:value,creditsAll:quantity,creditsRemain:quantity}});
  }
  if(service==="jev"&&name==="largeUsage")return new Response('{"answers":{"answer":{"type":"noul","noul":1}},"usage":{"cost":1e400}}');
  if(service==="jev"&&name==="invalidAnswer")return new Response('{"answers":{"answer":{"type":"noul","noul":1e400}}}');
  if(service==="jev")return json({answers:name==="noAnswer"?{}:{answer:{type:"noul",noul:value??1}}});
  if(service==="higgsfield"){
    if(name==="notFound"||name==="unavailable")return new Response(null,{status:name==="notFound"?404:503});
    return json({request_id:"example",status:["normal","bom"].includes(name)?"completed":value});
  }
  if(service==="spotify")return Response.json({display_name:value,id:"user"});
  if(service==="jira")return Response.json({displayName:value,emailAddress:"me@example.org"});
  if(service==="confluence")return Response.json({results:[]});
  if(service==="revolut")return Response.json([{currency:value},{currency:"USD"},{currency:"AUD"},{currency:"USD"}]);
  if(service==="github")return Response.json({login:value});
  if(service==="slack")return Response.json({ok:true,user:value,team:value});
  return Response.json({email:value,account_type:{".tag":value}});
}});
const hub="agio1."+Buffer.from(JSON.stringify({v:1,url:server.url.origin,kid:"fixture"})).toString("base64url")+".demo";
const command=(native:boolean,args:string[]=[])=>providerCli(native,args,"status::comparison::probe_cli","account-status");
const fixture=https?env:{...env,JEV_FIXTURE:server.url.origin+"/v1/systemone",HF_TEST_ORIGIN:server.url.origin,
  FALCO_FIXTURE:server.url.origin,PICSI_FIXTURE:server.url.origin,STATUS_PORT:String(server.port),
  SLACK_FIXTURE:server.url.origin,SPOTIFY_AUTH_FIXTURE:server.url.origin,REVOLUT_FIXTURE:server.url.origin};
function dashboard(cmd:string[]){
  return withDashboard(cmd,async(base,cookie)=>{
    async function report(route:string){
      calls=[];
      const res=await fetch(base+route,{headers:{cookie},signal:AbortSignal.timeout(45000)});
      assert.equal(res.status,200,route);
      const value=await res.json();
      assert(!JSON.stringify(value).includes("synthetic-"),route);
      return {value,calls};
    }
    const skipped=await report("status?test=false");
    assert.equal(skipped.calls.length,0);
    const tested=await report("status");
    const individual=[];
    for(const id of services){
      const rows=tested.value.services[id];
      assert.equal(rows.length,cases(id).length,id);
      for(const name of cases(id)){
        const result=await report("profiles/"+id+"/"+name+"/status");
        assert.equal(result.value.profile,name);
        assert.equal(result.value.status,rows.find(row=>row.profile===name).status,id);
        // Some profiles fail local validation before sending a request.
        if(!["expired","legacy","numericYear","invalidSession","nullToken","absentToken"].includes(name)){
          assert(result.calls.length>0,id+" "+name);
        }
        if(name.startsWith("redirect")&&id==="picsi"){
          // Picsi refuses redirects for authenticated API calls.
          assert.equal(result.calls.length,1);
          assert.equal(result.value.status,"invalid");
        }else if(name.startsWith("redirect")){
          const [first,second]=result.calls;
          assert.equal(result.calls.length,2,id+" "+name);
          assert.equal(second[1],first[1].split("?")[0]+"?follow=1");
          assert.equal(second[0],name==="redirect303"?"GET":first[0]);
          assert.equal(second[2],name==="redirect303"?"":first[2]);
          assert.deepEqual(second.slice(3),first.slice(3));
        }
        individual.push(result);
      }
    }
    return {skipped,tested,individual};
  },fixture);
}
try{
  assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
  const vault=readFileSync(home+"/vault.path","utf8").trim();
  writeFileSync(vault,await encryptVault(JSON.stringify({version:1,config,credentials}),phrase));
  const initial=readFileSync(vault);
  let count=0;
  for(const remote of [false,true])for(const flags of [["--json"],[],["--no-test","--json"]]){
    const args=["status",...flags];
    async function run(native:boolean){
      calls=[];
      const cmd=command(native,args);
      const child=Bun.spawn(cmd,{env:{...fixture,AGENTIO_TOKEN:remote?hub:"",...(native&&!https?{STATUS_ARGS:JSON.stringify(args)}:{})},
        stdout:"pipe",stderr:"pipe",stdin:"ignore",timeout:30000});
      const [stdout,err,code]=await Promise.all([new Response(child.stdout).text(),new Response(child.stderr).text(),child.exited]);
      const out=native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
      assert.equal(code,0,err);
      assert(!(out+err).includes("synthetic-")&&!(out+err).includes(hub));
      assert.deepEqual(readFileSync(vault),initial,"status changed the vault");
      return {out,err,calls};
    }
    const expected=await run(false),actual=await run(true);
    assert.equal(expected.calls.some(c=>!c[1].startsWith("/v1/")),!flags.includes("--no-test"));
    if(flags.includes("--json")){
      const a=JSON.parse(actual.out).services,b=JSON.parse(expected.out).services;
      for(const service of services){
        assert.equal(b[service].length,cases(service).length);
        for(const [i,row] of b[service].entries()){
          assert.deepEqual(a[service][i],row,service+" "+row.profile+" remote="+remote);
        }
      }
    }
    for(const result of [actual,expected]){
      assert(!result.calls.some(c=>/^(Bearer synthetic-spotify-)(expired|legacy|numericYear)$/.test(c[3])));
      const fallback=result.calls.filter(c=>c[3]==="Bearer synthetic-jira-fallback");
      assert.equal(fallback.length,flags.includes("--no-test")?0:2);
    }
    assert.deepEqual(actual.calls,expected.calls);
    assert.deepEqual(actual,expected);
    count+=profiles.length;
  }
  console.log(count+" local and hub account status rows matched for "+services.join(", "));
  const expected=await dashboard(command(false));
  assert.deepEqual(readFileSync(vault),initial,"Bun dashboard changed the vault");
  const actual=await dashboard(command(true));
  assert.deepEqual(readFileSync(vault),initial,"Rust dashboard changed the vault");
  // An imported key without the id:secret delimiter has no public identifier.
  // Bun prints its first eight characters. Rust deliberately hides them.
  for(const key of ["skipped","tested"] as const){
    const row=(report:typeof actual)=>report[key].value.services.higgsfield.find(r=>r.profile==="bom");
    assert.equal(row(expected).account,"key syntheti…");
    assert(!Object.hasOwn(row(actual),"account"));
    delete row(expected).account;
  }
  assert.equal(actual.individual.length,profiles.length);
  for(const key of ["skipped","tested","individual"] as const)assert.deepEqual(actual[key],expected[key],key);
  console.log(2*profiles.length+expected.individual.length+" dashboard rows and provider requests checked against Bun, including malformed key redaction");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
