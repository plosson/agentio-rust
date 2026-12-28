import {withDashboard} from "./tests/with-dashboard.ts";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
import {networkInterfaces} from "node:os";

assert(existsSync("/.dockerenv"));
assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
const root=mkdtempSync("/tmp/mcp-sdk-");
const url="http://127.0.0.1:8181/mcp";
const clients=[["bun","../src/index.ts"],["./target/release/agentio"]];
function environment(i:number,token=""){
  const home=root+"/"+(token?"remote-":"")+i;
  return {...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:token,AGENTIO_NO_AUTO_UPDATE:"1",
    AGENTIO_PASSPHRASE:token?"":"disposable inventory test",NODE_ENV:"test"};
}
function run(i:number,args:string[],input="",token=""){
  const env=environment(i,token);
  const result=Bun.spawnSync([...clients[i],...args],{env,timeout:15000,stdin:input?Buffer.from(input):"ignore"});
  const text=(bytes:Buffer)=>bytes.toString().replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g,"<timestamp>");
  if(token)assert(!(text(result.stdout)+text(result.stderr)).includes(token));
  assert.notEqual(result.exitCode,null,args.join(" "));
  return {code:result.exitCode,out:text(result.stdout),err:text(result.stderr)};
}
let count=0;
function compare(args:string[],error?:RegExp,input=""){
  const expected=run(0,args,input),actual=run(1,args,input);
  assert.deepEqual(actual,expected,args.join(" ")+" "+JSON.stringify({expected,actual}).slice(0,800));
  assert.equal(actual.code===0,!error,JSON.stringify({args,actual}));
  if(error)assert.match(actual.err+actual.out,error);
  count++;
  return actual.out;
}
try{
  for(const i of [0,1])assert.equal(run(i,["vault","init","--no-migrate"]).code,0);
  compare(["mcp","add","inventory",url,"--profile","store","--read-only"]);
  compare(["mcp","list","--json"]);
  compare(["inventory","tools","--json"]);
  compare(["inventory","check-stock","--help"]);
  const query=["inventory","check-stock","--product","tea","--quantities","4","8","--reserve"];
  const before={product:"tea",available:11,enough:false};
  assert.deepEqual(JSON.parse(compare([...query,"--json"])),before);
  const raw=JSON.parse(compare([...query,"--raw"]));
  assert.deepEqual(raw.structuredContent,before);
  assert.equal(raw.content[0].type,"text");
  compare(["inventory","refresh","--json"]);
  const update=["inventory","set-stock","--product","tea","--amount","20"];
  compare(update,/read-only|PERMISSION_DENIED/i);
  assert.deepEqual(JSON.parse(compare([...query,"--json"])),before);
  compare(["inventory","profile","update","--profile","store","--no-read-only"]);
  assert.match(compare(update),/tea = 20/);
  const after={product:"tea",available:19,enough:true};
  assert.deepEqual(JSON.parse(compare([...query,"--json"])),after);
  const call=["inventory","call","checkStock","--json"];
  const data=JSON.stringify({product:"tea",quantities:[4,8],reserve:true});
  assert.deepEqual(JSON.parse(compare(call,undefined,data)),after);
  compare([...call,"--input-json",'{"product":"tea","quantities":[-1]}'],/Negative quantity/);
  compare(["inventory","refresh"]);
  // Share each saved definition through a real daemon. Alternate writers
  // so every successful mutation must be observable by the other client.
  let current=20;
  for(const [i,daemon] of clients.entries()){
    await withDashboard(daemon,async base=>{
      function grant(name:string,...flags:string[]){
        const result=run(i,["key","create",name,"--url",new URL(base).origin,
          "--profiles","inventory/store","--requests-per-minute","unlimited",...flags]);
        assert.equal(result.code,0,result.err);
        return result.out.trim();
      }
      const reader=grant("reader","--read-only"),writer=grant("writer");
      for(const j of [0,1]){
        const denied=run(j,[...update.slice(0,-1),"999"],"",reader);
        assert.notEqual(denied.code,0);
        assert.match(denied.err,/read-only|PERMISSION_DENIED/i);
        const unchanged=run(1-j,[...query,"--json"],"",reader);
        assert.equal(unchanged.code,0,unchanged.err);
        assert.equal(JSON.parse(unchanged.out).available,current-1);
        const amount=30+2*i+j;
        const changed=run(j,[...update.slice(0,-1),String(amount)],"",writer);
        assert.equal(changed.code,0,changed.err);
        assert.equal(changed.out.trim(),"tea = "+amount);
        const observed=run(1-j,[...query,"--json"],"",reader);
        assert.equal(observed.code,0,observed.err);
        assert.deepEqual(JSON.parse(observed.out),{...after,available:amount-1});
        current=amount;
        assert(!existsSync(environment(j,reader).AGENTIO_HOME+"/vault.path"));
      }
    },environment(i));
  }
  compare(["inventory","profile","remove","--profile","store"]);
  compare(["mcp","remove","inventory"]);
  assert.deepEqual(JSON.parse(compare(["mcp","list","--json"])),[]);
  console.log("Matched "+count+" CLI results and verified scoped calls through both hubs against the Python MCP server");
}finally{rmSync(root,{recursive:true,force:true})}
