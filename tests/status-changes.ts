import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync,writeFileSync,renameSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));

async function exercise(cmd:string[], mode:"status"|"switch"|"reauth"="status"){
  const home=mkdtempSync("/tmp/status-changes-");
  const phrase="disposable status fixture";
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,
    AGENTIO_PLUGIN_PATHS:home+"/sample.ts",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  writeFileSync(env.AGENTIO_PLUGIN_PATHS,`
    import {existsSync,writeFileSync} from "node:fs";
    export default {apiVersion:1,id:"sample",displayName:"Sample",description:"Status fixture",
      profile:{
        async setup(){return {credentials:{}}},
        async validate({credentials,profile}){
          if(profile==="first"){
            const home=process.env.HOME;
            writeFileSync(home+"/ready","");
            while(!existsSync(home+"/resume"))await Bun.sleep(20);
          }
          return {valid:true,info:credentials.label}
        }
      },commands:[{path:"show",description:"Show",examples:["agentio sample show"],async run(){return {}}}]
    };
  `);
  const sample:Record<string,{label:string}>={first:{label:"initial"},removed:{label:"removed"},changed:{label:"old"}};
  const data={version:1,config:{profiles:{sample:["first","removed","added","changed"]}},credentials:{sample}};
  const path=home+"/fixture.vault";
  writeFileSync(home+"/vault.path",path);
  writeFileSync(path,await encryptVault(JSON.stringify(data),phrase));
  const args=mode==="reauth"?["reauth","--all"]:["status","--json"];
  const child=Bun.spawn([...cmd,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:15000});
  const stdout=new Response(child.stdout).text(), stderr=new Response(child.stderr).text();
  try{
    for(let i=0;i<300&&!existsSync(home+"/ready")&&child.exitCode===null;i++)await Bun.sleep(20);
    assert(existsSync(home+"/ready"),"status did not reach first validation");
    // A concurrent save changes three grants and adds a profile. Keep the
    // original report order but read each grant at the time of its check.
    data.config.profiles.sample.push("later");
    data.credentials.sample={first:{label:"initial"},added:{label:"added"},changed:{label:"new"},later:{label:"later"}};
    writeFileSync(path+".new",await encryptVault(JSON.stringify(data),phrase));
    if(mode==="switch")writeFileSync(home+"/vault.path",path+".new");
    else renameSync(path+".new",path);
    writeFileSync(home+"/resume","");
    const code=await child.exited;
    if(mode==="switch"){
      assert.notEqual(code,0);
      assert.match(await stderr,/Vault changed during profile check/);
      assert.equal(await stdout,"");
      return;
    }
    assert.equal(code,0,await stderr);
    if(mode==="reauth")return await stderr;
    return JSON.parse(await stdout).services.sample;
  }finally{child.kill();rmSync(home,{recursive:true,force:true})}
}
const rust=["./target/release/agentio"];
const expected=await exercise(["bun","../src/index.ts"]);
assert.deepEqual(expected.map(row=>[row.profile,row.status,row.info]),[
  ["first","ok","initial"],["removed","no-creds",undefined],["added","ok","added"],["changed","ok","new"]
]);
assert.deepEqual(await exercise(rust),expected);
const bulk=await exercise(["bun","../src/index.ts"],"reauth");
assert.match(bulk,/Skipping sample \/ removed/);
assert.doesNotMatch(bulk,/Skipping sample \/ added/);
assert.equal(await exercise(rust,"reauth"),bulk);
await exercise(rust,"switch");
console.log("Status follows concurrent credential edits, preserves report order and rejects vault switches");
