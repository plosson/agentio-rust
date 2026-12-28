import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const phrase="temporary Kite approval fixture";
const profiles=[{name:"reader",readOnly:true,description:"View"},{name:"writer",description:"Edit"}];
const calls:string[]=[];
let name="",approval="",workspace="";
const provider=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const {origin,pathname}=new URL(req.url);
  calls.push(req.method+" "+pathname);
  if(pathname==="/api/auth/device"){
    assert(!req.headers.has("authorization"));
    return Response.json({deviceCode:"private-code",userCode:"APPROVE",verificationUrl:origin+"/verify",
      expiresInSeconds:15,intervalSeconds:1});
  }
  if(pathname==="/api/auth/device/token"){
    assert(!req.headers.has("authorization"));
    assert.deepEqual(await req.json(),{deviceCode:"private-code"});
    if(approval==="denied")return Response.json({state:"denied"},{status:403});
    return Response.json({state:"approved",token:"private-"+name,expiresAt:"2099-01-01T00:00:00Z"});
  }
  assert.equal(req.headers.get("authorization"),"Bearer private-"+name);
  if(pathname==="/api/auth/me")return Response.json({email:approval==="invalid"?{toString:false}:name+"@example.org"});
  if(pathname==="/api/workspaces")return Response.json({workspaces:[
    {id:"inbox",name:"Inbox"},{id:"ws_1",name:"Team"},{id:"Team",name:"Design"}
  ]});
  if(pathname==="/api/artifacts/art_a/workspace"){
    assert.equal(name,"writer");
    assert.equal(req.method,"PUT");
    workspace=(await req.json()).workspaceId;
    return Response.json({});
  }
  if(pathname==="/api/artifacts")return Response.json({artifacts:[
    {id:"art_a",type:"markdown",title:"Sample",version:1,workspaceId:workspace}
  ]});
  return new Response(null,{status:404});
}});
const baseUrl=provider.url.origin+"///";
const grants=Object.fromEntries(profiles.map(p=>[p.name,{baseUrl,token:"private-old",email:"old@example.org"}]));
const seed=await encryptVault(JSON.stringify({version:1,config:{profiles:{kite:profiles}},credentials:{kite:grants}}),phrase);

async function exercise(daemon:string[],client:string[]){
  const home=mkdtempSync("/tmp/kite-hub-"),file=home+"/vault.enc";
  writeFileSync(home+"/vault.path",file);
  writeFileSync(file,seed,{mode:0o600});
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  try{
    return await withDashboard(daemon,async(base)=>{
      const url=new URL(base).origin;
      const key=Bun.spawnSync([...daemon,"key","create","fixture","--url",url,"--can-manage-profiles",
        "--profiles","kite/reader,kite/writer","--requests-per-minute","unlimited"],{env,stdin:"ignore",timeout:12000});
      assert.equal(key.exitCode,0,key.stderr.toString());
      const remote={...env,AGENTIO_PASSPHRASE:"",AGENTIO_TOKEN:key.stdout.toString().trim(),
        HOME:home+"/client",AGENTIO_HOME:home+"/client"};
      const results=[];
      async function invoke(args:string[],ok:boolean){
        calls.length=0;
        const child=Bun.spawn([...client,...args],{env:remote,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
        const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
        assert(![remote.AGENTIO_TOKEN,"private-"].some(v=>(out+err).includes(v)));
        assert.equal(code===0,ok,args.join(" ")+" "+err);
        if(args[0]==="profile"){
          assert(err.includes("APPROVE"));
          assert.deepEqual(calls,["POST /api/auth/device","POST /api/auth/device/token",...(approval==="denied"?[]:["GET /api/auth/me"])]);
        }
        results.push({args,code,out,err:err.replaceAll(url,"HUB"),calls:args[1]==="organize"?[...calls].sort():[...calls]});
        return out;
      }
      for(const profile of profiles){
        name=profile.name;
        workspace="inbox";
        for(approval of ["denied","invalid","approved"]){
          await invoke(["profile","reauth","kite",name,"--no-browser"],approval==="approved");
          const data=JSON.parse(await decryptVault(readFileSync(file,"utf8"),phrase));
          assert.deepEqual(data.config.profiles.kite,profiles);
          assert.deepEqual(data.credentials.kite[name],approval!=="approved"?grants[name]:
            {baseUrl,email:name+"@example.org",token:"private-"+name,expiresAt:"2099-01-01T00:00:00Z"});
        }
        const flags=["--profile",name,"--json"];
        await invoke(["kite","workspaces","list",...flags],true);
        assert.deepEqual(calls,["GET /api/workspaces"]);
        // Exact IDs win over a matching name. Names ignore case and spaces.
        for(const [target,id] of [["Team","Team"],[" team ","ws_1"],["inbox","inbox"]]){
          await invoke(["kite","move","art_a",target,...flags],!profile.readOnly);
          assert.deepEqual(calls,profile.readOnly?[]:["GET /api/workspaces","PUT /api/artifacts/art_a/workspace"]);
          assert.equal(workspace,profile.readOnly?"inbox":id);
          const library=JSON.parse(await invoke(["kite","organize",...flags],true));
          assert.equal(library.documents[0].workspace,workspace);
        }
      }
      assert(!existsSync(remote.AGENTIO_HOME+"/vault.path"));
      return results;
    },env);
  }finally{rmSync(home,{recursive:true,force:true})}
}
try{
  const reference=await exercise(bun,bun);
  for(const daemon of [bun,rust])for(const client of [bun,rust]){
    if(daemon===bun&&client===bun)continue;
    const actual=await exercise(daemon,client);
    for(const [i,result] of actual.entries())assert.deepEqual(result,reference[i]);
  }
  console.log(4*reference.length+" Kite renewal and workspace operations matched across both clients and hubs");
}finally{provider.stop(true)}
