import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,writeFileSync,mkdirSync,rmSync,readdirSync,readFileSync} from "node:fs";
import {resolve} from "node:path";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/ask-tools-"),tmp=home+"/tmp";
const rust=[resolve("./target/release/agentio")],bun=[process.execPath,resolve("../src/index.ts")];
const env={...process.env,PATH:home+":"+process.env.PATH,HOME:home,AGENTIO_HOME:home+"/config",
  TMPDIR:tmp as string|undefined,AGENTIO_PASSPHRASE:"sample vendor vault",AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_TOKEN:""};
mkdirSync(tmp);
function run(cli:string[],args:string[],input="",temp=env.TMPDIR){
  const child=Bun.spawnSync([...cli,...args],{env:{...env,TMPDIR:temp},cwd:home,stdin:input?Buffer.from(input):"ignore",timeout:12000});
  return {code:child.exitCode,out:child.stdout.toString(),err:child.stderr.toString()};
}
try{
  for(const args of [["vault","init","--no-migrate"],["chatgpt","profile","add","--api-key","synthetic","--model","fixture"],["claude","profile","add","--token","sk-ant-api-synthetic","--model","fixture"]]){
    const result=run(rust,args,"","/tmp");
    assert.equal(result.code,0,result.err);
  }
  for(const [service,tool] of [["chatgpt","codex"],["claude","claude"]]){
    const path=home+"/"+tool;
    for(const [mode,script,temp] of [
      ["interpreter","#!/missing-fixture-interpreter\n",tmp],
      ["directory","#!/tmp\n",tmp],
      ["missing","#!/bin/sh\nexit 0\n",tmp+"/missing"],
      ["file","#!/bin/sh\nexit 0\n",path],
    ]){
      writeFileSync(path,script,{mode:0o700});
      for(const flags of [[],["--json"]]){
        const args=[service,"ask","question",...flags];
        function failure(cli:string[]){
          const result=run(cli,args,"",temp);
          assert.equal(result.code,1,service+" "+mode+" "+JSON.stringify(result));
          assert.match(result.out+result.err,mode==="interpreter"||mode==="directory"?/posix_spawn/:/mkdtemp/);
          assert.deepEqual(readdirSync(tmp),[]);
          const normalize=(text:string)=>text.replace(/(agentio-(?:claude|codex-home)-)[A-Za-z0-9]{6}'/g,"$1RANDOM'");
          return {out:normalize(result.out),err:normalize(result.err)};
        }
        assert.deepEqual(failure(rust),failure(bun));
      }
    }
    // A prompt larger than the pipe buffer must reach the vendor intact,
    // including the separator, Unicode, shell metacharacters and newlines.
    const input='héllo 👋 "quotes" $HOME /tmp/dir\n'.repeat(50000);
    writeFileSync(home+"/expected","question\n\n"+input.trim());
    writeFileSync(path,`#!/bin/sh
set -eu
printf '%s' "$PWD" > "${home}/cwd"
test "$(stat -c %a .)" = 700
test -z "$(ls -A)"
cmp - "${home}/expected"
if [ "${tool}" = codex ]; then
  printf 'success' > "$CODEX_HOME/answer.txt"
else
  printf '{"result":"success"}'
fi
`);
    for(const vars of [
      {TMPDIR:tmp,TMP:tmp+"/ignored",TEMP:tmp+"/ignored"},
      {TMPDIR:"",TMP:tmp,TEMP:tmp+"/ignored"},
      {TMPDIR:undefined,TMP:undefined,TEMP:tmp},
      {TMPDIR:"",TMP:"",TEMP:""},
    ]){
      Object.assign(env,vars);
      for(const cli of [bun,rust]){
        const result=run(cli,[service,"ask","question"],input,env.TMPDIR);
        assert.deepEqual(result,{code:0,out:"success\n",err:""});
        const cwd=readFileSync(home+"/cwd","utf8");
        const root=vars.TMPDIR||vars.TMP||vars.TEMP||"/tmp";
        assert(cwd.startsWith(root+"/agentio-"+tool+"-"),cwd);
        assert(!existsSync(cwd));
        assert.deepEqual(readdirSync(tmp),[]);
      }
    }
    // A relative CODEX_HOME would be resolved again inside the child.
    // Rust makes both paths absolute before switching directories.
    const relative=run(rust,[service,"ask","question"],input,"tmp");
    assert.deepEqual(relative,{code:0,out:"success\n",err:""});
    assert(readFileSync(home+"/cwd","utf8").startsWith(tmp+"/agentio-"+tool+"-"));
    assert.deepEqual(readdirSync(tmp),[]);
  }
  console.log("Claude and Codex matched 16 startup failures and eight large prompt runs with temporary directory cleanup");
}finally{rmSync(home,{recursive:true,force:true})}
