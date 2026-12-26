import { strict as assert } from "node:assert";
import { mkdtempSync } from "node:fs";
import { createHash } from "node:crypto";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { once } from "node:events";
if(!await Bun.file('/.dockerenv').exists())throw Error('Docker only');
const home=mkdtempSync('/tmp/oauth-');
const env={...process.env,HOME:home,AGENTIO_HOME:home+'/config',AGENTIO_PASSPHRASE:'docker oauth fixture passphrase'};
const cli='./target/release/agentio';
let challenge='',redirect='',rotations=0,exchanges=0,registrations=0;
const fixture=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(req){
 const {origin,pathname}=new URL(req.url);
 switch(pathname){
 case '/resource':return Response.json({resource:origin+'/mcp',authorization_servers:[origin]});
 case '/.well-known/oauth-authorization-server':
 return Response.json({issuer:origin,authorization_endpoint:origin+'/consent',token_endpoint:origin+'/token',registration_endpoint:origin+'/register',code_challenge_methods_supported:['S256'],authorization_response_iss_parameter_supported:true});
 case '/register':{
  registrations++;
  const client=await req.json();
  assert.equal(client.application_type,'native');
  redirect=client.redirect_uris[0];
  return Response.json({client_id:'client',client_secret:'fixture'});
 }
 case '/token':{
  assert.equal(req.headers.get('authorization'),'Basic '+btoa('client:fixture'));
  const params=new URLSearchParams(await req.text());
  assert.equal(params.get('resource'),origin+'/mcp');
  if(params.get('grant_type')==='authorization_code'){
   exchanges++;
   assert.equal(params.get('code'),'test-code');
   assert.equal(params.get('redirect_uri'),redirect);
   assert.equal(createHash('sha256').update(params.get('code_verifier')!).digest('base64url'),challenge);
  }else{
   assert.equal(params.get('grant_type'),'refresh_token');
   assert.equal(params.get('refresh_token'),'rotate'+rotations);
   rotations++;
  }
  return Response.json({token_type:'Bearer',access_token:'access'+rotations,refresh_token:'rotate'+rotations,expires_in:rotations>=2?3600:rotations===1?450.125:2.5});
 }
 case '/mcp':{
  if(req.headers.get('authorization')!=='Bearer access'+rotations)return new Response(null,{status:401,headers:{'WWW-Authenticate':'Bearer resource_metadata="'+origin+'/resource", scope="read notes"'}});
  const {id,method}=await req.json();
  const result=method==='server/discover'?{serverInfo:{name:'Example'}}:method==='tools/list'?{tools:[{name:exchanges>1?'renewed':'read',inputSchema:{type:'object'},annotations:{readOnlyHint:true}}]}:{content:[{type:'text',text:'ok'}]};
  return Response.json({jsonrpc:'2.0',id,result});
 }
 default:return new Response(null,{status:404});
 }
}});
async function run(...args:string[]){
 const child=Bun.spawn([cli,...args],{env,stdin:'ignore',stdout:'pipe',stderr:'pipe'});
 const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
 assert.equal(status,0,err);return out.trim()
}
async function signin(valid:boolean,token?:string,failure="issuer"){
 const args=token?['profile','reauth','secure','default','--no-browser']:['mcp','add','secure',String(fixture.url)+'mcp'];
 const proc=spawn(cli,args,{env:token?{...env,AGENTIO_TOKEN:token,AGENTIO_HOME:home+'/client'}:env});
 const timer=setTimeout(()=>proc.kill(),20000);
 const lines=createInterface({input:proc.stderr});
 const done=once(proc,'exit');
 try{
  let saw=false,errors='';
  for await(const line of lines){
   if(!line.trim().startsWith('http://')){errors+=line+'\n';continue;}
   saw=true;
   const url=new URL(line),q=url.searchParams;
   assert.equal(q.get('scope'),'read notes');
   assert.equal(q.get('client_id'),'client');
   assert.equal(q.get('redirect_uri'),redirect);
   assert.equal(q.get('code_challenge_method'),'S256');
   challenge=q.get('code_challenge')!;
   const reply=new URL(redirect);
   assert.equal(reply.port,'3000');
   if(!valid&&failure==='bare'){proc.stdin.end('test-code\n');continue;}
   reply.hostname='127.0.0.1';
   reply.search=new URLSearchParams({code:'test-code',state:q.get('state')!,iss:valid?url.origin:'https://invalid.example'}).toString();
   if(!valid&&failure==='missing')reply.searchParams.delete('iss');
   assert.equal((await fetch(reply)).status,valid?200:400);
  }
  assert(saw);
  const [status]=await done;
  if(valid)assert.equal(status,0);else{
   assert.notEqual(status,0);
   assert.match(errors,failure==="bare"?/not the full redirect URL/:failure==="missing"?/has no iss parameter/:/iss mismatch/);
  }
 }finally{clearTimeout(timer);proc.kill()}
}
try{
 await run('vault','init','--no-migrate');
 for(const failure of ["issuer","missing","bare"])await signin(false,undefined,failure);
 assert.equal(exchanges,0);
 await signin(true);
 assert.equal(exchanges,1);
 assert.equal(await run('secure','read'),'ok');
 assert.equal(rotations,1);
 // The first refresh leaves 450.125s, outside the CLI's five-minute
 // window and inside the daemon's ten-minute keepalive window.
 assert.equal(await run('secure','read'),'ok');
 assert.equal(rotations,1);
 const daemon=spawn(cli,['daemon','start','--host','127.0.0.1','--port','0','--json'],
   {env:{...env,AGENTIO_KEEPALIVE_HOURS:"1"}});
 let logs="";
 daemon.stderr.on("data",chunk=>logs+=chunk);
 const lines=createInterface({input:daemon.stdout});
 try{
  const {url}=JSON.parse((await once(lines,'line'))[0]);
  for(let i=0;i<200&&!logs.includes("outcome=pass");i++)await Bun.sleep(30);
  assert.match(logs,/outcome=pass refreshed=1 fresh=0 skipped=0 failed=0/);
  assert.equal(rotations,2);
  const key=await run('key','create','test','--url',url,'--profiles','secure/default');
  for(let i=0;i<2;i++){
   const response=await fetch(url+'/v1/profiles/secure/default/credentials',{method:'POST',headers:{Authorization:'Bearer '+key}});
   assert.equal(response.status,200);
   const {credentials}=await response.json();
   assert.equal(credentials.accessToken,'access2');
   assert.equal(credentials.clientSecret,undefined);
   assert.equal(credentials.refreshToken,undefined);
  }
  assert.equal(rotations,2);
  const admin=await run('key','create','manager','--url',url,'--profiles','secure/default','--can-manage-profiles');
  const before=registrations;
  await signin(true,admin);
  assert.equal(registrations,before+1);
  assert.equal(exchanges,2);
  const updated=await fetch(url+'/v1/services/secure',{headers:{Authorization:'Bearer '+key}});
  assert.equal((await updated.json()).definition.catalog.tools[0].name,'renewed');
  assert.equal(await run('secure','renewed'),'ok');
  const response=await fetch(url+'/v1/profiles/secure/default/credentials',{method:'POST',headers:{Authorization:'Bearer '+key}});
  const renewed=(await response.json()).credentials;
  assert.equal(renewed.clientSecret,undefined);
  assert.equal(renewed.refreshToken,undefined);
  assert.equal(renewed.accessToken,'access2');
   const report=JSON.parse(await run('status','--json'));
   assert.equal(report.services.secure[0].info,'1 tools');
 }finally{daemon.kill();lines.close()}
 console.log('MCP OAuth discovery, registration, issuer, PKCE, refresh and hub redaction checks passed');
}finally{fixture.stop(true)}
