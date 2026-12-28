import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault} from "../../src/vault/crypto";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const phrase="temporary interactive setup fixture",secret="fixture-private-input";
const calls:string[][]=[];
const replies={
  "/notes/health":{ok:true,platform:"darwin",version:"3"},
  "/notes/v1/folders":{folders:[]},
  "/memory/healthcheck":{status:"healthy"},
  "/memory/episodes/team":[],
  "/metube/version":{version:"2","yt-dlp":"fixture"},
  "/metube/history":{queue:[],done:[]},
  "/discourse/categories.json":{category_list:{categories:[{name:"Team",id:2}]}}
};
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const u=new URL(req.url);
  calls.push([req.method,u.pathname+u.search,...["authorization","api-key","api-username"].map(k=>req.headers.get(k)??"")]);
  return Object.hasOwn(replies,u.pathname)?Response.json(replies[u.pathname]):new Response(null,{status:404});
}});
const questions:Record<string,[string,string][]>={
  notes:[["Notes server URL",server.url.origin+"/notes"],["API key",secret]],
  memory:[["Graphiti server URL",server.url.origin+"/memory"],["Bearer token",secret],["Default group","team"]],
  metube:[["MeTube server URL",server.url.origin+"/metube"],["Username","reader"],["Password",secret]],
  discourse:[["Forum URL",server.url.origin+"/discourse"],["API key",secret],["Username","reader"]]
};

async function exercise(binary:string,generic:boolean){
  const home=mkdtempSync("/tmp/interactive-profiles-");
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",AGENTIO_MEMORY_TOKEN:"",
    AGENTIO_PASSPHRASE:phrase,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",TERM:"xterm"};
  calls.length=0;
  try{
    assert.equal(Bun.spawnSync([...binary.split(" "),"vault","init","--no-migrate"],{env,stdin:"ignore"}).exitCode,0);
    async function configure(service:string,steps:[string,string][],cancel:boolean){
      const args=generic?"profile add "+service:service+" profile add";
      const command="before=$(stty -g); "+binary+" "+args+'; ret=$?; [ "$(stty -g)" = "$before" ] || exit 99; exit "$ret"';
      const child=Bun.spawn(["script","-qec",command,"/dev/null"],{
        env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
      let output="",step=0,start=0;
      try{
        for await(const part of child.stdout.pipeThrough(new TextDecoderStream())){
          output+=part;
          assert(!output.includes(secret),service+" echoed the masked answer");
          const clean=output.slice(start).replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
          if(step<steps.length&&clean.includes("? "+steps[step][0])){
            start=output.length;
            await Bun.sleep(50);
            const answer=steps[step++][1];
            child.stdin.write(cancel&&answer===secret?"\x03":answer+"\r");
            await child.stdin.flush();
          }
        }
        assert.equal(await child.exited,cancel?1:0,args+" stopped after "+step+" answers: "+output.slice(-220));
        if(cancel){
          assert.equal(steps[step-1][1],secret);
          assert.match(output,/User force closed the prompt with SIGINT/);
        }else{
          assert.equal(step,steps.length);
          assert.match(output,/configured!/);
        }
      }finally{child.kill()}
    }
    for(const [service,steps] of Object.entries(questions))await configure(service,steps,false);
    const vault=readFileSync(home+"/vault.enc","utf8");
    const saved=JSON.parse(await decryptVault(vault,phrase));
    const requests=calls.length;
    for(const [service,steps] of Object.entries(questions)){
      await configure(service,steps,true);
      assert(readFileSync(home+"/vault.enc","utf8")===vault,service+" changed the vault on cancellation");
      assert.equal(calls.length,requests);
    }
    async function report(client:string){
      const start=calls.length;
      const status=Bun.spawn([...client.split(" "),"status","--json"],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
      const result=await new Response(status.stdout).json();
      assert.equal(await status.exited,0);
      for(const service of Object.keys(questions))assert.equal(result.services[service][0].status,"ok",service);
      return {services:result.services,calls:calls.slice(start)};
    }
    const expected=await report("bun ../src/index.ts");
    assert.deepEqual(await report("./target/release/agentio"),expected);
    return {profiles:saved.config.profiles,credentials:saved.credentials,calls:[...calls]};
  }finally{rmSync(home,{recursive:true,force:true})}
}
try{
  for(const generic of [false,true]){
    const expected=await exercise("bun ../src/index.ts",generic);
    assert.deepEqual(await exercise("./target/release/agentio",generic),expected);
  }
  console.log("Matched interactive setup, saved profiles, requests and status for four services via both command forms");
}finally{server.stop(true)}
