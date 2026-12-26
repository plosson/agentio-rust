import {holdWriter} from "./hold-writer";
import {encryptVault, decryptVault} from "../../src/vault/crypto";
import {strict as assert} from "node:assert";
import {existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync} from "node:fs";
import {createHash} from "node:crypto";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {createInterface} from "node:readline";
assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const phrase="temporary definition passphrase";
const definition={v:1,url:"https://example.test/one",displayName:"Sample",
  catalog:{fetchedAt:"2026-01-01",fromProfile:"one",hash:"fixture",
    tools:[{name:"search",slug:"search",inputSchema:{type:"object",properties:{cost:{type:"number",multipleOf:1e-6,maximum:1e20}}},access:"read"}]}};
async function exercise(cmd:string[]){
  const home=mkdtempSync("/tmp/mcp-definitions-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_KEEPALIVE_HOURS:"0"};
  function cli(...args:string[]){
    const child=Bun.spawnSync([...rust,...args],{env,timeout:10000});
    assert.equal(child.exitCode,0,child.stderr.toString());
    return child.stdout.toString().trim();
  }
  cli("vault","init","--no-migrate");
  const path=readFileSync(home+"/vault.path","utf8").trim();
  const credentials={sample:{one:{v:1,auth:"none"},two:{v:1,auth:"none"}}};
  const data={version:1,config:{profiles:{sample:["one",{name:"two",readOnly:true}]},mcp:{sample:definition}},credentials};
  // Imported definitions stay visible for repair, even if they cannot
  // register a profile plugin. One broken server must not affect its peers.
  const broken={
    conflict:{...definition,catalog:{...definition.catalog,tools:[{...definition.catalog.tools[0],slug:"tools"}]}},
    blank:{...definition,displayName:"  "},
    incomplete:{...definition,catalog:null},
  };
  for(const [id,entry] of Object.entries(broken)){
    data.config.profiles[id]=["one"];
    data.config.mcp[id]=entry;
    data.credentials[id]={one:{v:1,auth:"none"}};
  }
  writeFileSync(path,await encryptVault(JSON.stringify(data),phrase));
  const child=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
  const timer=setTimeout(()=>child.kill("SIGKILL"),60000);
  const exit=once(child,"exit"),lines=createInterface({input:child.stdout!});
  child.stderr!.resume();
  const events:any[]=[];
  try {
    const {url}=JSON.parse((await once(lines,"line"))[0]);
    const manager=cli("key","create","manager","--url",url,"--profiles","sample/one,sample/two","--can-manage-profiles");
    const scoped=cli("key","create","scoped","--url",url,"--profiles","sample/one","--can-manage-profiles");
    const reader=cli("key","create","reader","--url",url,"--profiles","sample/one");
    async function request(status:number,body?:object,key=manager){
      const res=await fetch(url+"/v1/services/sample",{method:body?"PUT":"GET",body:body instanceof Uint8Array?body:JSON.stringify(body),headers:{
        "content-type":"application/json",authorization:"Bearer "+key},signal:AbortSignal.timeout(6000)});
      const value=await res.json();
      assert.equal(res.status,status,JSON.stringify(value));
      if(status!==403 || key!==scoped) events.push({status,value});
      return value;
    }
    const owner=cli("key","create","owner","--url",url,"--all","--can-manage-profiles");
    const headers={authorization:"Bearer "+owner,"content-type":"application/json"};
    async function probe(id:string,registered:boolean){
      const base=url+"/v1/profiles/"+id+"/one";
      for(const suffix of ["","/credentials","/credentials?refresh=false"]){
        const res=await fetch(base+suffix,{method:suffix?"POST":"GET",headers,signal:AbortSignal.timeout(6000)});
        const value=await res.json();
        events.push({id,suffix,status:res.status,value});
        assert.equal(res.status,registered||!suffix?200:404,cmd[0]+":"+id+suffix);
        if(!suffix)assert.equal(value.status,"ok");
        else if(!registered)assert.equal(value.code,"NOT_FOUND");
        else assert.equal(value.credentials.auth,"none");
      }
    }
    await probe("sample",true);
    for(const id of Object.keys(broken))await probe(id,false);
    const repair=url+"/v1/services/conflict";
    const snapshot=await (await fetch(repair,{headers})).json();
    assert(snapshot.hash);
    const repaired=await fetch(repair,{method:"PUT",headers,body:JSON.stringify({kind:"mcp",ifHash:snapshot.hash,definition})});
    assert.equal(repaired.status,200);
    await probe("conflict",true);
    const original=await request(200);
    const change={kind:"mcp",ifHash:original.hash,definition:{...definition,url:"https://example.test/two"}};
    await request(403,change,reader);
    await request(400,{...change,ifHash:"stale"});
    if(cmd===rust)await request(403,change,scoped);
    assert.deepEqual(await request(200),original);
    await request(400,Buffer.from("\ufeff\ufeff"+JSON.stringify(change)));
    const updated=await request(200,Buffer.from("\ufeff"+JSON.stringify(change)));
    assert.notEqual(updated.hash,original.hash);
    await request(400,change);
    const latest=await request(200,undefined,scoped);
    assert.equal(latest.definition.url,change.definition.url);
    await request(200,{...change,ifHash:latest.hash,definition:{...latest.definition,displayName:"New name"}},scoped);
    const renamed=await request(200);
    for(const displayName of ["\ufeff","\u0085"]){
      const update={...change,ifHash:renamed.hash,definition:{...renamed.definition,displayName}};
      await request(displayName==="\ufeff"?400:200,update);
    }
    const revision=await request(200);
    // Local discovery accepts these server fields, but a hub import still
    // enforces its wire schema and cannot replace the last valid revision.
    const oversized=Array.from({length:2001},(_,i)=>({...revision.definition.catalog.tools[0],name:"get"+i,slug:"get"+i}));
    await request(400,{...change,ifHash:revision.hash,definition:{...revision.definition,
      catalog:{...revision.definition.catalog,tools:oversized}}});
    for(const overrides of [{inputSchema:{properties:{"30":{type:"boolean"}}}},{description:"   "},
      {slug:"x".repeat(65)},{description:"a".repeat(20001)},{outputSchema:null},{annotations:{readOnlyHint:"yes"}}]){
      const entry=revision.definition;
      const tools=[{...entry.catalog.tools[0],...overrides}];
      await request(400,{...change,ifHash:revision.hash,definition:{...entry,catalog:{...entry.catalog,tools}}});
    }
    const numeric={...change,ifHash:revision.hash,definition:{...revision.definition,displayName:"Numeric"}};
    const wire=JSON.stringify(numeric).replace('"v":1,','"v":1.0,').replace('"multipleOf":0.000001','"multipleOf":1e-6');
    const changed=await request(200,Buffer.from(wire));
    assert.equal((await request(200)).hash,changed.hash);
    const saved=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    assert.deepEqual(saved.credentials.sample,credentials.sample);
    if(cmd===rust){
      // Concurrent editors both read the same revision. Only one can win.
      let writes:Promise<Response>[]=[];
      await holdWriter(home,async()=>{
        writes=["Alpha","Beta"].map(displayName=>fetch(url+"/v1/services/sample",{
          method:"PUT",headers,signal:AbortSignal.timeout(6000),
          body:JSON.stringify({kind:"mcp",ifHash:changed.hash,definition:{...numeric.definition,displayName}})
        }));
        await Bun.sleep(100);
        assert.equal((await fetch(url+"/health",{signal:AbortSignal.timeout(1500)})).status,200);
      });
      const replies=await Promise.all(writes);
      assert.deepEqual(replies.map(r=>r.status).sort(),[200,400]);
      const winner=await replies.find(r=>r.ok)!.json();
      const storedDefinition=await (await fetch(url+"/v1/services/sample",{headers})).json();
      assert.equal(storedDefinition.hash,winner.hash);
      // A fresh key's first read updates lastUsedAt. Wait for that write
      // before simulating a vault edit while the profile lock is occupied.
      const key=cli("key","create","waiting","--url",url,"--profiles","conflict/one");
      const before=readFileSync(path,"utf8");
      const hash=createHash("sha256").update(JSON.stringify(["conflict","one"])).digest("hex");
      const lock=Bun.spawn(["flock",home+"/refresh-locks/"+hash,"sh","-c","echo ready; read line"],
        {stdin:"pipe",stdout:"pipe",timeout:12000});
      const route=url+"/v1/profiles/conflict/one/credentials";
      let pending:Promise<Response>;
      try{
        assert(!(await lock.stdout.getReader().read()).done);
        pending=fetch(route,{method:"POST",headers:{authorization:"Bearer "+key},signal:AbortSignal.timeout(10000)});
        for(let i=0;i<200&&readFileSync(path,"utf8")===before;i++)await Bun.sleep(20);
        const current=readFileSync(path,"utf8");
        assert.notEqual(current,before);
        const edited=JSON.parse(await decryptVault(current,phrase));
        delete edited.config.mcp.conflict;
        writeFileSync(path,await encryptVault(JSON.stringify(edited),phrase));
        const stored=await fetch(route+"?refresh=false",{method:"POST",headers});
        assert.equal(stored.status,404);
      }finally{
        lock.stdin.end("release\n");
        await lock.exited;
      }
      const response=await pending;
      assert.equal(response.status,409);
      assert(!("credentials" in await response.json()));
    }
    // A corrupt profile list must never make an occupied name free.
    const damaged=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
    for(const entries of [{name:"one"},[null]]){
      damaged.config.profiles.sample=entries;
      writeFileSync(path,await encryptVault(JSON.stringify(damaged),phrase));
      for(const method of ["PUT","DELETE"]){
        const res=await fetch(url+"/v1/services/sample",{method,headers,signal:AbortSignal.timeout(6000),
          body:method==="PUT"?JSON.stringify({kind:"mcp",definition}):undefined});
        const failure=await res.json();
        assert.equal(res.status,500,JSON.stringify(failure));
        events.push({method,status:res.status,failure});
        const after=JSON.parse(await decryptVault(readFileSync(path,"utf8"),phrase));
        assert.deepEqual(after.config,damaged.config);
      }
    }
    return events;
  } finally {
    child.kill();await exit;clearTimeout(timer);lines.close();rmSync(home,{recursive:true,force:true});
  }
}
const expected=await exercise(reference);
assert.deepEqual(await exercise(rust),expected);
console.log(expected.length+" MCP definition comparisons and scoped URL guard passed");
