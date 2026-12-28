import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv"));
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const phrase="temporary secrets comparison",initial={SAMPLE:"fixture-only"};
let count=0;
for(const daemon of [rust,bun]){
  const home=mkdtempSync("/tmp/secrets-profiles-"),vault=home+"/vault.enc",file=home+"/import.env";
  const owner={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"};
  const profiles=[{name:"app"},{name:"reader",readOnly:true}];
  const credentials=Object.fromEntries(profiles.map(p=>[p.name,{values:initial}]));
  const data={version:1,config:{profiles:{secrets:profiles}},credentials:{secrets:credentials}};
  writeFileSync(vault,await encryptVault(JSON.stringify(data),phrase),{mode:0o600});
  writeFileSync(home+"/vault.path",vault);
  writeFileSync(file,"TEMP=updated\nSECOND=two\n");
  try{
    await withDashboard(daemon,async base=>{
      const origin=new URL(base).origin;
      function grant(name:string,...flags:string[]){
        const result=Bun.spawnSync([...daemon,"key","create",name,"--url",origin,"--profiles","secrets/app,secrets/reader",
          "--requests-per-minute","unlimited",...flags],{env:owner,stdin:"ignore",timeout:12000});
        assert.equal(result.exitCode,0,result.stderr.toString());
        const token=result.stdout.toString().trim();
        assert(token);
        return token;
      }
      const manager=grant("manager","--can-manage-profiles"),restricted=grant("limited","--read-only"),ordinary=grant("client");
      async function stored(){
        const data=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
        return data.credentials.secrets;
      }
      async function exercise(client:string[]){
        const dir=home+(client===rust?"/rust":"/bun"),results=[];
        function run(args:string[],ok=true,profile="app",token=manager,input=""){
          const cmd=[...client,"secrets",args[0],"--profile",profile,...args.slice(1)];
          const env={...owner,HOME:dir,AGENTIO_HOME:dir,AGENTIO_PASSPHRASE:"",AGENTIO_TOKEN:token};
          const p=Bun.spawnSync(cmd,{env,stdin:input?Buffer.from(input):"ignore",timeout:12000});
          const out=p.stdout.toString(),err=p.stderr.toString();
          assert(!p.signalCode&&!(out+err).includes(token));
          assert.equal(p.exitCode===0,ok,args[0]+" "+err);
          results.push({out,err,code:p.exitCode});
          return out;
        }
        for(const [name,key] of [["reader",manager],["app",restricted],["app",ordinary]]){
          const before=await stored();
          assert.equal(run(["get","SAMPLE"],true,name,key),"fixture-only");
          run(["list","--json"],true,name,key);
          assert.equal(run(["exec","--","printenv","SAMPLE"],true,name,key),"fixture-only\n");
          for(const args of [["set","TEMP","new"],["import",file],["unset","SAMPLE"]])run(args,false,name,key);
          assert.deepEqual(await stored(),before,"denied change modified stored values");
        }
        run(["set","TEMP"],true,"app",manager,"from stdin\n");
        assert.equal(run(["get","TEMP"]),"from stdin");
        run(["import",file]);
        assert.deepEqual((await stored()).app.values,{...initial,TEMP:"updated",SECOND:"two"});
        run(["list","--json"]);
        assert.equal(run(["exec","--","printenv","TEMP","SECOND"]),"updated\ntwo\n");
        run(["unset","TEMP"]);
        run(["get","TEMP"],false);
        run(["unset","SECOND"]);
        assert.deepEqual(await stored(),credentials);
        return results;
      }
      const expected=await exercise(bun);
      assert.deepEqual(await exercise(rust),expected);
      count+=expected.length;
    },owner);
  }finally{rmSync(home,{recursive:true,force:true})}
}
console.log("Matched",count,"Secrets comparisons through both daemons");
