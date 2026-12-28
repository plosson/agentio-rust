import {interruptedProvider,refusedOrigin as unavailable} from "./interrupted-provider";
import {nestedJson,nestedMetadata} from "./nested-json";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync,writeFileSync} from "node:fs";
assert(existsSync("/.dockerenv")&&process.env.RUST_TEST_BIN);
const home=mkdtempSync("/tmp/webhooks-");
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",NODE_ENV:"test",
  AGENTIO_PASSPHRASE:"disposable webhook comparison",AGENTIO_NO_AUTO_UPDATE:"1"});
const urls={slack:"https://hooks.slack.com/services/fixture/slack-secret",
  gchat:"https://chat.googleapis.com/v1/spaces/fixture/messages?key=fixture-key&token=chat-secret"};
const calls:any[]=[];
let mode="",count=0;
const interrupted=await interruptedProvider(async req=>{
  calls.push([new URL(req.url).pathname,req.method,await req.text()]);
  const status=Number(mode.split(":")[1]);
  return {status,chunked:mode.endsWith(":chunked"),data:{name:"spaces/demo/messages/m123",error:"denied"}};
});
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const service=new URL(req.url).pathname.slice(1);
  if(service.startsWith("v1/")){
    const readOnly=mode==="hub-reader";
    calls.push([service,req.method,await req.text()]);
    if(service==="v1/profiles")return Response.json({profiles:Object.keys(urls).map(service=>({service,name:"demo",readOnly,hasCredentials:true}))});
    const id=service.split("/")[2];
    if(Object.hasOwn(urls,id)&&service==="v1/profiles/"+id+"/demo/credentials")
      return Response.json({credentials:{type:"webhook",webhookUrl:urls[id]},readOnly});
    return new Response(null,{status:404});
  }
  if(service.startsWith("api/")){
    assert.equal(req.headers.get("authorization"),"Bearer xoxp-fixture-example");
    calls.push([service,req.method,await req.text()]);
    if(mode==="valid")return Response.json({ok:true,user:"demo",team:"Example",user_id:"U01",team_id:"T01"});
    if(mode==="revoked")return Response.json({ok:false,error:"token_revoked"});
    if(mode==="restricted")return Response.json({ok:false,error:"restricted_action"});
    return Response.json({ok:false,error:"missing_scope",needed:mode==="unspecified"?undefined:"users:read,users:read.email"});
  }
  const raw=await req.text();
  calls.push([service,req.method,req.headers.get("content-type"),raw,req.headers.get("accept")]);
  assert.equal(req.headers.get("authorization"),null);
  if(mode.startsWith("move:")&&calls.length===1)return new Response(null,{status:Number(mode.slice(5)),headers:{location:"/forwarded"}});
  if(mode==="invalid-byte")return new Response(new Blob(["\ufeffbad ",new Uint8Array([255])," text"]),{status:400});
  if(mode==="bom")return new Response('\ufeff{"name":"spaces/demo/messages/m123"}');
  if(mode==="partial")return new Response(service==="gchat"?"rejected chat-secret fixture-key":"rejected slack-secret",{status:400});
  if(mode==="echo")return new Response(urls[service],{status:403});
  if(Number(mode))return new Response("denied",{status:Number(mode)});
  if(mode==="null-body")return Response.json(null);
  if(mode==="deep")return Response.json({name:"spaces/demo/messages/m123",extra:nestedMetadata});
  if(mode==="receipt-overflow")return new Response(`{"extra":${nestedJson},"name":"spaces/demo/messages/m123"}`);
  if(mode==="receipt-depth")return new Response(`{"name":"spaces/demo/messages/m123","extra":${"[".repeat(800)}0${"]".repeat(800)}}`);
  if(mode.startsWith("receipt-large")){
    const raw='\ufeff{"name":"stale","extra":"'+"a".repeat(10*1024*1024)+'","\\u006eame":"spaces/demo/messages/m123"}';
    return new Response(raw+(mode.endsWith("invalid")?"{}":""));
  }
  if(mode==="numeric-name")return Response.json({name:42});
  if(mode==="plain")return new Response("ok");
  return Response.json({name:"spaces/demo/messages/m123"});
}});
const reset=Bun.listen({hostname:"127.0.0.1",port:0,socket:{data(socket){socket.end()}}});
async function run(native:boolean,args:string[],input:string){
  calls.length=0;
  const cmd=native?[process.env.RUST_TEST_BIN!,"--exact","webhook::fixture","--ignored","--nocapture"]:
    ["bun","--preload","./tests/webhook-preload.ts","../src/index.ts",...args];
  const origin=mode.startsWith("cut:")?interrupted.origin:mode==="refused"?unavailable:mode==="reset"?"http://127.0.0.1:"+reset.port:server.url.origin;
  const hub=mode.startsWith("hub-")?{AGENTIO_TOKEN:"agio1."+Buffer.from(JSON.stringify({v:1,url:origin,kid:"fixture"})).toString("base64url")+".demo"}:{};
  const child=Bun.spawn(cmd,{env:{...process.env,...hub,WEBHOOK_FIXTURE:origin,SLACK_FIXTURE:server.url.origin,WEBHOOK_ARGS:JSON.stringify(args)},
    stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
  const [code,stdout,stderr]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  for(const secret of ["slack-secret","chat-secret","fixture-key","xoxp-fixture-example"]){
    assert(!stdout.includes(secret)&&!stderr.includes(secret),"leaked webhook credential");
  }
  const out=native?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
  const err=stderr;
  return {code,out,err,requests:calls.slice()};
}
async function compare(args:string[],input="",scenario=""){
  mode=scenario;
  const expected=await run(false,args,input);
  const actual=await run(true,args,input);
  assert.deepEqual(actual,expected);
  count++;
  return actual;
}
try{
  const init=Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env:process.env});
  assert.equal(init.exitCode,0);
  const {updateVault,loadVault,clearVaultCache}=await import("../../src/vault/vault");
  await updateVault(v=>{
    for(const service of ["slack","gchat"]){
      const credentials={type:"webhook",webhookUrl:urls[service]};
      v.config.profiles[service]=[{name:"demo"},{name:"reader",readOnly:true},{name:"broken"}];
      v.credentials[service]={demo:credentials,reader:credentials,broken:{...credentials,webhookUrl:"http://relay.example"}};
    }
    v.config.profiles.slack.push({name:"mixed"});
    v.credentials.slack.mixed={type:"webhook",webhookUrl:urls.slack,token:"stale"};
    v.config.profiles.gchat.push({name:"relay"});
    v.credentials.gchat.relay={type:"webhook",webhookUrl:"https://relay.example/test"};
  });
  const bytes=home+"/bytes.json",bom=home+"/bom.json";
  writeFileSync(bytes,Buffer.concat([Buffer.from('{"text":"a'),Buffer.from([255]),Buffer.from('b"}')]));
  writeFileSync(bom,'\ufeff{"text":"hello"}');
  const file=home+"/payload.json";
  writeFileSync(file,JSON.stringify({text:"rich",cardsV2:[{cardId:"demo"}]}));
  for(const service of ["gchat","slack"]){
    const send=[service,"send","--profile","demo"];
    for(const status of [403,200])for(const suffix of ["",":chunked"]){
      const reply=await compare([...send,"Hello"],"","cut:"+status+suffix);
      assert.equal(reply.requests.length,1);
      assert.equal(reply.code===0,status===200);
    }
    if(service==="gchat")for(const scenario of ["deep","receipt-overflow","receipt-depth","receipt-large","receipt-large-invalid"]){
      const reply=await compare([...send,"Hello"],"",scenario);
      assert.equal(reply.code,0);
      assert.equal(reply.requests.length,1);
      assert(reply.out.includes("ID: "+(scenario.endsWith("invalid")?"unknown":"m123")),scenario);
    }
    for(const status of [301,302,303,307,308]){
      const reply=await compare([...send,"Hello"],"","move:"+status);
      assert.equal(reply.requests.length,2);
    }
    for(const status of ["","plain","invalid-byte","bom","400","401","403","404","429","500"]){
      const reply=await compare([...send,"Hello"],"",status);
      assert.equal(reply.requests.length,1);
    }
    for(const failure of ["refused","reset"]){
      const reply=await compare([...send,"Hello"],"",failure);
      assert.notEqual(reply.code,0);
      assert.equal(reply.requests.length,0);
    }
    await compare(send,"\ufeff hello \ufeff");
    await compare([...send,"--json"],'\ufeff {"text":"Hello"}');
    await compare(send," from stdin\n");
    for(const path of [file,bytes,bom])await compare([...send,"--json",path]);
    for(const input of ['{"value":1.0,"7":0.000001,"2":9007199254740993,"data":[-0,1e21]}','["hello",null,1e-7]',"true",'"message"'])
      await compare([...send,"--json"],input);
    await compare([...send,"--json"],'{"text":"card","blocks":['+nestedJson+']}');
    for(const input of ['{"text":"card","blocks":[1e309,-1e999,"1e309"]}',"1e309","-1e309","1e-500"])
      await compare([...send,"--json"],input);
    for(const bad of ['{"n":1e309,}', '{"text": not}', '{"a":[1,]}','{"a":1','{"a" 1}','<html>','{"é":}', '"unclosed','[1 2]','{"a":1,'])
      assert.equal((await compare([...send,"--json"],bad)).requests.length,0);
    for(const flags of [["--json","true"],["--json=true"],["--json","--json=true"],["--json=true","--json"]]){
      await compare([...send,...flags],"{}");
    }
    for(const value of ["null","0","false",'""',"[]","{}","{","not-json","[1,]"]){
      await compare([...send,"--json"],value);
    }
    for(const profile of ["broken","reader"])assert.equal((await compare([service,"send","--profile",profile,"Hi"])).requests.length,0);
    for(mode of ["echo","partial"]){
      const redacted=await run(true,[...send,"test"],"");
      assert.notEqual(redacted.code,0);
      assert.equal(redacted.requests.length,1);
    }
  }
  assert.equal((await compare(["slack","users","list","--profile","mixed"])).requests.length,0);
  for(const mode of ["null-body","numeric-name"]){
    const reply=await compare(["gchat","send","--profile","demo","Hello"],"",mode);
    assert.equal(reply.code,0);
    assert.equal(reply.requests.length,1);
  }
  await compare(["gchat","send","--profile","relay","Hi"]);
  await compare(["gchat","send","--profile","demo","--thread","","Hi"]);
  assert.equal((await compare(["status","--json"])).requests.length,0);
  const renew=["profile","reauth","gchat","demo","--no-browser"];
  for(const [input,scenario] of [["\n",""],[urls.slack+"\n",""],[urls.gchat+"\n","403"],[urls.gchat+"-new\n",""],[urls.gchat+"-new\n","refused"],[urls.gchat+"-new\n","reset"]]){
    const before=await loadVault();
    const previous=before.credentials.gchat.demo.webhookUrl;
    mode=scenario;
    const expected=await run(false,renew,input);
    clearVaultCache();
    const saved=(await loadVault()).credentials.gchat.demo.webhookUrl;
    await updateVault(v=>{v.credentials.gchat.demo.webhookUrl=previous});
    const actual=await run(true,renew,input);
    assert.deepEqual(actual,expected);
    clearVaultCache();
    assert.equal((await loadVault()).credentials.gchat.demo.webhookUrl,saved);
    assert.equal(saved,actual.code===0?input.trim():previous);
    count++;
  }
  // Drive both native selectors with a pseudo-terminal. The hidden URL
  // must never appear in the terminal transcript or error output.
  for(const service of ["slack","gchat"]){
    calls.length=0;mode="";
    const name="terminal-"+service;
    const term=Bun.spawn(["script","-qec",process.env.RUST_TEST_BIN+" --exact webhook::fixture --ignored --nocapture","/dev/null"],{
      env:{...process.env,WEBHOOK_FIXTURE:server.url.origin,WEBHOOK_ARGS:JSON.stringify([service,"profile","add","--profile",name])},
      stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:10000});
    // Masked prompts omit the colon used for visible text inputs.
    const answers=[["⏎ select",service==="slack"?"1\r":"2\r"],["? Webhook URL ",urls[service]+"\n"]];
    if(service==="slack")answers.push(["? Channel name: ","reports\n"]);
    let transcript="";
    for await(const part of term.stdout){
      transcript+=new TextDecoder().decode(part);
      if(answers.length&&transcript.includes(answers[0][0])){
        const [,value]=answers.shift()!;
        await Bun.sleep(100);
        term.stdin.write(value);term.stdin.flush();
      }
    }
    assert(!transcript.includes(urls[service]),"terminal echoed a webhook");
    assert.equal(await term.exited,0,transcript);
    assert.equal(answers.length,0,`Missing ${service} prompt: ${answers[0]?.[0]}`);
    assert.deepEqual(calls,[[service,"POST","application/json",JSON.stringify({text:"Test message from agentio"}),"*/*"]]);
    clearVaultCache();
    const saved=(await loadVault()).credentials[service][name];
    assert.equal(saved.webhookUrl,urls[service]);
    assert.equal(saved.type,"webhook");
    if(service==="slack")assert.equal(saved.channelName,"reports");
  }
  await updateVault(v=>{
    v.config.profiles.slack.push({name:"account"});
    v.credentials.slack.account={type:"token",token:"xoxp-fixture-example",teamName:"Example",userName:"demo",teamId:"T01"};
  });
  for(const scenario of ["valid","scope","unspecified","restricted","revoked"]){
    const status=await compare(["status","--json"],"",scenario);
    assert.deepEqual(status.requests.map(r=>r[0]),["api/auth.test"]);
    if(scenario!=="valid"){
      const users=await compare(["slack","users","list","--profile","account","--json"],"",scenario);
      assert.notEqual(users.code,0);
      assert.deepEqual(users.requests.map(r=>r[0]),["api/users.list"]);
    }
  }
  for(const service of ["slack","gchat"]){
    const args=[service,"send","--profile","demo","--json"];
    const message='{"text":"private-message","items":[1e309,"1e309"]}';
    for(const mode of ["hub-write","hub-reader"]){
      const response=await compare(args,message,mode);
      const deliveries=response.requests.filter(r=>r[0]===service);
      assert.equal(deliveries.length,mode==="hub-write"?1:0);
      assert.equal(response.code===0,mode==="hub-write");
      assert(!JSON.stringify(response.requests.filter(r=>r[0].startsWith("v1/"))).includes("private-message"));
    }
    const invalid=await compare(args,'{"text":1e309,}',"hub-write");
    assert.notEqual(invalid.code,0);
    assert.deepEqual(invalid.requests,[["v1/profiles","GET",""]]);
  }
  console.log("Both terminal webhook selectors, hidden credentials and test deliveries passed");
  console.log("Matched "+count+" Slack and Google Chat webhook sends, failures, status and renewal cases");
}finally{interrupted.stop();reset.stop(true);server.stop(true);rmSync(home,{recursive:true,force:true})}
