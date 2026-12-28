import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/status-pipes-");
const phrase="temporary status output fixture";
const calls:string[]=[];
const names=["first","second","third","fourth"];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const path=new URL(req.url).pathname;
  calls.push(path);
  if(path==="/v1/profiles")return Response.json({profiles:names.map(name=>({name,service:"memory",hasCredentials:true}))});
  if(path.endsWith("/credentials")){
    await Bun.sleep(50);
    return Response.json({credentials:memory[path.split("/")[4]],refreshed:false});
  }
  await Bun.sleep(125);
  return Response.json({status:"healthy"});
}});
const origin=server.url.origin;
const token="agio1."+Buffer.from(JSON.stringify({v:1,url:origin,kid:"fixture"})).toString("base64url")+".demo";
const memory=Object.fromEntries(names.map(name=>[name,{baseUrl:origin+"/"+name,token:"PRIVATE"}]));
async function closed(cli:string[],remote:boolean,reader:string){
  calls.length=0;
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:remote?token:"",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  const child=Bun.spawn(["bash","-o","pipefail","-c",'(sleep .05; exec timeout -k 1 7 "$@") | '+reader,"status",...cli,"status"],
    {env,stdin:"ignore",stdout:"pipe",stderr:"pipe"});
  const [status,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert.equal(status,reader==="cat"?0:1,err.slice(-200));
  assert.equal(err.includes("EPIPE"),reader!=="cat");
  assert(!err.includes("PRIVATE")&&!out.includes("PRIVATE")&&!err.includes("panicked"));
  const probes=calls.filter(path=>path.endsWith("/healthcheck"));
  if(cli[0]!=="bun"){
    // Bun can start one more hub read before it processes EPIPE.
    // Rust detects it synchronously and never needs that next grant.
    const expected=remote?["/v1/profiles"]:[];
    for(const name of names.slice(0,probes.length)){
      if(remote)expected.push("/v1/profiles/memory/"+name+"/credentials");
      expected.push("/"+name+"/healthcheck");
    }
    assert.deepEqual(calls,expected);
    if(reader!=="cat")assert.equal(err,"EPIPE: broken pipe, write\n");
  }
  return {out,probes};
}
try{
  const path=home+"/vault.enc";
  writeFileSync(home+"/vault.path",path);
  writeFileSync(path,await encryptVault(JSON.stringify({version:1,config:{profiles:{memory:names}},credentials:{memory}}),phrase));
  // The heading takes three lines. Delay each response so head can
  // close the pipe before the following row is ready to print.
  for(const remote of [false,true]){
    for(const [reader,count] of [["head -c0",0],["head -n3",1],["head -n4",2],["cat",4]] as const){
      const expected=await closed(["bun","../src/index.ts"],remote,reader);
      assert.deepEqual(expected.probes,names.slice(0,count).map(name=>"/"+name+"/healthcheck"));
      assert.deepEqual(await closed(["./target/release/agentio"],remote,reader),expected);
    }
  }
  console.log("Matched status output and provider checks across eight local and remote pipeline cases");
}finally{server.stop(true);rmSync(home,{recursive:true,force:true})}
