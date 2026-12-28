import {nestedJson} from "./nested-json";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync,mkdirSync,writeFileSync,readFileSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/hub-errors-");
const deviceCode="fixture+device/code";
const secret="fixture+stored/key";
const token=(url:string)=>"agio1."+Buffer.from(JSON.stringify({v:1,url,kid:"fixture"})).toString("base64url")+".private-fixture";
let calls:string[]=[],target="",reply:unknown,code=503;
const hub=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=new URL(req.url).pathname;
  const route=req.method+" "+path;
  calls.push(route);
  const raw=await req.text();
  if(route===target){
    if(typeof reply==="string")return new Response(reply,{status:code});
    if(reply!==undefined)return Response.json(reply,{status:code});
    const body=raw?JSON.parse(raw):{};
    const value=body.replaces??body.deviceCode??body.credentials?.values.KEY??req.headers.get("authorization");
    assert(value);
    return Response.json({error:"Rejected "+value,suggestion:"Remove "+encodeURIComponent(value)},{status:code});
  }
  if(path==="/v1/device")return Response.json({deviceCode,userCode:"TEST",interval:0.01,expiresIn:10});
  if(route==="POST /v1/sessions/whatsapp/new/pair")return Response.json({state:"waiting"},{status:202});
  if(path==="/v1/profiles")return Response.json({profiles:["secrets","whatsapp","slack"].map(service=>({
    service,name:"demo",readOnly:false,hasCredentials:true})),canManageProfiles:true});
  if(path.endsWith("/credentials"))return Response.json({credentials:{values:{}},readOnly:false});
  return new Response(null,{status:500});
}});
const base=hub.url.origin;
async function run(args:string[],reference=false,url=base){
  calls=[];
  const env={...process.env,HOME:home,AGENTIO_HOME:home+(reference?"/bun":"/rust"),
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_TOKEN:token(url)};
  if(args[0]==="login"){
    mkdirSync(env.AGENTIO_HOME,{recursive:true});
    writeFileSync(env.AGENTIO_HOME+"/token",env.AGENTIO_TOKEN);
    env.AGENTIO_TOKEN="";
  }
  const proc=Bun.spawn([...(reference?["bun","../src/index.ts"]:["./target/release/agentio"]),...args],
    {env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
  const [status,out,err]=await Promise.all([proc.exited,new Response(proc.stdout).text(),new Response(proc.stderr).text()]);
  assert(status!==null&&status!==137&&status!==143);
  if(args[0]==="login")assert.equal(readFileSync(env.AGENTIO_HOME+"/token","utf8"),token(url));
  return {status,out,err,calls};
}
try{
  let count=0;
  // Unknown fields may be newer than the client. Never retry a request to
  // recover the known fields, or accept a prefix followed by invalid JSON.
  async function compareReply(args:string[],ok:boolean){
    const expected=await run(args,true);
    assert.equal(expected.status===0,ok);
    assert.equal(expected.calls.filter(call=>call===target).length,1);
    assert.deepEqual(await run(args),expected);
    count++;
  }
  const credentials="POST /v1/profiles/secrets/demo/credentials";
  const list=["secrets","list","--json"];
  const row='"service":"secrets","name":"demo","readOnly":false,"hasCredentials":true';
  const grant='"credentials":{"values":{"sample":"synthetic"}},"readOnly":false';
  const detail='"code":"PERMISSION_DENIED","error":"Restricted","suggestion":"Request access"';
  const signIn=["login",base,"--no-browser","--name","test"];
  const pair=["whatsapp","profile","add","--profile","new"];
  for(const [command,routes] of [
    [signIn,["POST /v1/device","POST /v1/device/token"]],
    [pair,["GET /v1/profiles","POST /v1/sessions/whatsapp/new/pair","GET /v1/sessions/whatsapp/new/pair"]],
  ]){
    for(target of routes){
      for(reply of [
        {code:"PERMISSION_DENIED",error:"Busy\nSuggestion: from proxy",suggestion:"Retry"},
        {error:"Offline",suggestion:["wait","retry"]},
      ]){
        for(const flags of [[],["--json"]]){
          await compareReply([...command,...flags],false);
          const discovery=command===signIn?["GET /v1/profiles"]:[];
          assert.deepEqual(calls,[...discovery,...routes.slice(0,routes.indexOf(target)+1)]);
        }
      }
    }
  }
  target="POST /v1/profiles/slack/demo/credentials";
  reply={code:"PERMISSION_DENIED",error:"Busy\nSuggestion: from proxy",suggestion:"Retry"};
  await compareReply(["slack","profile","list"],true);
  await compareReply(["slack","profile","list","--strict"],false);
  await compareReply(["slack","users","list","--json"],false);
  reply={error:"Unavailable",suggestion:{instructions:["Retry later"]}};
  await compareReply(["slack","users","list","--json"],false);
  // An embedded heading is part of the hub message, even when a separate
  // suggestion follows. Compare both listing and per-profile failures.
  for(target of ["GET /v1/profiles",credentials]){
    for(reply of [
      {error:"Offline\nSuggestion: from proxy"},
      {error:"Busy\nSuggestion: from proxy",suggestion:"Retry\nSuggestion: from hub"},
      {code:"AUTH_FAILED",error:"Rejected\nSuggestion: from proxy"},
      {code:"TOKEN_EXPIRED",error:"Expired\nSuggestion: from proxy"},
      {error:"Offline",suggestion:["wait","retry"]},
      {error:"Busy",suggestion:null},
      {error:"Busy",suggestion:false},
      {error:"Busy",suggestion:""},
    ]){
      await compareReply(list,false);
      await compareReply(["secrets","list"],false);
      if(target==="GET /v1/profiles")await compareReply(["profile","list","--json"],false);
    }
  }
  for(const extra of [nestedJson, '"\\ud800"', "[".repeat(540)+"0"+"]".repeat(540)]){
    code=200;
    target="GET /v1/profiles";
    reply='{"extra":'+extra+',"profiles":[{'+row+'}],"canManageProfiles":true}';
    await compareReply(["profile","list"],true);
    reply='{"profiles":[{"extra":'+extra+','+row+'}],"services":[{"kind":"future","extra":'+extra+'}]}';
    await compareReply(list,true);
    reply='{"profiles":[{'+row+'}],"canManageProfiles":false,"extra":'+extra+'}';
    await compareReply(["profile","remove","secrets","demo"],false);
    assert.deepEqual(calls,[target]);
    target=credentials;
    reply='{"extra":'+extra+','+grant+'}';
    await compareReply(list,true);
    code=503;
    reply='{"extra":'+extra+','+detail+'}';
    await compareReply(list,false);
    await compareReply(["secrets","list"],false);
  }
  target=credentials;
  code=503;
  const wide='"'+"x".repeat(11*1024*1024)+'"';
  for(const extra of [nestedJson,wide]){
    reply='\ufeff{"code":"AUTH_FAILED","extra":'+extra+','+detail+'}';
    await compareReply(list,false);
    reply+="!";
    await compareReply(list,false);
  }
  // Error fields recovered from an oversized reply still pass through
  // local redaction before anything reaches the terminal.
  reply=JSON.stringify({error:token(base),suggestion:encodeURIComponent(token(base)),extra:JSON.parse(wide)});
  const redacted=await run(list);
  assert.equal(redacted.status,5);
  assert.equal((redacted.out+redacted.err).split("[redacted]").length-1,2);
  assert(!redacted.out.includes("private-fixture")&&!redacted.err.includes("private-fixture"));
  code=200;
  reply='{'+grant+',"extra":[}';
  await compareReply(list,false);
  reply='{'+grant+'}{}';
  await compareReply(list,false);
  code=503;
  reply='{"error":1e400,"suggestion":"Try again"}';
  await compareReply(list,false);
  reply='{"error":"missing \\ud800","suggestion":"Try again"}';
  await compareReply(["secrets","list"],false);
  target="POST /v1/profiles/secrets/demo/credentials";
  for(const detail of [false,0,42,["busy",null,"retry"],{message:"failed"},null,""]){
    for(code of [401,503]){
      reply={error:detail,suggestion:"Try later"};
      const args=["secrets","list","--json"];
      const expected=await run(args,true);
      assert.notEqual(expected.status,0);
      assert.deepEqual(expected.calls,["GET /v1/profiles",target]);
      assert.deepEqual(await run(args),expected);
      count++;
    }
  }
  const offline="http://hub.invalid";
  const args=["secrets","list","--json"];
  const expected=await run(args,true,offline);
  assert.equal(expected.status,4);
  assert.deepEqual(await run(args,false,offline),expected);
  count++;
  reply=undefined;
  const login=["login",base,"--no-browser","--name","test","--json"];
  for(const [route,command] of [
    ["GET /v1/profiles",["profile","list"]],
    ["POST /v1/profiles/secrets/demo/credentials",["secrets","list","--json"]],
    ["PUT /v1/profiles/secrets/demo",["secrets","set","KEY",secret]],
    ["PATCH /v1/profiles/secrets/demo",["profile","rename","secrets","demo","other"]],
    ["DELETE /v1/profiles/secrets/demo",["profile","remove","secrets","demo"]],
    ["GET /v1/sessions/whatsapp/demo",["whatsapp","status","--profile","demo"]],
    ["POST /v1/device",login],
    ["POST /v1/device/token",login],
  ] as const){
    target=route;
    code=503;
    const result=await run([...command]);
    assert.equal(result.status,5,route);
    assert.equal(result.calls.filter(c=>c===route).length,1,route);
    const output=result.out+result.err;
    for(const value of [token(base),deviceCode,secret]){
      assert(!output.includes(value)&&!output.includes(encodeURIComponent(value)),route);
    }
    assert.equal(output.split("[redacted]").length-1,2,route);
  }
  // Reports use separate fields. Redact both before rendering the doctor
  // fix or returning just the status message.
  target="GET /v1/profiles";
  reply={error:"Unavailable\nSuggestion: "+token(base),suggestion:["Remove",token(base)]};
  for(const args of [["doctor"],["status","--json"]]){
    const report=await run(args);
    assert.equal(report.status,1);
    assert.deepEqual(report.calls,[target]);
    assert(![report.out,report.err].some(s=>s.includes("private-fixture")));
    if(args[0]==="doctor")assert.match(report.out,/— \[redacted\]\n    fix: \[redacted\]\n$/);
    else assert.equal(report.err,"Error: [redacted]\n");
  }
  reply={error:"Unavailable",suggestion:{nested:[{value:token(base)}]}};
  const nested=await run(list);
  assert.equal(nested.status,5);
  assert.deepEqual(nested.calls,[target]);
  assert(!nested.out.includes("private-fixture")&&!nested.err.includes("private-fixture"));
  assert.equal(JSON.parse(nested.out).suggestion,"[redacted]");
  // An error quoting the last item in a large import is still private.
  target="PUT /v1/profiles/secrets/demo";
  const file=home+"/batch.env";
  writeFileSync(file,Array.from({length:5000},(_,i)=>"VAR_"+i+"=value-"+i+"\n").join("")+"KEY="+secret+"\n");
  reply={code:"PERMISSION_DENIED",error:"x".repeat(8192)+secret,suggestion:"Review permissions"};
  const result=await run(["secrets","import",file]);
  assert.equal(result.status,2);
  assert.deepEqual(result.calls,["GET /v1/profiles","POST /v1/profiles/secrets/demo/credentials",target]);
  assert(!result.err.includes(secret));
  assert.match(result.err,/\[redacted\]/);
  assert.match(result.err,/Review permissions/);
  console.log(count+" hub response comparisons, 12 redaction checks and large secret import passed");
}finally{hub.stop(true);rmSync(home,{recursive:true,force:true})}
