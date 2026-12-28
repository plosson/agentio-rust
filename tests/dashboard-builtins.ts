import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
import {rows} from "./admin-details";
import {withDashboard} from "./with-dashboard";
import catalog from "../catalog.json";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const phrase="temporary dashboard lifecycle comparison";
const services=catalog.services;
assert.equal(services.length,33);
const original="Team #1",renamed="Équipe + 2%";
const profiles={},grants={},details={};
for(const id of services){
  const cases=rows.filter(row=>row.service===id);
  // Keep the entire set of imported grants visible through every edit.
  profiles[id]=[{name:original,extra:id},...cases.map((_,i)=>"saved-"+i)];
  grants[id]={};
  details[id]={};
  for(const [i,row] of cases.entries()){
    if(row.credentials!==null)grants[id]["saved-"+i]=row.credentials;
    details[id]["saved-"+i]=row.expected;
  }
  const sample=cases.find(row=>row.expected.account)??cases.find(row=>row.credentials?.token);
  assert(sample);
  grants[id][original]=sample.credentials;
  details[id][original]=details[id][renamed]=sample.expected;
}
const refs=(name:string)=>services.map(id=>id+"/"+name);
const config={profiles,apiKeys:[{id:"limited",allowedProfiles:refs(original)},{id:"all",allowedProfiles:"*"}]};
const seed=await encryptVault(JSON.stringify({version:1,config,credentials:grants}),phrase);

async function exercise(daemon:string[]){
  const home=mkdtempSync("/tmp/dashboard-builtins-"),file=home+"/vault.enc";
  const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  writeFileSync(home+"/vault.path",file);
  writeFileSync(file,seed,{mode:0o600});
  try{
    return await withDashboard(daemon,async(base,cookie)=>{
      const events=[];
      const nonces=new Set<string>();
      const header=(blob:string)=>Buffer.from(blob.split(":")[2],"base64");
      const initial=header(seed);
      function checkWrite(){
        const blob=header(readFileSync(file,"utf8"));
        assert(blob.subarray(0,35).equals(initial.subarray(0,35)),"vault cost or salt changed during edit");
        const nonce=blob.subarray(35,47).toString("hex");
        assert(!nonces.has(nonce),"vault edit repeated a nonce");
        nonces.add(nonce);
      }
      checkWrite();
      async function request(route:string,method="GET",body?:object){
        const response=await fetch(base+route,{method,headers:{cookie,"content-type":"application/json"},
          body:JSON.stringify(body),signal:AbortSignal.timeout(10000)});
        const value=response.status===204?null:await response.json();
        assert(!JSON.stringify(value).includes("PRIVATE"),route);
        assert.equal(response.status,method==="DELETE"?204:200,route+" "+JSON.stringify(value).slice(0,200));
        if(method!=="GET")checkWrite();
        events.push({route,method,value});
        return value;
      }
      async function verify(name?:string,edited=false){
        const manifest=await request("services");
        // RSS appears in the manifest but has no stored profiles.
        assert.deepEqual(Object.keys(manifest.services).sort(),[...services,"rss"].sort());
        const listing=await request("profiles");
        const report=await request("status?test=false");
        const vault=JSON.parse(await decryptVault(readFileSync(file,"utf8"),phrase));
        assert.deepEqual(vault.config.apiKeys[0].allowedProfiles,name?refs(name):[]);
        assert.equal(vault.config.apiKeys[1].allowedProfiles,"*");
        for(const id of services){
          const expected=profiles[id].slice(1);
          const credentials={...grants[id]};
          delete credentials[original];
          if(name){
            expected.unshift({name,extra:id,...edited?{readOnly:true,description:"Renewals 🌿"}:{}});
            credentials[name]=grants[id][original];
          }
          assert.deepEqual(vault.config.profiles[id],expected,id);
          assert.deepEqual(vault.credentials[id],credentials,id);
          const names=expected.map(entry=>entry.name??entry);
          assert.deepEqual(listing.profiles.filter(p=>p.service===id).map(p=>p.name),names);
          assert.deepEqual(report.services[id].map(p=>p.profile),names);
          for(const row of report.services[id]){
            const {profile,readOnly,description,status,...display}=row;
            assert.equal(status,credentials[profile]?"skipped":"no-creds",id+"/"+profile);
            assert.deepEqual(display,details[id][profile],id+"/"+profile);
            if(profile===name&&edited){
              assert.equal(readOnly,true);
              assert.equal(description,"Renewals 🌿");
            }
          }
        }
      }
      const route=(id:string,name:string)=>"profiles/"+id+"/"+encodeURIComponent(name);
      await verify(original);
      for(const id of services)await request(route(id,original),"PATCH",{readOnly:true,description:"  Renewals 🌿  "});
      await verify(original,true);
      for(const id of services)await request(route(id,original),"PATCH",{name:renamed});
      await verify(renamed,true);
      for(const id of services)await request(route(id,renamed),"DELETE");
      await verify();
      assert.equal(nonces.size,1+3*services.length);
      return events;
    },env);
  }finally{rmSync(home,{recursive:true,force:true})}
}
const expected=await exercise(["bun","../src/index.ts"]);
assert.deepEqual(await exercise(["./target/release/agentio"]),expected);
console.log("Matched",expected.length,"dashboard requests across",services.length,"services and",rows.length,"imported profile examples");
