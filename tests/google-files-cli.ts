import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,rmSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/google-files-cli-");
const project=mkdtempSync(home+"/project-");
writeFileSync(project+"/.clasp.json",JSON.stringify({scriptId:"work"}));
writeFileSync(project+"/appsscript.json","{}");
writeFileSync(project+"/Code.gs","// private-source");
const services=["gtasks","gcal","gscript","gdocs","gsheets","gslides"];
const calls:string[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  calls.push(req.method+" "+u.pathname+u.search+" "+await req.text());
  if(u.pathname==="/v1/profiles")return Response.json({
    profiles:services.map(service=>({service,name:"demo",readOnly:true,hasCredentials:true}))
  });
  if(u.pathname.endsWith("/demo/credentials"))return Response.json({
    credentials:{access_token:"private-fixture-token",accessToken:"private-fixture-token"},readOnly:true
  });
  return new Response(null,{status:404});
}});
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:server.url.origin,kid:"fixture"})).toString("base64url")+".demo";
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",AGENTIO_TOKEN:token,NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
async function run(binary:string[],args:string[]){
  calls.length=0;
  const child=Bun.spawn([...binary,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:15000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert.notEqual(code,null);
  assert(!JSON.stringify([out,err,calls]).includes("private-"));
  return {code,out,err,calls:[...calls]};
}
const writes=[
  ["gtasks","add","work","--title","New"],["gtasks","update","work","task","--due",""],
  ["gtasks","complete","work","task"],["gtasks","uncomplete","work","task"],
  ["gtasks","delete","work","task"],["gtasks","clear","work"],
  ["gtasks","move","work","task","--parent","parent"],
  ["gtasks","lists","create","New"],["gtasks","lists","delete","work"],
  ["gcal","respond","primary","abc","--status","Accepted"],
  ["gcal","create","--summary","Demo","--from","2026-01-01","--to","2026-01-02"],
  ["gcal","update","primary","abc","--add-attendee","other@example.org"],
  ["gcal","delete","primary","abc"],
  ["gscript","push",project],["gscript","push",project,"--id","other"],
  ["gscript","create","--title","Test"],["gscript","delete","work","--force"],
  ["gscript","put","work","Code","--from",project+"/Code.gs"],
  ["gdocs","update","work","--content","private-source","--force"],
  ["gsheets","append","work","A1","private-source"],
  ["gslides","batch","work","--requests-json","[{}]"],
];
const invalid=[
  ["gtasks","update","work","task","--status","other"],["gtasks","move","work","task"],
  ["gcal","respond","primary","abc","--status","Maybe"],
  ["gcal","update","primary","abc","--timezone","Factory"],
  ["gscript","push",project+"/missing","--id","work"],
  ["gscript","pull","other",project],["gscript","put","work","Code","--from",project+"/missing"],
  ["gdocs","update","work","--file",project+"/missing"],
  ["gsheets","append","work","A1","--values-json","["],
  ["gslides","batch","work","--file",project+"/missing"],
];
try {
  for(const args of [...writes,...invalid]){
    const expected=await run(["bun","../src/index.ts"],args);
    assert.notEqual(expected.code,0);
    if(writes.includes(args))assert.match(expected.err,/read-only/);
    else assert(!expected.calls.some(call=>call.includes("/credentials")));
    assert.deepEqual(await run(["./target/release/agentio"],args),expected,args.join(" "));
  }
  console.log(writes.length+" read-only Google commands and "+invalid.length+" input failures matched Bun through the hub");
} finally {
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
