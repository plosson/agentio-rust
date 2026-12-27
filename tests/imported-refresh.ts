import {strict as assert} from "node:assert";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {createInterface} from "node:readline";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));

const pass="disposable imported profile fixture";
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const rotations:string[]=[];
let duringRefresh=async()=>{};
const provider=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  if(new URL(req.url).pathname==="/token"){
    const form=new URLSearchParams(await req.text());
    assert.equal(form.get("grant_type"),"refresh_token");
    const id=form.get("refresh_token")!;
    rotations.push(id);
    await duringRefresh();
    return Response.json({access_token:"new-"+id,refresh_token:"next-"+id,expires_in:3600,token_type:"Bearer"});
  }
  const {id,method}=await req.json();
  const result=method==="server/discover"?{serverInfo:{name:"Sample"}}:{tools:[]};
  return Response.json({jsonrpc:"2.0",id,result});
}});
async function exercise(cmd:string[],mode:string){
  const home=mkdtempSync("/tmp/imported-refresh-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:pass,NODE_ENV:"test",
    AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_KEEPALIVE_HOURS:mode==="dashboard"?"0":"1e-8"};
  const path=home+"/vault.enc";
  assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env}).exitCode,0);
  const read=async()=>JSON.parse(await decryptVault(readFileSync(path,"utf8"),pass));
  const save=async data=>writeFileSync(path,await encryptVault(JSON.stringify(data),pass));
  const data=await read();
  const origin=provider.url.origin;
  const grant=(id:string)=>({v:1,auth:"oauth",clientId:"sample",tokenEndpoint:origin+"/token",
    accessToken:"old-"+id,refreshToken:id,expiresAt:1,resource:origin+"/mcp"});
  data.config.mcp={sample:{v:1,url:origin+"/mcp",displayName:"Sample",
    catalog:{fetchedAt:"now",fromProfile:"42",hash:"fixture",tools:[]}}};
  data.config.profiles={sample:[{name:42,readOnly:true}]};
  data.credentials={sample:{"42":grant("numeric")}};
  if(mode==="queued"){
    data.config.profiles.sample.push({name:false});
    data.credentials.sample.false=grant("boolean");
  }else if(mode!=="race"){
    data.config.profiles.sample.push({name:"42"},{name:false},{name:null},{},{name:["missing"]});
    Object.assign(data.credentials.sample,{false:grant("boolean"),null:grant("null"),undefined:grant("absent")});
  }
  await save(data);
  rotations.length=0;
  duringRefresh=async()=>{
    if(mode==="race"||mode==="queued"){
      const changed=await read();
      changed.config.profiles.sample=mode==="race"?[{name:"42"}]:[{name:42},{name:"false"}];
      await save(changed);
    }
  };
  try{
    let output;
    if(mode==="cli"){
      const proc=Bun.spawn([...cmd,"status","--json"],{env,stdout:"pipe",stderr:"pipe",timeout:15000});
      const [code,out,err]=await Promise.all([proc.exited,new Response(proc.stdout).text(),new Response(proc.stderr).text()]);
      assert.equal(code,0,err);
      output=JSON.parse(out).services;
    }else{
      const proc=spawn(cmd[0],[...cmd.slice(1),"daemon","start","--json","--host","127.0.0.1","--port","0"],{env});
      const lines=createInterface({input:proc.stdout}),exit=once(proc,"exit");
      let logs="";
      proc.stderr.on("data",chunk=>logs+=chunk);
      const timer=setTimeout(()=>proc.kill("SIGKILL"),20000);
      try{
        const {url}=JSON.parse((await once(lines,"line"))[0]);
        if(mode==="dashboard"){
          const login=await fetch(url+"/ui/api/unlock",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({passphrase:pass})});
          const cookie=login.headers.get("set-cookie")!.split(";")[0];
          const response=await fetch(url+"/ui/api/status",{headers:{cookie}});
          assert.equal(response.status,200);
          output=(await response.json()).services;
        }else{
          for(let n=0;n<200&&!logs.includes("keepalive outcome=pass");n++)await Bun.sleep(50);
          assert.match(logs,/AGENTIO_KEEPALIVE_HOURS=1e-8 is outside 1-336, using 1/);
          output=logs.match(/keepalive outcome=pass .*/)?.[0];
          assert(output,logs);
        }
      }finally{proc.kill();await exit;clearTimeout(timer);lines.close()}
    }
    const saved=await read();
    for(const grant of Object.values<any>(saved.credentials.sample))delete grant.expiresAt;
    return {output,rotations:[...rotations],profiles:saved.config.profiles.sample,credentials:saved.credentials.sample};
  }finally{rmSync(home,{recursive:true,force:true})}
}
try{
  for(const mode of ["keepalive","cli","dashboard"]){
    const expected=await exercise(reference,mode);
    assert.deepEqual(expected.rotations,["numeric","boolean","null","absent"]);
    if(mode==="keepalive")assert.match(expected.output,/refreshed=4 fresh=1 skipped=1 failed=0/);
    assert.deepEqual(await exercise(rust,mode),expected,mode);
  }
  const race=await exercise(rust,"race");
  assert.deepEqual(race.rotations,["numeric"]);
  assert.deepEqual(race.profiles,[{name:"42"}]);
  assert.equal(race.credentials["42"].accessToken,"old-numeric");
  assert.match(race.output,/refreshed=0 fresh=0 skipped=0 failed=1/);
  const queued=await exercise(rust,"queued");
  assert.deepEqual(queued.rotations,["numeric"]);
  assert.equal(queued.credentials.false.accessToken,"old-boolean");
  assert.match(queued.output,/refreshed=1 fresh=0 skipped=0 failed=1/);
  console.log("Imported credential rotation matched Bun in keepalive, CLI and dashboard. Concurrent name replacement preserved.");
}finally{provider.stop(true)}
