import {profileDaemons,clientEnv,type RemoteProfile} from "./profile-daemons";
import {resolve} from "node:path";
import {nestedJson} from "./nested-json";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,readFileSync,rmSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/claude-"),stub=home+"/claude",log=home+"/request";
const rust=[resolve("./target/release/agentio")],bun=[process.execPath,resolve("../src/index.ts")];
const api="sk-ant-api-synthetic",oauth="sk-ant-oat-synthetic";
let count=0;
let remote:RemoteProfile|undefined,restricted=false;
function run(client:string[],args:string[],input="",search?:string){
  const env={...process.env,PATH:search??home+":"+process.env.PATH,HOME:home,AGENTIO_HOME:home+(client===rust?"/rust":"/bun"),AGENTIO_PASSPHRASE:"synthetic claude vault",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",
    HTTPS_PROXY:"http://proxy.invalid:8031",no_proxy:"localhost,127.0.0.1",SSL_CERT_DIR:"/etc/ssl/certs",ANTHROPIC_API_KEY:"ambient",CLAUDE_CODE_OAUTH_TOKEN:"ambient",ANTHROPIC_AUTH_TOKEN:"ambient",ANTHROPIC_BASE_URL:"https://invalid.invalid",CLAUDE_CODE_USE_VERTEX:"1",CLAUDE_CODE_USE_FOUNDRY:"1",CLAUDE_CODE_USE_BEDROCK:"1"};
  if(remote)Object.assign(env,clientEnv(remote,client===rust?"rust":"bun",restricted));
  if(client===rust)writeFileSync(stub+".rust","");
  else rmSync(stub+".rust",{force:true});
  rmSync(log,{force:true});
  const proc=Bun.spawnSync([...client,...args],{env,cwd:search===undefined?process.cwd():home,stdin:input?Buffer.from(input):"ignore",timeout:10000});
  const out=proc.stdout.toString(),err=proc.stderr.toString();
  if(remote)for(const grant of [remote.token,remote.restricted])assert(!(out+err).includes(grant));
  assert(![api,oauth].some(t=>out.includes(t)||err.includes(t)));
  const call=existsSync(log)?JSON.parse(readFileSync(log,"utf8")):null;
  if(call){assert(call.cwd&&!call.ambient);assert(["api","oauth"].includes(call.kind))}
  return {code:proc.exitCode,out,err,call};
}
for(const client of [rust,bun])assert.equal(run(client,["vault","init","--no-migrate"]).code,0);
function compare(args:string[],input="",success=false){
  const cmd=["claude",...args];
  const expected=run(bun,cmd,input),actual=run(rust,cmd,input);
  assert.deepEqual(actual,expected);
  assert.equal(expected.code===0,success,JSON.stringify(expected));
  count++;
}
const setup=["profile","add"];
for(const method of ["no"," ","account","setupToken"])compare([...setup,"--method",method,"--token",api]);
for(const value of [" ","bad"])compare([...setup,"--token",value]);
compare([...setup,"--token"," "+api+" ","--read-only","--model"," sonnet "],"",true);
compare(["ask","hello","--json"]);
compare(["ask","hello"]);
compare([...setup,"--method"," paste ","--token",oauth,"--profile","subscriber"],"",true);
writeFileSync(stub,`#!/usr/local/bin/bun
import {writeFileSync,readdirSync,statSync} from 'node:fs';
const e=process.env, args=process.argv.slice(2), input=await Bun.stdin.text();
if(e.HTTPS_PROXY!=="http://proxy.invalid:8031"||e.no_proxy!=="localhost,127.0.0.1"||e.SSL_CERT_DIR!=="/etc/ssl/certs")process.exit(98);
if(await Bun.file(import.meta.path+".rust").exists()&&(e.AGENTIO_TOKEN||e.AGENTIO_HOME||e.AGENTIO_PASSPHRASE))process.exit(97);
const kind=e.ANTHROPIC_API_KEY==="${api}"&&!e.CLAUDE_CODE_OAUTH_TOKEN?"api":e.CLAUDE_CODE_OAUTH_TOKEN==="${oauth}"&&!e.ANTHROPIC_API_KEY?"oauth":"bad";
const ambient=!!(e.ANTHROPIC_AUTH_TOKEN||e.ANTHROPIC_BASE_URL||e.CLAUDE_CODE_USE_BEDROCK||e.CLAUDE_CODE_USE_VERTEX||e.CLAUDE_CODE_USE_FOUNDRY);
writeFileSync("${log}",JSON.stringify({kind,ambient,mode:statSync(".").mode&0o777,prefix:process.cwd().split("/").pop().startsWith("agentio-claude-"),cwd:!readdirSync(".").length,args,input}));
const {out,err,code}=await Bun.file("${home}/reply").json();
process.stdout.write(out);process.stderr.write(err);process.exitCode=code;
`,{mode:0o755});
const reply=(out:any,err="",code=0)=>writeFileSync(home+"/reply",JSON.stringify({out:typeof out==="string"?out:JSON.stringify(out),err,code}));
const ask=["ask","test","--profile","default"];
// An empty search component must never select a tool in the caller's directory.
reply({result:"ok",duration_ms:4});
for(const search of ["",":/bin","/bin::/usr/bin","/bin:",".:/bin"]){
  const cmd=["claude",...ask,"--json"];
  const expected=run(bun,cmd,"",search),actual=run(rust,cmd,"",search);
  assert.deepEqual(actual,expected);
  assert.equal(!!actual.call,search===".:/bin");
  count++;
}
for(const flag of ["model","effort","system"])compare([...ask,"--"+flag," "]);
compare(["ask","\ufeff"]);
compare(["ask"," "]);
for(const json of [[],["--json"]]){
  const deep="[".repeat(620)+"0"+"]".repeat(620);
  reply('{"extra":'+deep+',"result":"ready","duration_ms":5}');
  compare([...ask,...json],"",true);
  reply('{"result":"ready","extra":'+deep+'oops}');
  compare([...ask,...json]);
  reply('{"is_error":true,"api_error_status":429,"result":"limit","extra":'+deep+'}');
  compare([...ask,...json]);
  for(const result of ["partial\ud800","left\udfff right🌿","\0d800\0!\ud800"]){
    reply({result,modelUsage:{"model\udfff":{}},usage:{input:7,label:"a\ud800",literal:"\0d800"},duration_ms:3});
    compare([...ask,...json],"",true);
  }
  reply({result:api+" "+"x".repeat(491)+"🌿tail",is_error:true});
  compare([...ask,...json]);
  reply({result:"expired\ud800 "+api,is_error:true,api_error_status:401});
  compare([...ask,...json]);
  reply('{"result":"ok","usage":'+nestedJson+',"duration_ms":7}');
  compare([...ask,...json],"",true);
  for(const raw of [
    '{"result":"ok","usage":{"z":1.0,"12":9007199254740993,"2":-0,"usd":1e-6},"duration_ms":42.0,"total_cost_usd":1e-7}',
    '{"result":"ok","usage":{"input":1e400,"literal":"1e400"},"duration_ms":-1e400,"total_cost_usd":1e400}',
    '{"result":"ok","usage":[1e400],"duration_ms":null}',
    '{"result":"ok","extra":1e400,"duration_ms":3.25}'
  ]){
    reply(raw);
    compare([...ask,...json],"",true);
  }
  for(const raw of ['{"result":"no","is_error":1e400}', '{"result":"denied","is_error":true,"api_error_status":401,"ignored":1e400}']){
    reply(raw);
    compare([...ask,...json]);
  }
  reply({result:"hello",modelUsage:{z:{},a:{}},usage:{input_tokens:2},duration_ms:4,total_cost_usd:0.02});
  compare(["ask","\ufeff hello ","--profile","subscriber",...json],"\ufeff body \ufeff",true);
  compare([...ask,...json],"  extra  ",true);
  compare(["ask","--profile","subscriber","--model"," override ","--system"," own ","--effort"," low ",...json]," only stdin ",true);
  reply({result:"line\n",total_cost_usd:"bad",duration_ms:"bad"});
  compare([...ask,...json],"",true);
  for(const modelUsage of [{z:{},12:{},2:{}},["model"],"model",{}]){
    reply({result:"first model",modelUsage});
    compare([...ask,...json],"",true);
  }
  reply('\ufeff{"result":"hello"}\ufeff');
  compare([...ask,...json],"",true);
  for(const [out,err,code] of [["invalid","",0],["not json","  "+api+" refused  ",1],[api," ",2],["null","",0],[{},"",0],[{result:42},"",0],
    [{is_error:"true",result:"failed"},"",0],['{"is_error":1,"api_error_status":429.0}',"later",0],
    [{is_error:true,result:"\ufeff "+api+" failed \ufeff"},"",0],[{is_error:true,result:"\u0085"},"",0],
    [{is_error:true,result:" "},"",0],[{result:" failure "},"",1],[{is_error:true}," "+api,0],
    [{is_error:true,result:"/login "+api},"",0],[{result:"rejected",api_error_status:401},"",1],
    [{is_error:true,api_error_status:429,result:"later"},"",0],[{is_error:true,result:"ab".repeat(300)},"",0]] as const){
    reply(out,err,code);compare([...ask,...json]);
  }
}
reply({result:"ok",duration_ms:4});
// Imported profile kinds are property keys in both the validation label
// and the Claude CLI environment lookup. Exercise both supported variables.
for(const dir of ["rust","bun"]){
  const file=readFileSync(home+"/"+dir+"/vault.path","utf8").trim();
  const phrase="synthetic claude vault";
  const data=JSON.parse(await decryptVault(readFileSync(file,"utf8"),phrase));
  for(const [kind,token] of [["apiKey",api],["oauth",oauth],["account",oauth]]){
    const name="imported-"+kind;
    data.config.profiles.claude.push({name});
    data.credentials.claude[name]={kind:[kind],token};
  }
  writeFileSync(file,await encryptVault(JSON.stringify(data),phrase));
}
for(const kind of ["apiKey","oauth","account"])
  compare(["ask","test","--profile","imported-"+kind,"--json"],"",true);
const local=count;
await profileDaemons(side=>({...process.env,HOME:home,AGENTIO_HOME:home+"/"+side,AGENTIO_PASSPHRASE:"synthetic claude vault",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1"}),
  ["claude/default","claude/subscriber"],async hub=>{
    remote=hub;
    for(restricted of [false,true]){
      for(const profile of ["default","subscriber"]){
        const args=["ask","Question","--profile",profile];
        reply({result:"ok",duration_ms:4,usage:{input_tokens:3}});
        compare(args," Context ",true);
        compare([...args,"--json","--model","override","--system","test","--effort","low"],"",true);
        reply({is_error:true,result:"access denied "+(profile==="default"?api:oauth),api_error_status:401});
        compare([...args,"--json"]);
      }
    }
    remote=undefined;
  });
console.log("Matched",count-local,"Claude ask comparisons through both daemons");
console.log("Matched",count,"Claude CLI cases including profile setup, prompt execution, usage and errors");
