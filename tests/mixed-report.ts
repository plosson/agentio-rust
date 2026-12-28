import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {withDashboard} from "./with-dashboard";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const phrase="temporary mixed report fixture";
const names=Array.from({length:128},(_,i)=>"group-"+i);
const secrets=Object.fromEntries(names.map((name,i)=>[name,{values:
  i%3===0?["PRIVATE"]:i%3===1?{PRIVATE:"PRIVATE",ignored:42}:{PRIVATE:"PRIVATE",empty:""}}]));

async function exercise(cmd:string[]){
  const home=mkdtempSync("/tmp/mixed-report-"),file=home+"/vault.enc";
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",AGENTIO_PASSPHRASE:phrase,
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  const started=Promise.withResolvers<void>(),resume=Promise.withResolvers<void>();
  let calls=0;
  const provider=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
    assert.equal(new URL(req.url).pathname,"/healthcheck");
    calls++;
    started.resolve();
    await resume.promise;
    return Response.json({status:"healthy"});
  }});
  try{
    const memory={slow:{baseUrl:provider.url.origin,token:"PRIVATE"}};
    const profiles={memory:["slow"],secrets:[...names,"missing"]};
    const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials:{memory,secrets}}),phrase);
    writeFileSync(home+"/vault.path",file);
    writeFileSync(file,seed);
    return await withDashboard(cmd,async(base,cookie)=>{
      async function get(route:string){
        const res=await fetch(base+route,{headers:{cookie},signal:AbortSignal.timeout(10000)});
        assert.equal(res.status,200,route);
        const text=await res.text();
        assert(!text.includes("PRIVATE"));
        return JSON.parse(text);
      }
      const pending=get("status");
      try{
        await Promise.race([started.promise,pending.then(()=>assert.fail("report finished before provider"))]);
        const individual=await get("profiles/secrets/group-2/status");
        assert.equal(individual.info,"2 secrets");
        const skipped=await get("status?test=false");
        assert.equal(skipped.services.memory[0].status,"skipped");
        assert.equal(readFileSync(file,"utf8"),seed);
        // The report keeps the initial row order but must read later grants
        // only after the preceding provider finishes.
        const removed=names.at(-1)!;
        const deleted=await fetch(base+"profiles/secrets/"+removed,{
          method:"DELETE",headers:{cookie},signal:AbortSignal.timeout(10000)
        });
        assert.equal(deleted.status,204);
        resume.resolve();
        const checked=await pending;
        assert.equal(calls,1);
        assert.equal(checked.services.memory[0].status,"ok");
        const rows=checked.services.secrets;
        assert.deepEqual(rows.map(row=>row.profile),profiles.secrets);
        assert.deepEqual(rows.slice(-2).map(row=>row.status),["no-creds","no-creds"]);
        for(const [i,row] of rows.slice(0,-2).entries()){
          assert.equal(row.status,"ok");
          assert.equal(row.info,["0 secrets","1 secret","2 secrets"][i%3]);
          assert.equal(row.account,row.info);
        }
        const saved=JSON.parse(await decryptVault(readFileSync(file,"utf8"),phrase));
        assert.deepEqual(saved.config.profiles.secrets,[...names.slice(0,-1),"missing"]);
        assert.deepEqual(saved.credentials.secrets,Object.fromEntries(Object.entries(secrets).slice(0,-1)));
        return {individual,skipped:skipped.services.secrets,checked:rows};
      }finally{resume.resolve();await pending.catch(()=>{})}
    },env);
  }finally{resume.resolve();provider.stop(true);rmSync(home,{recursive:true,force:true})}
}
const expected=await exercise(["bun","../src/index.ts"]);
assert.deepEqual(await exercise(["./target/release/agentio"]),expected);
console.log("Mixed dashboard reports matched Bun while a provider was waiting");
