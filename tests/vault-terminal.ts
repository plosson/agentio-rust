import {strict as assert} from "node:assert";
import {copyFileSync, existsSync, mkdtempSync, readFileSync, rmSync, mkdirSync} from "node:fs";
import {decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const root=mkdtempSync("/tmp/vault-terminal-");
const rust="./target/release/agentio",bun="bun ../src/index.ts";
const phrase="four synthetic words for tests",next="second synthetic passphrase value";
type Step=[string,string,(()=>void)?];
async function run(binary:string){
  const home=root+(binary===rust?"/rust":"/bun");
  const config=home+"/config";
  mkdirSync(config,{recursive:true});
  const env={...process.env,HOME:home,AGENTIO_HOME:config,NODE_ENV:"test",TERM:"xterm",
    AGENTIO_NO_AUTO_UPDATE:"1",AGENTIO_PASSPHRASE:""};
  const file=(name:string)=>config+"/"+name;
  const pointer=()=>readFileSync(file("vault.path"),"utf8").trim();
  const read=async(path:string,pw:string)=>JSON.parse(await decryptVault(readFileSync(path,"utf8"),pw));
  function cli(...args:string[]){
    const child=Bun.spawnSync([rust,...args],{env,timeout:3500});
    assert.equal(child.exitCode,0,"Concurrent command failed or blocked on the vault lock");
  }
  async function tty(args:string,steps:Step[],success=true,columns=0){
    const size=columns?"stty cols "+columns+" rows 20; ":"";
    // Keep diagnostics separate. Every prompt must remain visible on
    // the terminal when the user sends stderr to a log file.
    const log=home+"/diagnostics";
    const child=Bun.spawn(["script","-qec",size+binary+" vault "+args+" 2>"+log,"/dev/null"],{
      env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:14000});
    let transcript="",cursor=0,index=0;
    try{
      const decoder=new TextDecoder();
      for await(const part of child.stdout){
        transcript+=decoder.decode(part,{stream:true});
        const clean=transcript.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
        if(index<steps.length&&clean.includes(steps[index][0],cursor)){
          const [,keys,beforeInput]=steps[index++];
          beforeInput?.();
          await Bun.sleep(100);
          cursor=clean.length;
          child.stdin.write(keys);child.stdin.flush();
        }
      }
      const code=await child.exited;
      const diagnostics=readFileSync(log,"utf8");
      for(const secret of [phrase,phrase.slice(0,12),next,"short-secret"])assert(!(transcript+diagnostics).includes(secret),"Passphrase was echoed");
      assert.equal(index,steps.length,binary+" "+args.split(" ")[0]+" waiting for "+steps[index]?.[0]);
      assert.equal(code===0,success,binary+" "+args.split(" ")[0]+" exit "+code);
      return {transcript,diagnostics};
    }finally{child.kill()}
  }
  const create="Create a passphrase",confirm="Confirm passphrase";
  const location="Vault file location";
  await tty("init --no-migrate",[[location,"\x03"]],false);
  await tty("init --no-migrate",[[location,"\r\x03"]],false);
  await tty("init --no-migrate",[[location,"\x04"]]);
  assert(!existsSync(file("vault.path"))&&!existsSync(file("vault.enc")));
  // Correct invalid values without retyping the part that was already right.
  const suffix=home.slice(1)+"/fixed.enc";
  const prefix=phrase.slice(0,12);
  await tty("init --no-migrate",[
    [location,suffix+"\r"],["Path must be absolute","\x01/\r"],
    [create,prefix+"\r"],["Passphrase must be at least",phrase.slice(12)+"\r"],
    [confirm,phrase+"\r"]]);
  assert.equal(pointer(),home+"/fixed.enc");
  assert.equal((await read(pointer(),phrase)).version,1);
  const beforeReset=readFileSync(pointer());
  await tty("reset",[["Continue?","\x03"]],false);
  const cancelledReset=await tty("reset",[["Continue?","yes\r\x03"]],false);
  assert.match(cancelledReset.diagnostics,/User force closed the prompt with SIGINT/);
  assert(beforeReset.equals(readFileSync(pointer())),"Interrupted reset deleted or changed the vault");
  await tty("reset",[["Continue?","\x04"]]);
  // Undo the Tab completion before submitting. The empty answer defaults to No.
  await tty("reset",[["Continue?","\t\x1f\r"]]);
  assert(beforeReset.equals(readFileSync(pointer())));
  await tty("reset",[["Continue?","y\t\r"]]);
  assert(beforeReset.equals(readFileSync(pointer())));
  await tty("reset",[["Continue?","\t\r"]]);
  assert(!existsSync(file("vault.path"))&&!existsSync(home+"/fixed.enc"));
  // Tab inserts the proposed location as editable text. Backspace on
  // an empty line dismisses that proposal, so Enter needs a new path.
  await tty("init --no-migrate",[[location,"\t.custom\r"],[create,phrase+"\r"],[confirm,phrase+"\r"]]);
  assert.equal(pointer(),file("vault.enc.custom"));
  await tty("reset --force",[]);
  // Inquirer writes each completion or rejected answer back as one edit.
  // Undo must clear that entire edit, including on the masked retry.
  await tty("init --no-migrate",[[location,"\t\x1f"+home+"/undo.enc\r"],
    [create,"short-secret\r"],["Passphrase must be at least","\x1f"+phrase+"\r"],
    [confirm,phrase+"\r"]]);
  assert.equal(pointer(),home+"/undo.enc");
  assert.equal((await read(pointer(),phrase)).version,1);
  await tty("reset --force",[]);
  await tty("init --no-migrate",[[location,"relative\r"],
    ["Path must be absolute","\x1f\x1e\x1f"+home+"/retry.enc\r"],
    [create,phrase+"\r"],[confirm,phrase+"\r"]]);
  assert.equal(pointer(),home+"/retry.enc");
  await tty("reset --force",[]);
  await tty("init --no-migrate",[[location,"\x7f\r"],["Path must be absolute",home+"/explicit.enc\r"],
    [create,phrase+"\r"],[confirm,phrase+"\r"]]);
  assert.equal(pointer(),home+"/explicit.enc");
  await tty("reset --force",[]);
  // Dismissing or clearing the suggestion leaves nothing for Tab to insert.
  // Edit around the cursor so an accidental tab becomes part of the filename.
  for(const clear of ["\x7f","\t\x15"]){
    await tty("init --no-migrate",[[location,clear+"\t\x01"+home+"/edited\x05.enc\r"],
      [create,phrase+"\r"],[confirm,phrase+"\r"]]);
    assert.equal(pointer(),home+"/edited.enc",binary);
    assert.equal((await read(pointer(),phrase)).version,1);
    await tty("reset --force",[]);
  }
  const {transcript}=await tty("init --no-migrate",[
    [location,"relative\r"],["Path must be absolute","\x15"+home+"/custom.enc\r"],
    [create,"short-secret\r"],["Passphrase must be at least","\x15"+phrase+"\r"],
    [confirm,phrase+"\r"]]);
  assert(transcript.includes("Vault created"));
  assert.equal(pointer(),home+"/custom.enc");
  assert.equal((await read(pointer(),phrase)).version,1);
  const old=pointer();
  // Return from the second mask row to correct the first character, then
  // submit with the cursor at the start. The next output belongs below it.
  const {transcript:wrapped}=await tty("set "+old,[["Vault passphrase",phrase.slice(1)+"\x01f\x05\x01\r"]],true,32);
  assert.match(wrapped,/\x1b\[\d+A/,"wrapped mask never moved up");
  assert.match(wrapped,/\x1b\[\d+B/,"wrapped mask never moved down");
  // Shrink a long mask back to the first row and type across the margin again.
  await tty("set "+old,[["Vault passphrase",phrase+"-extra\x01\x06\x0b"+phrase.slice(1)+"\r"]],true,32);
  // Correct a missing character in the middle and remove an extra one
  // without retyping the whole passphrase or exposing its contents.
  const insert=phrase.slice(0,-3)+phrase.slice(-2)+"\x1b[D\x1b[D"+phrase.at(-3)+"\r";
  const remove=phrase.slice(0,-1)+"!"+phrase.at(-1)+"\x1b[D\x1b[D\x1b[3~\r";
  await tty("set "+old,[["Vault passphrase",insert]]);
  await tty("passphrase",[[create,remove],[confirm,phrase+"\r"]]);
  assert.equal((await read(old,phrase)).version,1);
  await tty("set "+old,[["Vault passphrase","four synthetic words for old\x17tests\r"]]);
  await tty("set "+old,[["Vault passphrase","four synthetic for tests\x1bb\x1bbwords \r"]]);
  // Both modified Ctrl+Left encodings must move by a whole word under the mask.
  await tty("set "+old,[["Vault passphrase","four synthetic for tests\x1b[2;5D\x1bO5dwords \r"]]);
  // Modified rxvt Home, Delete and End must leave the following text intact.
  await tty("set "+old,[["Vault passphrase","X"+phrase.slice(1,-1)+"\x1b[7;2$\x1b[3;2$f\x1b[8;2$s\r"]],true,32);
  await tty("set "+old,[["Vault passphrase","tests\x15four synthetic words for \x19\r"]]);
  // Cut text is local to one question. Ctrl+Y must have no effect when
  // confirming the passphrase in the next question.
  await tty("passphrase",[[create,"short-secret\x15"+phrase+"\r"],[confirm,"\x19"+phrase+"\r"]]);
  assert.equal((await read(old,phrase)).version,1);
  await tty("set "+old,[["Vault passphrase",phrase+"x\x1f\r"]]);
  await tty("set "+old,[["Vault passphrase",phrase+"\x15\x1f\r"]]);
  const beforeCancel=readFileSync(old);
  await tty("passphrase",[[create,next+"\r"],[confirm,"\x03"]],false);
  await tty("passphrase",[[create,next+"\r"],[confirm,next+"\r\x03"]],false);
  assert(beforeCancel.equals(readFileSync(old)),"Cancelled confirmation changed the vault");
  assert.equal(pointer(),old);
  const mismatch=await tty("passphrase",[[create,next+"\r"],[confirm,phrase+"\r"]],false);
  assert(mismatch.diagnostics.includes("Passphrases do not match"));
  assert.equal((await read(old,phrase)).version,1);
  await tty("passphrase",[[create,"xxxxxxxxxxxxxxxxxx\r"],
    ["Passphrase must be at least","\x15"+next+"\r"],[confirm,next+"\r"]]);
  assert.equal((await read(old,next)).version,1);
  await tty("set "+old,[["Vault passphrase",next+"\r"]]);
  await tty("reset",[["Continue?","\r"]]);
  assert.equal(pointer(),old);
  await tty("reset",[["Continue?","y\r"]]);
  assert(!existsSync(old)&&!existsSync(file("vault.path")));
  await tty("init --no-migrate",[[location,"\r"],[create,phrase+"\r"],[confirm,phrase+"\r"]]);
  assert.equal(pointer(),file("vault.enc"));
  cli("secrets","profile","add","--profile","one");
  cli("secrets","profile","add","--profile","two","--read-only");
  const key="ab10".repeat(16);
  const aborted=await tty("export --file "+home+"/aborted --key "+key,[
    ["What would you like to export?","\r\x03"]
  ],false);
  assert.match(aborted.diagnostics,/User force closed the prompt with SIGINT/);
  assert(!existsSync(home+"/aborted"));
  await tty("export --file "+home+"/export --key "+key,[
    // A second line pasted at the menu must not choose profiles.
    ["What would you like to export?","\x1b[B\r1\r"],
    ["Select profiles to export:","\x1b[B \r"]
  ]);
  const exported=await read(home+"/export",key);
  assert.deepEqual(exported.config.profiles.secrets,[{name:"two",readOnly:true}]);
  assert.deepEqual(Object.keys(exported.credentials.secrets),["two"]);
  if(binary===rust){
    // Select the proposed output as the live vault while the picker is
    // waiting. The export must not replace it or print a transfer key.
    const dest=home+"/other.enc",source=pointer(),before=readFileSync(source);
    copyFileSync(source,dest);
    const changed=await tty("export --file "+dest+" --key "+key,[
      ["What would you like to export?","\r",()=>cli("vault","set",dest,"--passphrase",phrase)]
    ],false);
    assert.match(changed.diagnostics,/Vault changed while waiting for input/);
    assert(!changed.transcript.includes("AGENTIO_KEY="));
    assert.equal(pointer(),dest);
    assert(before.equals(readFileSync(source))&&before.equals(readFileSync(dest)));
  }
  console.log(binary,"terminal path, retries, masked editing, cancellation, rotation, set, reset and selective export passed");
}
try{await run(bun);await run(rust)}finally{rmSync(root,{recursive:true,force:true})}
