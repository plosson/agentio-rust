import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { spawn } from "node:child_process";
import { createConnection } from "node:net";
import { once } from "node:events";
import { createInterface } from "node:readline";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const phrase="temporary dashboard passphrase";
async function exercise(cmd:string[]){
  const home=mkdtempSync("/tmp/admin-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
  function cli(args:string[]){
    const child=Bun.spawnSync([...rust,...args],{env,timeout:10000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  cli(["vault","init","--no-migrate"]);
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
  const timer=setTimeout(()=>child.kill("SIGKILL"),120000);
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  child.stderr!.resume();
  const events:any[]=[];
  try {
    const {url}=JSON.parse((await once(lines,"line"))[0]);
    const ids=new Map<string,string>();
    function alias(id:string,kind:string){
      if(!ids.has(id))ids.set(id,kind+ids.size);
      return ids.get(id)!;
    }
    const clean=(value:string)=>[...ids].reduce((s,[id,label])=>s.replaceAll(id,label),value);
    let cookie="",secure=false;
    async function request(route:string,method="GET",body?:unknown,raw?:string){
      const device=route.startsWith("/v1/");
      const response=await fetch(url+(device?"":"/ui/api/")+route,{method,
        headers:{"content-type":"application/json",cookie:device?"":cookie,...(secure?{"x-forwarded-proto":"https"}:{})},
        body:raw??JSON.stringify(body),signal:AbortSignal.timeout(6000)});
      const header=response.headers.get("set-cookie");
      if(header)cookie=header.split(";")[0];
      const result=response.status===204?null:await response.json();
      const value=JSON.parse(JSON.stringify(result,(key,v)=>{
        if(key==="secretHash")assert.fail("private hash in public response");
        if(key==="token" || key==="deviceCode"){
          assert(device||route.startsWith("keys"));
          return alias(v,key);
        }
        if(key==="hint"){assert.equal(v.length,4);return alias(v,key)}
        if(key==="userCode"){
          const label=alias(v,key);
          ids.set(v.replace("-","/"),label+"/split");
          ids.set(v.toLowerCase().replace("-","%20"),label+"/space");
          return label;
        }
        if(key==="id" || (key==="replaced" && v))return alias(v,"key");
        if(key==="lastUsedAt"||key==="createdAt"||key==="expiresAt"){assert(Number.isFinite(Date.parse(v)));return key}
        return typeof v==="string"?clean(v):v;
      }));
      events.push({route:clean(route),method,status:response.status,type:response.headers.get("content-type"),cache:response.headers.get("cache-control"),value,
        cookie:header?.replace(/agentio_session=[^;]+;/,"agentio_session=ID;")});
      return result;
    }
    const unlock=()=>request("unlock","POST",{passphrase:phrase});
    const start=(args:object)=>request("/v1/device","POST",{name:"fixture",...args});
    const poll=({deviceCode}:any)=>request("/v1/device/token","POST",{deviceCode});
    async function dashboardRoutes(){
      // Unknown dashboard pages must use the browser session, even outside /api/.
      for(const path of ["/ui/api","/ui/missing","/ui/icon.jpg","/ui/api/session"]){
        for(const method of ["GET","HEAD"]){
          const res=await fetch(url+path,{method,headers:{cookie,"sec-fetch-site":"cross-site"}});
          events.push({path,method,status:res.status,value:method==="HEAD"?null:await res.json()});
        }
      }
    }
    async function fallbackRoutes(token?:string){
      const headers=token?{authorization:"Bearer "+token}:{};
      for(const [path,method] of [
        ["/missing","GET"],["/v1","GET"],["/health","POST"],["/install.md","HEAD"],
        ["/favicon.ico","PUT"],["/","POST"],["/missing?q=1","GET"],
        ["/v1/device","GET"],["/v1/device/token","DELETE"],["/v1/unknown","GET"],
        ["/v1/profiles","POST"],["/v1/device/","POST"]
      ]){
        const res=await fetch(url+path,{method,headers,redirect:"manual",signal:AbortSignal.timeout(6000)});
        events.push({path,method,status:res.status,value:method==="HEAD"?null:await res.json()});
      }
    }
    // Send separate Cookie lines as they can arrive from a proxy. Fetch
    // would combine them before they reach the daemon.
    async function splitCookies(fields:string[]){
      const {hostname,host,port}=new URL(url);
      const socket=createConnection({host:hostname,port:Number(port)});
      socket.setTimeout(5000,()=>socket.destroy(Error("session probe timed out")));
      try{
        await once(socket,"connect");
        socket.write(["GET /ui/api/session HTTP/1.1","Host: "+host,"Connection: close",
          ...fields.map(value=>"Cookie: "+value),"",""].join("\r\n"));
        let reply="";
        for await(const chunk of socket)reply+=chunk.toString();
        assert.match(reply.split("\r\n")[0],/^HTTP\/1\.1 200 /);
        const {authenticated}=JSON.parse(reply.split("\r\n\r\n")[1]);
        events.push({route:"split cookie",authenticated});
      }finally{socket.destroy()}
    }
    // The listener parses an HTTP authority before using the proxy scheme.
    for(const host of ["Hub.Example.Test:443","Hub.Example.Test:80","Hub.Example.Test:8443",
        "Hub.Example.Test:008080","Hub.Example.Test:","[::1]:7890"]){
      const headers={host,"x-forwarded-proto":"https"};
      const guide=await fetch(url+"/install.md",{headers});
      const login=(await guide.text()).match(/agentio login (https?:\/\/\S+)/)?.[1];
      const mcp=await fetch(url+"/mcp",{method:"POST",headers,body:JSON.stringify({jsonrpc:"2.0",method:"initialize",id:1})});
      const icon=mcp.ok?(await mcp.json()).result.serverInfo.icons[0].src:null;
      events.push({route:"proxy "+host,guide:guide.status,login,mcp:mcp.status,icon});
    }
    await dashboardRoutes();
    await request("authorize");
    await unlock();
    await dashboardRoutes();
    await fallbackRoutes();
    await splitCookies(["locale=en",cookie]);
    await splitCookies(["locale=en","theme=dark; "+cookie,"other=value"]);
    await splitCookies([cookie,"locale=en"]);
    await splitCookies(["agentio_session",cookie]);
    await splitCookies(["agentio_session=",cookie]);
    await splitCookies(["agentio_session=expired",cookie]);
    const first=cookie;
    secure=true;
    await unlock();
    assert(first!==cookie);
    await request("logout","POST",{});
    await request("session");
    cookie=first;
    assert((await request("session")).authenticated);
    for(const path of ["passkeys","passkeys/no/such","passkeys-other"])await request(path);
    for(const path of ["passkeys/missing","passkeys/%ff","passkeys/one/two"])await request(path,"DELETE");
    for(const path of ["register/options","register/verify","register/finish","unlock/options","notify/test","register/invalid"])
      await request("passkeys/"+path,"POST",{});
    await request("passkeys/notify","PUT",{profile:"missing"});
    await request("passkeys/notify","PUT",{profile:null});
    await request("passkeys/handoff","POST",{});
    await request("passkeys/unlock","POST",{response:[]});
    for(const input of [{name:""},{nameIsDefault:42},{scopes:[]},{scopes:["other"]},{scopes:null}])
      await start(input);
    await poll({});
    // A dashboard can round-trip additional metadata. Validate it without
    // treating it as part of the key, even past the general JSON tree limit.
    const deep="[".repeat(800)+"0"+"]".repeat(800);
    const post=(route:string,raw:string)=>request(route,"POST",undefined,raw);
    const created=await post("keys",`{"name":"workstation","allowedProfiles":"*","url":${JSON.stringify(url)},"context":${deep}}`);
    assert.equal(created.key?.name,"workstation",cmd[0]+" "+JSON.stringify(created.error));
    const id="keys/"+created.key.id;
    const patch=(raw:string)=>request(id,"PATCH",undefined,raw);
    assert.equal((await patch(`{"name":${deep},"name":"tablet","readOnly":true,"context":1e999}`)).name,"tablet");
    for(const bad of [
      `{"name":"ignored","readOnly":${deep}}`, `{"name":"ignored","allowedProfiles":["secrets/test",${deep}]}`,
      '{"name":"ignored","requestsPerMinute":1e999}', `{"name":"ignored","context":${deep},}`,
      `{"name":"ignored","context":${deep}}{}`, deep,
    ])await patch(bad);
    const saved=(await request("keys")).keys.find((k:any)=>k.id===created.key.id);
    assert.equal(saved.name,"tablet");
    assert.equal(saved.readOnly,true);
    assert.equal(saved.allowedProfiles,"*");
    assert.equal("context" in saved,false);
    await post(id+"/rotate",`{"url":${JSON.stringify(url)},"name":${deep}}`);
    await request(id,"DELETE");
    const extra=await post("/v1/device",`{"name":"portable","context":${deep}}`);
    await post("authorize/"+extra.userCode,`{"approve":false,"context":${deep}}{}`);
    assert.equal((await poll(extra)).status,"pending");
    await post("authorize/"+extra.userCode,`{"approve":false,"context":${deep}}`);
    assert.equal((await post("/v1/device/token",`{"deviceCode":${JSON.stringify(extra.deviceCode)},"context":${deep}}`)).status,"denied");
    await post("/v1/device",`{"name":"bad scopes","scopes":["profiles:read",${deep}]}`);
    const a=await start({}),b=await start({name:"second",scopes:["profiles:manage","profiles:read","profiles:read"]});
    await poll(a);
    const list=await request("authorize");
    assert.deepEqual(list.requests.map((r:any)=>r.userCode),[a.userCode,b.userCode]);
    for(const r of list.requests)assert.equal(Date.parse(r.expiresAt)-Date.parse(r.createdAt),600000);
    const route="authorize/"+a.userCode;
    // Long s uppercases to S before punctuation is stripped, making this code too long.
    await request("authorize/%C5%BF"+a.userCode);
    await request(route.replace("-","/"));
    await request(route+"/");
    await request("authorize/");
    await request("authorize/%ff");
    await request("keys/%zz","DELETE");
    await request("authorize/unknown","PATCH",{});
    await request("authorize/unknown","POST",[]);
    await request(route,"POST",{approve:false});
    await request(route);
    await poll(a);
    await poll(a);
    const authorize="authorize/"+b.userCode;
    await request("authorize/"+b.userCode.toLowerCase().replace("-","%20"));
    await request(authorize,"POST",{approve:true,url:"bad"});
    await poll(b);
    const approved=await post(authorize,`{"approve":true,"url":${JSON.stringify(url)},"name":"override","readOnly":false,"allowedProfiles":${deep}}`);
    assert.equal(approved.key.name,"second");
    assert.equal(approved.key.readOnly,true);
    const issued=await poll(b);
    assert.deepEqual(issued.key,approved.key);
    await poll(b);
    const key="keys/"+issued.key.id;
    await request(key,"PATCH",{name:"changed",requestsPerMinute:null});
    const stale=await start({replaces:issued.token,nameIsDefault:true,scopes:["profiles:read"]});
    await request("authorize");
    const rotated=await request(key+"/rotate","POST",{url});
    await request("authorize");
    const pending=await start({replaces:rotated.token,nameIsDefault:true,scopes:["profiles:write"]});
    await request("authorize");
    await request("authorize/"+stale.userCode,"POST",{approve:true,url});
    await poll(stale);
    await request("keys");
    const replacement=await request("authorize/"+pending.userCode,"POST",{approve:true,url});
    assert.equal(replacement.replaced,issued.key.id);
    await poll(pending);
    await request("keys");
    await request(key,"DELETE");
    await request("keys/"+replacement.key.id,"DELETE");
    for(const [suffix,method] of [["/rotate","PATCH"],["/","POST"],["","POST"],["/nested","PATCH"]])
      await request(key+suffix,method,[]);
    const manual=await start({});
    await request("authorize/"+manual.userCode,"POST",{approve:true,name:"manual",allowedProfiles:[],url});
    const manualKey=await poll(manual);
    await fallbackRoutes(manualKey.token);
    await request("keys");
    await unlock();
    await request("lock","POST",{});
    cookie=first;
    await request("session");
    await request("authorize");
    await fallbackRoutes();
    return events;
  }finally{
    child.kill();await exit;clearTimeout(timer);rmSync(home,{recursive:true,force:true});
  }
}
const expected=await exercise(reference),actual=await exercise(rust);
assert.equal(actual.length,expected.length);
let failures=0;
for(const [i,event] of expected.entries()){
  try {assert.deepEqual(actual[i],event)}
  catch(e){console.error(i,event.route??event.path,String(e).slice(0,500)); failures++;}
}
assert.equal(failures,0);
console.log(expected.length,"dashboard access comparisons passed");
