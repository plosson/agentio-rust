import {metadataResponse} from "./nested-json";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,writeFileSync,rmSync} from "node:fs";
import {createHash} from "node:crypto";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/mcp-grants-"), pass="temporary MCP comparison vault";
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
let scenario="",challenge="",count=0;
const calls:any[]=[];
const lifetimes:Record<string,unknown>={
  "refresh-fraction":3600.1255,"refresh-text":" 7200.25 ","refresh-zero":0,"refresh-zero-text":"0",
  "refresh-malformed":"invalid","refresh-bom":1200,"refresh-metadata":3600
};
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
 const {pathname:path,origin}=new URL(req.url);
 const missing=()=>new Response(null,{status:404});
 const auth=req.headers.get("authorization");
 const call:any={path,method:req.method,auth};
 calls.push(call);
 if(path==="/mcp"){
   const {id,method}=await req.json();
   call.rpc=method;
   if(!auth){
     const scope=["default","empty"].includes(scenario)?"":', SCOPE = "read,notes  team team"';
     const metadata=scenario==="root"?"":'resource_metadata="'+origin+'/prm,one"';
     return new Response(null,{status:401,headers:{"www-authenticate":'Bearer '+metadata+scope}});
   }
   const result=method==="server/discover"?{serverInfo:{title:"Example"},supportedVersions:["2026-07-28"]}:{tools:scenario.startsWith("renew")?
     [{name:"newRead",description:"New action",inputSchema:{type:"object"},annotations:{readOnlyHint:true}}]:[]};
   return Response.json({jsonrpc:"2.0",id,result});
 }
 call.accept=req.headers.get("accept");
 if(req.method==="GET")call.protocol=req.headers.get("mcp-protocol-version");
 if(path==="/prm,one"||path==="/.well-known/oauth-protected-resource"){
   if(scenario==="no-resource")return missing();
   if(scenario==="oversize")return new Response("x".repeat(1048577));
   if(scenario==="unicode"||scenario==="unicode-over"){
     // Fetch measures decoded UTF-16 units, excluding the leading BOM.
     const data=JSON.stringify({resource:origin+"/mcp",authorization_servers:[origin+"/tenant"],padding:""});
     const target=1048576+Number(scenario==="unicode-over");
     const padding="🌿".repeat(Math.floor((target-data.length)/2)).padEnd(target-data.length,"x");
     return new Response("\ufeff"+data.replace('"padding":""','"padding":"'+padding+'"'));
   }
   const issuers=scenario==="renew-other"?[origin+"/other"]:scenario==="fallback"?[origin+"/broken",origin+"/tenant"]:[origin+"/tenant"];
   return Response.json({resource:origin+(scenario==="resource"?"/other":"/mcp/"),
    authorization_servers:issuers,scopes_supported:scenario==="empty"?[]:["read","write","read"]});
 }
 if(path.endsWith("/broken"))return Response.json({issuer:"bad"});
 if(path.endsWith("/other")||path.endsWith("/tenant")||path==="/tenant/.well-known/openid-configuration"){
   if(scenario==="no-issuer"||(scenario==="oidc"&&!path.startsWith("/tenant/")))return missing();
   return Response.json({issuer:scenario==="issuer"?"wrong":origin+(scenario==="renew-other"?"/other":"/tenant"),
    authorization_endpoint:origin+"/consent?aud=svc&state=unused&client_id=unused&client_id=ignored",
    token_endpoint:origin+"/token",registration_endpoint:origin+"/register",
    client_id_metadata_document_supported:scenario==="cimd",code_challenge_methods_supported:scenario==="pkce"?["plain"]:["S256"]});
 }
 if(path==="/register"){
   call.data=await req.json();
   if(scenario==="metadata")return metadataResponse({client_id:"sample",client_secret:"synthetic-secret",extra:"@extra@"});
   if(scenario==="unicode")return new Response("\ufeff"+JSON.stringify({client_id:"sample",client_secret:"synthetic-secret"}));
   if(scenario==="refused")return new Response(null,{status:403});
   return Response.json(scenario==="no-id"?{}:{client_id:"sample",client_secret:"synthetic-secret"});
 }
 if(path==="/token"){
   const form=new URLSearchParams(await req.text());
   if(form.get("grant_type")==="refresh_token"){
     call.form=[...form].sort();
     if(scenario==="refresh-expired")return Response.json({error:"invalid_grant",error_description:"Expired"},{status:400});
     if(scenario==="refresh-refused")return Response.json({error:"invalid_client"},{status:401});
     if(scenario in lifetimes){
       const data={access_token:"fresh",token_type:"bearer",expires_in:lifetimes[scenario],scope:"read\tcustom  write "};
       if(scenario==="refresh-metadata")return metadataResponse({...data,extra:"@extra@"});
       return new Response((scenario==="refresh-bom"?"\ufeff":"")+JSON.stringify(data));
     }
     return Response.json({access_token:"fresh",token_type:"bearer",refresh_token:"rotated",scope:"new scopes"});
   }
   assert.equal(createHash("sha256").update(form.get("code_verifier")!).digest("base64url"),challenge);
   form.delete("code_verifier");call.form=[...form].sort();
   if(scenario==="metadata")return metadataResponse({access_token:"test-access",token_type:"Bearer",refresh_token:"test-refresh",extra:"@extra@"});
   if(scenario==="grant")return Response.json({error:"invalid_grant",error_description:"Expired"},{status:400});
   if(scenario==="token")return Response.json({error:"invalid_client",error_description:"Rejected"},{status:401});
   if(scenario==="bad-json")return new Response("bad",{status:502});
   if(scenario==="no-token")return Response.json({});
   return Response.json({access_token:"test-access",token_type:scenario==="kind"?"Other":"Bearer",refresh_token:"test-refresh",
    scope:scenario==="returned"?"new scope":""});
 }
 return missing();
}});
const env=(cmd:string[])=>({...process.env,HOME:home,AGENTIO_HOME:home+(cmd===rust?"/rust":"/bun"),
 AGENTIO_PASSPHRASE:pass,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",
 AGENTIO_MCP_CLIENT_METADATA_URL:scenario==="cimd"?"  https://example.test/metadata  ":""});
