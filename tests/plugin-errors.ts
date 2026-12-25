import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/plugin-errors-"),phrase="temporary plugin error fixture";
const vault=home+"/vault.enc",file=home+"/fixture.ts";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_PLUGIN_PATHS:file,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
writeFileSync(file,`
import {CliError} from "/work/src/utils/errors";
function reject(ctx){
  const code=process.env.CODE;
  switch(process.env.FAILURE){
    case "sdk":ctx.fail(code,"Rejected","Retry later");break;
    case "cli":throw new CliError(code,"Rejected","Retry later");
    case "provider":throw Object.assign(Error("Rejected"),{code,suggestion:"private provider detail"});
    case "object":throw {code,message:"provider detail"};
    case "string":throw "failure text";
  }
}
export default {apiVersion:1,id:"example",displayName:"Example",description:"Error fixture",
  profile:{
    setup(_opts,ctx){reject(ctx)},
    validate(ctx){
      if(ctx.profile==="first"&&process.env.PHASE==="validate")reject(ctx);
      if(ctx.profile==="first"&&process.env.PHASE==="result"){
        switch(process.env.FAILURE){
          case "empty":return;
          case "null":return null;
          case "truthy":return {valid:1,info:["demo","team"]};
          case "object":return {valid:false,error:{message:"problem"}};
          case "number":return {valid:false,error:42};
          case "array":return {valid:false,error:["expired"]};
          case "blank":return {valid:false,error:"",info:null};
          case "decimal":return {valid:true,info:{label:12.0,amount:1e-8}};
        }
      }
      return {valid:ctx.profile==="second",info:ctx.profile};
    },
    reauthenticate(_c,_p,ctx){reject(ctx)},
    refresh:{
      secretFields:["private"],
      applies(c){return c.first&&process.env.PHASE==="refresh"},
      isStale(){return true},
      run(){reject()}
    }
  },
  commands:[{path:"show",description:"Show",examples:["agentio example show"],run(_,ctx){reject(ctx)}}]
};`);
const data={version:1,config:{profiles:{example:["first","second"]}},credentials:{example:{first:{first:true},second:{}}}};
const seed=await encryptVault(JSON.stringify(data),phrase);
writeFileSync(home+"/vault.path",vault);
writeFileSync(vault,seed);
let count=0,failed=0;
function compare(phase:string,kind:string,code:string,args:string[]){
  function run(binary:string[]){
    const child=Bun.spawnSync([...binary,...args],{env:{...env,FAILURE:kind,CODE:code,PHASE:phase},stdin:"ignore",timeout:12000});
    assert.notEqual(child.exitCode,null);
    assert.equal(readFileSync(vault,"utf8"),seed);
    return [child.exitCode,child.stdout.toString(),child.stderr.toString()];
  }
  const expected=run(["bun","../src/index.ts"]),actual=run(["./target/release/agentio"]);
  count++;
  try{assert.deepEqual(actual,expected)}
  catch(e){failed++;console.error(phase,kind,code,args.join(" "),JSON.stringify(expected),JSON.stringify(actual))}
}
try{
  for(const kind of ["empty","null","truthy","object","number","array","blank","decimal"]){
    for(const flags of [[],["--json"]])compare("result",kind,"",["status",...flags]);
  }
  for(const kind of ["sdk","cli","provider","object","string"]){
    compare("validate",kind,"NETWORK_ERROR",["status","--json"]);
    compare("renew",kind,"AUTH_FAILED",["reauth","--all"]);
    compare("renew",kind,"AUTH_FAILED",["profile","reauth","example","first"]);
    compare("command",kind,"RATE_LIMITED",["example","show","--profile","first","--json"]);
    compare("setup",kind,"CONFIG_ERROR",["example","profile","add","--profile","new"]);
    if(kind!=="sdk")compare("refresh",kind,"AUTH_EXPIRED",["status","--json"]);
  }
  for(const code of ["VAULT_LOCKED","VAULT_NOT_CONFIGURED","VAULT_CORRUPT","TOKEN_EXPIRED"]){
    compare("validate","cli",code,["status","--json"]);
  }
  assert.equal(failed,0);
  console.log(count+" plugin status, renewal, refresh, setup and command error comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
