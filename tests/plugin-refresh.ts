import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault,decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/plugin-refresh-"),phrase="temporary refresh passphrase";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_PLUGIN_PATHS:home+"/fixed.ts:"+home+"/rotate.ts",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const file=home+"/vault.enc",log=home+"/events";
for(const id of ["fixed","rotate"])writeFileSync(home+"/"+id+".ts",`
import {CliError} from "/work/src/utils/errors";
import {appendFileSync} from "node:fs";
const record=s=>appendFileSync(process.env.HOME+"/events",s+"\\n");
const refresh={
  secretFields:["private"],
  applies(c){
    record("applies");
    if(c.mode==="applies")throw Error("Eligibility unavailable");
    return c!=="legacy"&&c.mode!=="static";
  },
  isStale(c,now,buffer){
    record("stale "+buffer);
    if(c.mode==="stale")throw new CliError("INVALID_PARAMS","Invalid expiry","Repair metadata");
    return !["retry","fresh","expiredHint","heldList","rejectList","badResult","missingResult","okNumber"].includes(c.mode);
  },
  async run(c){
    record("refresh");
    if(c.mode==="failed")throw Error("Provider unavailable");
    if(c.mode==="expired")throw new CliError("AUTH_EXPIRED","Sign in again","Contact admin");
    return {mode:"fresh"};
  }
};
export default {apiVersion:1,id:"${id}",displayName:"Fixture",description:"Credential fixture",profile:{
  async setup(){return {credentials:{}}},
  async validate({credentials:c}){
    record("validate");
    switch(c.mode){
      case "retry":return {valid:false,error:"Rejected"};
      case "expiredHint":return {valid:false,error:"Please re-authenticate now"};
      case "heldList":return {valid:false,error:["re-authenticate"]};
      case "rejectList":return {valid:false,error:["re-authenticate now"]};
      case "badResult":return {valid:false,error:{code:42}};
      case "missingResult":return;
      case "okNumber":return {valid:1,info:"already valid"};
      default:return {valid:true};
    }
  },
  ...("${id}"==="rotate"?{refresh}:{})
},commands:[{path:"show",description:"Inspect",examples:["agentio ${id} show"],async run(_,ctx){
  record("show");return {kind:typeof ctx.credentials,mode:ctx.credentials.mode}
}}]};`);
let count=0,failures=0;
try{
  for(const [id,modes] of [["fixed",["missing",false,"legacy",[]]],["rotate",["missing",false,"legacy",true,1,[],"applies","stale","static","failed","expired","retry","fresh","due","expiredHint","heldList","rejectList","badResult","missingResult","okNumber"]]] as const){
    for(const mode of modes){
      const credentials=mode==="missing"?{}:{demo:typeof mode==="string"&&mode!=="legacy"?{mode}:mode};
      const data={version:1,config:{profiles:{[id]:["demo"]}},credentials:{[id]:credentials}};
      const seed=await encryptVault(JSON.stringify(data),phrase);
      writeFileSync(home+"/vault.path",file+"\n");
      for(const args of [[id,"show","--json"],["status","--json"]]){
        async function run(cmd:string[]){
          writeFileSync(file,seed);
          writeFileSync(log,"");
          const child=Bun.spawnSync([...cmd,...args],{env,stdin:"ignore",timeout:12000});
          assert.notEqual(child.exitCode,null);
          const saved=JSON.parse(await decryptVault(readFileSync(file,"utf8"),phrase));
          return {code:child.exitCode,out:child.stdout.toString(),err:child.stderr.toString(),trace:readFileSync(log,"utf8"),credentials:saved.credentials};
        }
        const expected=await run(reference),actual=await run(rust);
        count++;
        try{assert.deepEqual(actual,expected)}catch(e){failures++;console.error(id,mode,args[0],String(e).slice(0,480))}
      }
    }
  }
  assert.equal(failures,0);
  console.log(count+" plugin credential, refresh and validation comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
