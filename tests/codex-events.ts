import {strict as assert} from "node:assert";
import {existsSync, mkdtempSync, rmSync, writeFileSync} from "node:fs";
assert(existsSync("/.dockerenv"));

const home=mkdtempSync("/tmp/codex-events-"), rust="./target/release/agentio";
const env={...process.env,PATH:home+":"+process.env.PATH,HOME:home,AGENTIO_HOME:home+"/config",
  AGENTIO_PASSPHRASE:"codex fixture vault",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_TOKEN:""};
const key="synthetic-codex-key";
try {
  for(const args of [["vault","init","--no-migrate"],["chatgpt","profile","add","--api-key",key,"--model","fixture"]]){
    const p=Bun.spawnSync([rust,...args],{env,stdin:"ignore"});
    assert.equal(p.exitCode,0,p.stderr.toString());
  }
  writeFileSync(home+"/codex",`#!/usr/local/bin/bun
const {stdout,stderr,answer,code}=await Bun.file("${home}/reply").json();
const args=process.argv.slice(2);
if(await Bun.stdin.text()!=="question"||args[args.indexOf("-m")+1]!=="fixture"||process.env.CODEX_API_KEY!=="${key}")process.exit(99);
if(answer!==null)await Bun.write(args[args.indexOf("-o")+1],Buffer.from(answer));
if(code===143)process.kill(process.pid,"SIGTERM");
process.stdout.write(stdout);process.stderr.write(stderr);process.exitCode=code;
`,{mode:0o700});
  function run(client:string[],json:boolean){
    const p=Bun.spawnSync([...client,"chatgpt","ask","question",...(json?["--json"]:[])],{env,stdin:"ignore",timeout:10000});
    let out=p.stdout.toString();
    const err=p.stderr.toString();
    assert(!(out+err).includes(key),"credential exposed");
    if(json && p.exitCode===0){
      const result=JSON.parse(out);
      assert.equal(typeof result.durationMs,"number");
      delete result.durationMs;
      out=JSON.stringify(result);
    }
    return {out,err,code:p.exitCode};
  }
  let count=0;
  function compare(ok:boolean,events:unknown[],answer:string|number[]|null="reply",code=0,stderr=""){
    const stdout=events.map(v=>typeof v==="string"?v:JSON.stringify(v)).join("\n");
    writeFileSync(home+"/reply",JSON.stringify({stdout,stderr,answer,code}));
    for(const json of [true,false]){
      const ref=run(["bun","../src/index.ts"],json);
      assert.equal(ref.code===0,ok,JSON.stringify(ref));
      assert.deepEqual(run([rust],json),ref,"Codex case "+count);
      count++;
    }
  }
  const done=(usage:unknown)=>({type:"turn.completed",usage});
  const error=(message:string)=>({type:"error",message});
  compare(true,["non-json",done({a:1}),done({b:2}),done(null)],"hello\n");
  compare(true,[done([1,2]),done(false)]);
  compare(true,[error("")]);
  compare(true,[{type:"error",error:{message:"ignored"}},{type:"turn.failed",message:"ignored"}]);
  compare(false,[error(""),error("429 usage limit "+key)]);
  compare(false,[{type:"turn.failed",message:"summary",error:{message:"401 "+key}},error("later")]);
  compare(false,[error("token mismatch\ninvalid response")]);
  compare(false,[error("\ufeff 401 "+key+"  \ufeff")]);
  compare(false,[error("🌿".repeat(250)+" 401 expired")]);
  compare(false,[error("")],null,3,"ignored");
  compare(false,[],null,7,"unauthorized "+key);
  compare(false,[],null,143);
  compare(false,["null"]);
  compare(false,['\ufeff{"type":"error","message":"401"}']);
  compare(false,[],null);
  compare(false,[],"\ufeff");
  compare(true,[],"\u0085");
  compare(true,[],[65,255,66]);
  console.log("Matched",count,"Codex event, answer, usage and error cases");
} finally {rmSync(home,{recursive:true,force:true})}
