import {strict as assert} from "node:assert";
import {existsSync,mkdirSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/ask-setup-"),pass="disposable setup passphrase";
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const clients=[reference,rust];
const key="fixture-openai-secret",api="sk-ant-api-offline",sub="sk-ant-oat-offline";
const env=(cmd:string[])=>({...process.env,HOME:home,AGENTIO_HOME:home+(cmd===rust?"/rust":"/bun"),
  AGENTIO_PASSPHRASE:pass,AGENTIO_TOKEN:"",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",TERM:"xterm",
  PATH:home+":"+home+"/alternate:"+process.env.PATH});
const hidden=(text:string)=>assert(![pass,key,api,sub,"sk-ant-api-offli","sk-ant-api-sample","discarded"].some(value=>text.includes(value)),"setup exposed a secret");
async function vault(cmd:string[]){
  return JSON.parse(await decryptVault(readFileSync(env(cmd).AGENTIO_HOME+"/vault.enc","utf8"),pass));
}
let count=0;
function compare(args:string[],input=""){
  const [expected,actual]=clients.map(cmd=>{
    const child=Bun.spawnSync([...cmd,...args],{env:env(cmd),timeout:9000,stdin:input?Buffer.from(input):"ignore"});
    assert.notEqual(child.exitCode,null);
    const out=child.stdout.toString(),err=child.stderr.toString();
    hidden(out+err);
    const url=err.match(/https:\/\/auth.openai.com\/oauth\/authorize\?\S+/)?.[0];
    if(!url)return {code:child.exitCode,out,err};
    assert(err.includes("access_denied"));
    const params=new URL(url).searchParams;
    assert.equal(params.get("redirect_uri"),"http://localhost:1455/auth/callback");
    assert.equal(params.get("code_challenge")?.length,43);
    for(const k of ["state","code_challenge"])params.delete(k);
    return {code:child.exitCode,out,err:err.replace(url,"AUTH"),query:[...params].sort()};
  });
  assert.deepEqual(actual,expected);
  count++;
}
type Step=[string,string,(()=>void)?];
async function interactive(args:string[],steps:Step[],required:string[],success=true,prepare?:()=>void){
  for(const cmd of clients){
    prepare?.();
    const child=Bun.spawn(["script","-qec",[...cmd,...args].join(" "),"/dev/null"],{
      env:env(cmd),stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:14000});
    let text="",step=0,offset=0;
    try{
      for await(const part of child.stdout){
        text+=new TextDecoder().decode(part);
        if(step<steps.length && text.slice(offset).includes(steps[step][0])){
          await Bun.sleep(125);
          offset=text.length;
          const [,keys,beforeInput]=steps[step++];
          beforeInput?.();
          child.stdin.write(keys);child.stdin.flush();
        }
      }
      hidden(text);
      const code=await child.exited;
      assert.equal(step,steps.length,text.slice(-450));
      assert.equal(code===0,success,text.slice(-450));
      for(const word of required)assert(text.includes(word),word+" missing in "+text.slice(-450));
    }finally{child.kill()}
  }
  count++;
}
try{
  for(const cmd of clients)assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env:env(cmd)}).exitCode,0);
  const chat=["chatgpt","profile","add"],claude=["claude","profile","add"];
  for(const method of [""," ","other","chatgpt"," chatgpt "," apiKey "]){
    compare([...chat,"--method",method,"--api-key",key,"--model","  test  "]);
  }
  for(const value of [""," "," "+key+" "])compare([...chat,"--api-key",value,"--profile","flag"],"  custom  \n");
  compare([...chat,"--api-key",key,"--profile","blank"]);
  compare([...chat,"--api-key",key,"--model","   ","--profile","omitted"]);
  const denial="http://localhost:1455/auth/callback?error=access_denied\n";
  for(const flags of [[],["--method"," chatgpt "],["--method","chatgpt"]])compare([...chat,"--model","fixture",...flags],denial);
  await interactive([...chat,"--profile","terminal"],[
    ["OpenAI API key","\x1b[B\r"],["Default model","  demo  \r"],["OpenAI API key",key+"\r"]
  ],["ChatGPT account (subscription)","OpenAI API key saved"]);
  await interactive([...claude,"--profile","pasted"],[
    ["Paste a token","\x1b[B\r"],["Token or API key",api+"\r"],["Default model","sonnet\r"]
  ],["is not installed here","Claude API key saved"]);
  // A corrected paste should yield exactly the same stored credential as
  // a direct paste. No part of the unmasked input may enter the transcript.
  const paste=[...claude,"--method","paste","--model","sonnet","--profile"];
  await interactive([...paste,"edited"],[
    ["Token or API key", "discarded\x15sk-ant-api-offlinX\x7fe\r"]
  ],["********","Claude API key saved"]);
  await interactive([...paste,"inserted"],[
    ["Token or API key", "sk-ant-api-offlie\x1b[Dn\r"]
  ],["********","Claude API key saved"]);
  await interactive([...paste,"cancelled"],[
    ["Token or API key", "sk-ant-api-sample\x03"]
  ],["User force closed the prompt with SIGINT"],false);
  const installHelper=()=>writeFileSync(home+"/claude",'#!/bin/sh\n[ "$1" = setup-token ] || exit 2\necho helper-ran\nexit 1\n',{mode:0o700});
  // The tool can disappear between displaying the menu and selecting it.
  await interactive([...claude,"--profile","missing-helper","--model","sonnet"],[
    ["Create a subscription token", "\x1b[B\r",()=>rmSync(home+"/claude")],
    ["Token or API key",sub+"\r"]
  ],["A token can still be pasted now","Claude subscription token saved"],true,installHelper);
  // A second executable on PATH should take over when the first disappears.
  mkdirSync(home+"/alternate");
  writeFileSync(home+"/alternate/claude",'#!/bin/sh\n[ "$1" = setup-token ] || exit 2\necho alternate-ran\n',{mode:0o700});
  await interactive([...claude,"--profile","alternate-helper","--model","opus"],[
    ["Create a subscription token","\x1b[B\r",()=>rmSync(home+"/claude")],
    ["Token or API key",sub+"\r"]
  ],["alternate-ran","Claude subscription token saved"],true,installHelper);
  installHelper();
  await interactive([...claude,"--profile","helper"],[
    ["Paste a token","\x1b[B\r"],["Token or API key",sub+"\r"],["Default model","\r"]
  ],["helper-ran","did not finish","Claude subscription token saved"]);
  await interactive([...claude,"--model","fixture"],[
    ["Paste a token","\r"],["Code shown after signing in","\r"]
  ],["Code shown after signing in is required"],false);
  const [expected,actual]=await Promise.all(clients.map(vault));
  for(const service of ["chatgpt","claude"]){
    assert.deepEqual(actual.config.profiles[service],expected.config.profiles[service]);
    assert.deepEqual(actual.credentials[service],expected.credentials[service]);
  }
  assert.equal(actual.credentials.chatgpt.terminal.model,"demo");
  assert.equal(actual.credentials.claude.helper.kind,"oauth");
  assert.equal(actual.credentials.claude["missing-helper"].token,sub);
  assert.equal(actual.credentials.claude["alternate-helper"].model,"opus");
  assert.equal(actual.credentials.claude.edited.token,api);
  assert.equal(actual.credentials.claude.inserted.token,api);
  assert(!actual.credentials.claude.cancelled);
  console.log("Matched "+count+" ChatGPT and Claude setup cases, hidden answers, helper fallback, OAuth denials and saved profiles");
}finally{rmSync(home,{recursive:true,force:true})}
