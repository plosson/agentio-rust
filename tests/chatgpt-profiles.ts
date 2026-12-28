import {profileDaemons,clientEnv} from "./profile-daemons";
import assert from "node:assert/strict";
import {existsSync,writeFileSync,rmSync} from "node:fs";

// chatgpt.sh supplies both the vault and the synthetic Codex executable.
assert(existsSync("/.dockerenv")&&process.env.HOME?.startsWith("/tmp/"));
let count=0;
await profileDaemons(()=>process.env,["chatgpt/account","chatgpt/default"],async hub=>{
  for(const restricted of [false,true])for(const profile of ["account","default"]){
    for(const prompt of ["Question","expired","limited"]){
      const args=["chatgpt","ask",prompt,"--profile",profile,"--json"];
      function run(native:boolean){
        const cmd=native?["./target/release/agentio"]:["bun","../src/index.ts"];
        const env={...process.env,...clientEnv(hub,native?"rust":"bun",restricted),NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
        const marker=process.env.HOME+"/bin/codex.rust";
        if(native)writeFileSync(marker,"");
        else rmSync(marker,{force:true});
        const p=Bun.spawnSync([...cmd,...args],{env,stdin:prompt==="Question"?Buffer.from(" Context "):"ignore",timeout:12000});
        const text=p.stdout.toString(),err=p.stderr.toString();
        for(const secret of [hub.token,hub.restricted,"synthetic","example-access","example-id","must-stay-in-vault"])
          assert(!(text+err).includes(secret));
        const result=JSON.parse(text);
        if(prompt==="Question"){
          assert.equal(p.exitCode,0,profile+" "+result.code);
          assert.equal(result.answer,"Fixture answer");
          assert.equal(result.model,"fixture");
          assert.equal(result.usage.input_tokens,5);
          assert(Number.isInteger(result.durationMs)&&result.durationMs>=0);
          delete result.durationMs;
        }else{
          assert.notEqual(p.exitCode,0);
          assert.equal(result.code,prompt==="expired"?"AUTH_EXPIRED":"RATE_LIMITED");
        }
        return {code:p.exitCode,result,err};
      }
      assert.deepEqual(run(true),run(false),args.join(" "));
      count++;
    }
  }
});
console.log("Matched",count,"ChatGPT ask comparisons through both daemons");