async function run(cmd:string[],name:string,flags:string[]){
 const vars=env(cmd);
 const refreshing=scenario.startsWith("refresh");
 if(refreshing){
   const path=readFileSync(vars.AGENTIO_HOME+"/vault.path","utf8").trim();
   const vault=JSON.parse(await decryptVault(readFileSync(path,"utf8"),pass));
   const c=vault.credentials[name].default;
   c.expiresAt=1;
   if(scenario==="refresh-legacy"){delete c.resource;delete c.issuer;}
   if(scenario==="refresh-public")delete c.clientSecret;
   writeFileSync(path,await encryptVault(JSON.stringify(vault),pass));
 }
 const args=refreshing?[name,"new-read"]:scenario.startsWith("renew")?["profile","reauth",name,"default","--no-browser"]:
   ["mcp","add",name,server.url.origin+"/mcp","--no-browser",...flags];
 const started=Date.now();
 const child=Bun.spawn([...cmd,...args],{
  env:vars,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
 if(refreshing)child.stdin.end();
 let err="",sent=false,consent:any=null;
 challenge="";
 try{
   for await(const chunk of child.stderr){
     err+=new TextDecoder().decode(chunk);
     if(sent||!err.includes("Redirect URL (or code):"))continue;
     sent=true;
     const link=err.match(/http:\/\/127\.0\.0\.1:\d+\/consent\?\S+/)![0];
     const params=new URL(link).searchParams;
     const callback=new URL(params.get("redirect_uri")!);
     assert.equal(callback.href,"http://localhost:3000/callback");
     callback.searchParams.set("state",params.get("state")!);
     callback.searchParams.set("code","fixture-code");
     challenge=params.get("code_challenge")!;
     assert.equal(params.getAll("state").length,1);
     params.delete("code_challenge");params.delete("state");consent=[...params];
     err=err.replace(link,"AUTH-URL");
     child.stdin.write(callback.href+"\n");child.stdin.end();
   }
   const status=await child.exited;
   const out=await new Response(child.stdout).text();
   const path=readFileSync(vars.AGENTIO_HOME+"/vault.path","utf8").trim();
   const vault=JSON.parse(await decryptVault(readFileSync(path,"utf8"),pass));
   const saved=vault.credentials[name]?.default;
   if(scenario in lifetimes){
     const lifetime=lifetimes[scenario];
     if(!lifetime)assert(!("expiresAt" in saved));
     else if(!Number.isFinite(Number(lifetime)))assert.equal(saved.expiresAt,null);
     else {
       const offset=Number(lifetime)*1000;
       const issued=saved.expiresAt-offset;
       assert(Number.isInteger(issued)&&issued>=started&&issued<=Date.now(),scenario+" "+cmd[0]);
       saved.expiresAt=offset;
     }
     assert.deepEqual(saved.scopes,["read\tcustom","write"]);
   }
   assert(!err.includes("synthetic-secret"));
   const tools=vault.config.mcp?.[name]?.catalog.tools.map(({name,slug,access})=>({name,slug,access}));
   return {status,out,err,consent,calls:calls.splice(0),saved,tools};
 }finally{child.kill()}
}
try{
 for(const cmd of [reference,rust])assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env:env(cmd)}).exitCode,0);
 for(scenario of ["normal","metadata","static","confidential","cimd","fallback","oidc","root","default","empty","returned",
    "unicode","unicode-over","resource","no-resource","oversize","no-issuer","issuer","pkce","refused","no-id","grant","token","bad-json","no-token","kind"]){
   const flags=scenario==="static"?["--client-id","public","--scope","write read write"]:
     scenario==="confidential"?["--client-id","client !()","--client-secret","synthetic-secret!*:"]: [];
   const name="demo"+count;
   const expected=await run(reference,name,flags);
   assert.equal(expected.status===0,count<12,scenario+" "+expected.err);
   const actual=await run(rust,name,flags);
   assert.deepEqual(actual,expected);
   count++;
 }
 for(scenario of ["renew-same","renew-other"]){
   const expected=await run(reference,"demo0",[]);
   assert.equal(expected.status,0,expected.err);
   assert.equal(expected.calls.some(c=>c.path==="/register"),scenario==="renew-other");
   assert.equal(expected.tools[0].name,"newRead");
   assert.deepEqual(await run(rust,"demo0",[]),expected);
   count++;
 }
 for(scenario of ["refresh-legacy","refresh-public","refresh-expired","refresh-refused",...Object.keys(lifetimes)]){
   const expected=await run(reference,"demo0",[]);
   assert.equal(expected.calls[0]?.path,"/token",scenario+" "+JSON.stringify(expected));
   assert.equal(expected.status===0,scenario in lifetimes||["refresh-legacy","refresh-public"].includes(scenario),expected.err);
   assert.deepEqual(await run(rust,"demo0",[]),expected);
   count++;
 }
 console.log(count+" MCP OAuth CLI, discovery, registration, PKCE, token and vault comparisons passed");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
