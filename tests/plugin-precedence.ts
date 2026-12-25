import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,readFileSync,rmSync} from "node:fs";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/precedence-"),phrase="temporary registry passphrase";
const file=home+"/fixture.ts",binary="./target/release/agentio";
writeFileSync(file,`export default {apiVersion:1,id:"fixture",displayName:"Example",description:"Offline fixture",
  profile:{
    async setup(){return {credentials:{label:"initial"},suggestedProfileName:"primary"}},
    async reauthenticate(){return {label:"renewed"}},
    async validate(ctx){return {valid:true,info:ctx.credentials.label}}
  },
  commands:[{path:"show",description:"Show label",examples:["agentio fixture show"],
    async run(_,ctx){return {label:ctx.credentials.label}}}]
}`);
const def={v:1,url:"http://127.0.0.1:1/mcp",displayName:"Stored server",
  catalog:{tools:[],hash:"fixture",fromProfile:"one",fetchedAt:"now"}};
const calls:string[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const route=new URL(req.url).pathname;
  calls.push(route);
  if(route!=="/v1/profiles")return new Response(null,{status:404});
  return Response.json({canManageProfiles:true,profiles:[{service:"sample",name:"one",hasCredentials:true,readOnly:false}],
    services:[{kind:"mcp",id:"sample",hash:"fixture"}]});
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:server.url.origin,kid:"fixture"})).toString("base64url")+".demo";
async function exercise(reference:boolean){
  const dir=home+(reference?"/bun":"/rust"),path=dir+"/vault.enc";
  const env={...process.env,HOME:home,AGENTIO_HOME:dir,AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:phrase,
    AGENTIO_PLUGIN_PATHS:file,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  assert.equal(Bun.spawnSync([binary,"vault","init","--no-migrate"],{env}).exitCode,0);
  // Docs and command dispatch must agree on the selected vault.
  writeFileSync(dir+"/vault.path","\uFEFF"+path+"\r\n");
  const load=async()=>JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
  const data=await load();
  const tool={name:"search",slug:"search",access:"read",inputSchema:{type:"object"}};
  const catalog=(tools:object[])=>({...def,catalog:{...def.catalog,tools}});
  data.config.mcp={secrets:def,fixture:def,broken:{v:1,url:def.url},sample:def,
    duplicate:catalog([tool,tool]),collision:catalog([{...tool,slug:"tools"}]),
    malformed:catalog([{...tool,slug:"bad.name"}]),unnamed:{...def,displayName:"  "},
    blank:catalog([{...tool,description:"\ufeff  "}])};
  writeFileSync(path,await encryptVault(JSON.stringify(data),phrase));
  const events=[];
  for(const args of ["profile add secrets --profile native","profile add fixture --profile external",
    "profile reauth fixture external","fixture show --json","profile reauth secrets native",
    "sample tools --json","broken tools","profile add broken","status --json",
    "profile add duplicate","profile add collision","profile add malformed","profile add unnamed","profile add blank",
    "duplicate tools","collision tools","malformed tools","unnamed tools","blank tools"]){
    const c=Bun.spawnSync([...(reference?["bun","../src/index.ts"]:[binary]),...args.split(" ")],
      {env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
    const out=c.stdout.toString().replaceAll(dir,"<home>"),err=c.stderr.toString().replaceAll(dir,"<home>");
    assert(!out.includes(phrase)&&!err.includes(phrase));
    events.push({args,code:c.exitCode,out,err});
  }
  for(const args of ["profile add sample","profile reauth sample one","profile add fixture"]){
    const c=Bun.spawnSync([...(reference?["bun","../src/index.ts"]:[binary]),...args.split(" ")],
      {env:{...env,AGENTIO_SAFE_MODE:"1"},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
    events.push({args,code:c.exitCode,out:c.stdout.toString(),err:c.stderr.toString()});
  }
  for(const args of ["profile add sample","profile reauth sample one","status --no-test --json"]){
    calls.length=0;
    const c=Bun.spawn([...(reference?["bun","../src/index.ts"]:[binary]),...args.split(" ")],
      {env:{...env,AGENTIO_TOKEN:token,AGENTIO_SAFE_MODE:"1"},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
    const [code,out,err]=await Promise.all([c.exited,new Response(c.stdout).text(),new Response(c.stderr).text()]);
    assert(!calls.some(path=>path.startsWith("/v1/services/")));
    events.push({args,code,out,err});
  }
  const saved=await load();
  assert.equal(saved.credentials.fixture.external.label,"renewed");
  assert(saved.credentials.secrets.native);
  assert.deepEqual(saved.config.mcp,data.config.mcp);
  return events;
}
try{
  const expected=await exercise(true),actual=await exercise(false);
  for(const [i,event] of expected.entries())assert.deepEqual(actual[i],event);
  console.log("Matched "+expected.length+" registry precedence cases across built-ins, external plugins and stored MCP services");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
