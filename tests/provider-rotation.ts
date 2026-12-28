import assert from "node:assert/strict";
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
import {https,listener} from "./provider-https";
import {createHash} from "node:crypto";
import {holdFile} from "./hold-writer";
import {withDashboard} from "./with-dashboard";

assert(https);
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const phrase="temporary concurrent renewal",home=mkdtempSync("/tmp/rotation-"),file=home+"/vault.enc";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:phrase,
  AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_ATLASSIAN_CLIENT_ID:"demo-id",AGENTIO_ATLASSIAN_CLIENT_SECRET:"demo-secret"};
const bun=["bun","--preload","./tests/atlassian-test-app.ts","../src/index.ts"],rust=["./target/release/agentio"];
const grant=(name:string)=>({cloudId:"team",siteUrl:"https://team.example.test",accessToken:"old-"+name,
  refreshToken:"private-"+name,expiryDate:1});
const names=["shared","retry","parallel","replace","lock","local","remote"];
const profiles=names.map(name=>({name,readOnly:true,description:"original"}));
const jira=Object.fromEntries(names.map(name=>[name,grant(name)]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{jira:profiles}},credentials:{jira}}),phrase);
writeFileSync(home+"/vault.path",file);
const snapshot=async()=>JSON.parse(await decryptVault(readFileSync(file,"utf8"),phrase));
const calls:string[]=[];
let held="",release=()=>{};
const provider=Bun.serve({...listener,async fetch(req){
  if(new URL(req.url).hostname==="api.atlassian.com"){
    assert(new URL(req.url).pathname.endsWith("/project/search"));
    assert.match(req.headers.get("authorization")!,/^Bearer new-(local|remote)$/);
    return Response.json({values:[{id:"1",key:"TEAM",name:"Team"}],isLast:true});
  }
  assert.equal(req.url,"https://auth.atlassian.com/oauth/token");
  const body=await req.json();
  assert.equal(body.grant_type,"refresh_token");
  const name=body.refresh_token.slice("private-".length);
  assert(names.includes(name));
  calls.push(name);
  if(name===held){
    held="";
    await new Promise<void>(resolve=>{release=resolve});
    if(name==="retry")return Response.json({error:"rejected"},{status:400});
  }
  return Response.json({access_token:"new-"+name,refresh_token:"private-next-"+name,expires_in:3600});
}});
async function waitForProvider(name:string){
  for(let i=0;i<200&&held;i++)await Bun.sleep(20);
  assert.equal(held,"",name+" did not reach provider");
}
async function exercise(cmd:string[]){
  writeFileSync(file,seed);
  calls.length=0;
  try{
    return await withDashboard(cmd,async(base,cookie)=>{
      const url=new URL(base).origin;
      const key=Bun.spawnSync([...cmd,"key","create","fixture","--url",url,"--can-manage-profiles","--all","--requests-per-minute","unlimited"],
        {env,stdin:"ignore",timeout:10000});
      assert.equal(key.exitCode,0,key.stderr.toString());
      const authorization="Bearer "+key.stdout.toString().trim();
      async function send(path:string,method="POST",body?:object){
        const owner=path.startsWith("/ui/");
        const res=await fetch(url+path,{method,headers:{"content-type":"application/json",...(owner?{cookie}:{authorization})},
          body:JSON.stringify(body),signal:AbortSignal.timeout(12000)});
        const raw=await res.text();
        assert(!raw.includes("private-")&&!raw.includes("demo-secret"));
        const data=raw?JSON.parse(raw):null;
        if(data?.credentials?.expiryDate>1){
          assert(data.credentials.expiryDate>Date.now()+3500000);
          data.credentials.expiryDate="renewed";
        }
        return {status:res.status,data};
      }
      const api="/v1/profiles/jira/";
      const read=(name:string,query="")=>send(api+name+"/credentials"+query);
      async function begin(name:string){
        held=name;
        const first=read(name);
        await waitForProvider(name);
        return {first};
      }
      const results=[];
      for(const name of ["shared","retry"]){
        const {first}=await begin(name);
        const queue=Array.from({length:5},()=>read(name));
        const stored=await read(name,"?refresh=false");
        assert.equal(stored.data.credentials.accessToken,"old-"+name);
        assert.equal(stored.data.refreshed,false);
        if(name==="shared"){
          const other=await read("parallel");
          assert.equal(other.data.credentials.accessToken,"new-parallel");
          const edit=await send("/ui/api/profiles/jira/shared","PATCH",{description:"updated"});
          assert.equal(edit.status,200);
        }
        assert.equal(calls.filter(n=>n===name).length,1);
        release();
        const head=await first,rows=await Promise.all(queue);
        assert.equal(head.status,name==="shared"?200:409);
        assert.equal(rows.filter(row=>row.data.refreshed).length,name==="shared"?0:1);
        for(const row of rows){
          assert.equal(row.data.credentials.accessToken,"new-"+name);
          assert.equal(row.data.readOnly,true);
        }
        const data=await snapshot();
        assert.equal(data.config.profiles.jira[0].description,"updated");
        assert.equal(data.credentials.jira[name].refreshToken,"private-next-"+name);
        results.push({head,stored,rows:rows.sort((a,b)=>Number(a.data.refreshed)-Number(b.data.refreshed))});
      }
      assert.deepEqual(calls,["shared","parallel","retry","retry"]);
      // Rust guards late writes even when a profile is replaced or the
      // vault is locked while the authorization server is answering.
      if(cmd===rust){
        // The local CLI and the hub can share a vault. Whichever process
        // reaches the provider first owns the only exchange for this grant.
        for(const name of ["local","remote"]){
          const local=async()=>{
            const child=Bun.spawn([...rust,"jira","projects","--profile",name],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
            const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
            assert.equal(status,0,err);
            assert.match(out,/Team/);
          };
          held=name;
          let cli=name==="local"?local():undefined;
          let hub=name==="remote"?read(name):undefined;
          await waitForProvider(name);
          cli??=local();
          hub??=read(name);
          const stored=await read(name,"?refresh=false");
          assert.equal(stored.data.credentials.accessToken,"old-"+name);
          release();
          const [result]=await Promise.all([hub,cli]);
          assert.equal(result.data.credentials.accessToken,"new-"+name);
          assert.equal(result.data.refreshed,name==="remote");
          assert.equal(calls.filter(n=>n===name).length,1);
          assert.equal((await snapshot()).credentials.jira[name].refreshToken,"private-next-"+name);
        }
        const replacement={...grant("replacement"),expiryDate:Date.now()+3600000};
        const pending=await begin("replace");
        const edit=await send(api+"replace","PUT",{credentials:replacement,replaceOnly:true});
        assert.equal(edit.status,201);
        release();
        assert.equal((await pending.first).status,409);
        assert.deepEqual((await snapshot()).credentials.jira.replace,replacement);
        const closing=await begin("lock");
        const queued=read("lock");
        assert.equal((await send("/ui/api/lock","POST",{})).status,204);
        assert.equal((await closing.first).status,503);
        assert.equal((await queued).status,503);
        // Unlock before the old response arrives. Reacquire its per-profile
        // lock as a barrier so the assertion never depends on a fixed sleep.
        assert.equal((await send("/ui/api/unlock","POST",{passphrase:phrase})).status,200);
        const lockId=createHash("sha256").update(JSON.stringify(["jira","lock"])).digest("hex");
        release();
        await holdFile(home+"/refresh-locks/"+lockId,async()=>{
          assert.deepEqual((await snapshot()).credentials.jira.lock,jira.lock);
          const stored=await read("lock","?refresh=false");
          assert.equal(stored.status,200);
          assert.equal(stored.data.credentials.accessToken,"old-lock");
        });
        assert.equal(calls.filter(n=>n==="lock").length,1);
      }
      return results;
    },env);
  }finally{release()}
}
try{
  const expected=await exercise(bun);
  assert.deepEqual(await exercise(rust),expected);
  const before=calls.length;
  for(const cmd of [rust,bun]){
    await withDashboard(cmd,async(base,cookie)=>{
      const report=await fetch(base+"status?test=false",{headers:{cookie}});
      assert.equal(report.status,200);
      const rows=(await report.json()).services.jira;
      assert.equal(rows.find((row:any)=>row.profile==="shared").description,"updated");
      const data=await snapshot();
      for(const name of ["shared","retry","parallel","local","remote"])
        assert.equal(data.credentials.jira[name].refreshToken,"private-next-"+name);
      assert.equal(data.credentials.jira.replace.accessToken,"old-replacement");
      assert.deepEqual(data.credentials.jira.lock,jira.lock);
    },env);
  }
  assert.equal(calls.length,before);
  console.log("Concurrent Jira refresh, retry, metadata edit, replacement, lock and restart checks passed");
}finally{provider.stop(true);rmSync(home,{recursive:true,force:true})}
