import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/wrapped-prompt-");
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_TOKEN:"",NODE_ENV:"test",
  AGENTIO_PASSPHRASE:"temporary wrapping fixture",AGENTIO_NO_AUTO_UPDATE:"1",TERM:"xterm"};
const rust="./target/release/agentio";
try{
  assert.equal(Bun.spawnSync([rust,"vault","init","--no-migrate"],{env}).exitCode,0);
  for(const [name,binary] of [["reference","bun ../src/index.ts"],["native",rust]]){
    const path=home+"/"+"long-field-".repeat(4)+"資料.db";
    const command="stty cols 32 rows 18; "+binary+" sql profile add --interactive --profile "+name;
    // Insert the leading slash after typing the rest, then submit from the first row.
    const result=Bun.spawnSync(["bun","tests/answer-terminal.ts",command,"Database type","3",
      "Database file path",path.slice(1)+"\x01/"],{env,timeout:16000});
    assert.equal(result.exitCode,0,result.stderr.toString());
    assert(existsSync(path));
    const transcript=result.stdout.toString();
    const start=transcript.lastIndexOf(path,transcript.indexOf("Validating connection"));
    assert(start>=0,transcript);
    // Readline can set the final column, but must not restore the old insertion point.
    const end=transcript.slice(start+path.length).split("\n")[0];
    assert.match(end,/^(?:\x1b\[\d+G)?\r+$/,name+" left the cursor inside the path");
    rmSync(path);
  }
  console.log("Both SQL prompts finished below the edited path in a 32-column terminal");
}finally{rmSync(home,{recursive:true,force:true})}
