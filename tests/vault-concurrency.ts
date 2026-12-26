import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, rmSync, readFileSync, writeFileSync } from "node:fs";
assert(existsSync("/.dockerenv"));
const home = mkdtempSync("/tmp/vault-concurrency-");
const config = home+"/config", binary = "./target/release/agentio";
const env = {...process.env,HOME:home,AGENTIO_HOME:config,AGENTIO_PASSPHRASE:"",
  AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const original="fixture vault password";
const next="rotated fixture password";
function command(args:string[],other=false) {
  const cmd=Bun.spawnSync([binary,...args],{
    env:{...env,AGENTIO_HOME:other?home+"/other":config},
    stdin:"ignore",timeout:8000
  });
  assert.equal(cmd.exitCode,0,cmd.stderr.toString());
  return cmd.stdout.toString();
}
function start(action:string) {
  const child=Bun.spawn(["script","-qec",binary+" vault "+action,"/dev/null"],{
    env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:20000
  });
  const reader=child.stdout.getReader();
  let output="";
  async function waitFor(prompt?:string) {
    while(!prompt||!output.includes(prompt)){
      const {done,value}=await reader.read();
      if(done){assert(!prompt,"Missing prompt "+prompt);break;}
      output+=Buffer.from(value).toString();
    }
  }
  async function send(line:string) {
    await Bun.sleep(70);
    child.stdin.write(line+"\n");
    await child.stdin.flush();
  }
  async function finish(){
    await waitFor();
    assert(!output.includes(original)&&!output.includes(next));
    return {status:await child.exited,output};
  }
  return {waitFor,send,finish};
}
const init=["vault","init","--no-migrate","--passphrase",original];
command(init);
command(init,true);
command(["secrets","profile","add"]);
const rotate=start("passphrase");
await rotate.waitFor("Create a passphrase");
command(["secrets","set","CONCURRENT","kept"]);
await rotate.send(next);
await rotate.waitFor("Confirm passphrase");
await rotate.send(next);
assert.equal((await rotate.finish()).status,0);
assert.equal(command(["secrets","get","CONCURRENT"]),"kept");
assert.equal(readFileSync(config+"/vault.passphrase","utf8"),next);

// Path equality ignores redundant separators. A confirmation still belongs
// to the exact pointer text the command saw when it asked the question.
for(const [action,prompt,answer] of [
  ["clear","Are you sure?","yes"],
  ["set "+config+"/vault.enc","Vault passphrase:",next],
]){
  const pending=start(action);
  await pending.waitFor(prompt);
  const pointer=config+"/vault.path",changed=config+"//vault.enc\n";
  writeFileSync(pointer,changed);
  await pending.send(answer);
  const stopped=await pending.finish();
  assert.notEqual(stopped.status,0);
  assert.match(stopped.output,/Vault changed while waiting/);
  assert.equal(readFileSync(pointer,"utf8"),changed);
  writeFileSync(pointer,config+"/vault.enc\n");
  assert.equal(command(["secrets","get","CONCURRENT"]),"kept");
}

const reset=start("reset");
await reset.waitFor("Continue?");
const other=home+"/other/vault.enc";
command(["vault","set",other,"--passphrase",original]);
await reset.send("y");
const result=await reset.finish();
assert.notEqual(result.status,0);
assert.match(result.output,/Vault changed while waiting for confirmation/);
assert.equal(readFileSync(config+"/vault.path","utf8").trim(),other);
assert(existsSync(config+"/vault.enc")&&existsSync(other));
// Even a prompt for the current vault must not block profile changes.
const selecting=start("set "+other);
await selecting.waitFor("Vault passphrase:");
command(["secrets","profile","add","--profile","new"]);
await selecting.send(original);
assert.equal((await selecting.finish()).status,0);
assert.match(command(["profile","list"]),/new/);

// A concurrent switch or first initialization wins over a stale prompt.
const clearing=start("clear");
await clearing.waitFor("Are you sure?");
command(["vault","set",config+"/vault.enc","--passphrase",next]);
await clearing.send("yes");
const clearResult=await clearing.finish();
assert.notEqual(clearResult.status,0);
assert.match(clearResult.output,/Vault changed while waiting for confirmation/);
assert.equal(command(["secrets","get","CONCURRENT"]),"kept");
command(["vault","set",other,"--passphrase",original]);
const stale=start("set "+other);
await stale.waitFor("Vault passphrase:");
command(["vault","set",config+"/vault.enc","--passphrase",next]);
await stale.send(original);
const staleResult=await stale.finish();
assert.notEqual(staleResult.status,0);
assert.match(staleResult.output,/Vault changed while waiting for input/);
assert.equal(command(["secrets","get","CONCURRENT"]),"kept");
command(["vault","reset","--force"]);
const creating=start("init --no-migrate");
await creating.waitFor("Vault file location");
command(init);
await creating.send(home+"/stale.enc");
await creating.waitFor("Create a passphrase");
await creating.send(next);
await creating.waitFor("Confirm passphrase");
await creating.send(next);
const competing=await creating.finish();
assert.notEqual(competing.status,0);
assert.match(competing.output,/Vault changed while waiting for input/);
assert(!existsSync(home+"/stale.enc"));
assert.equal(readFileSync(config+"/vault.path","utf8").trim(),config+"/vault.enc");
assert.equal(readFileSync(config+"/vault.passphrase","utf8"),original);
console.log("Concurrent initialization, vault switching and profile updates passed");
rmSync(home,{force:true,recursive:true});
console.log("Passphrase rotation preserves concurrent edits and reset rejects a changed pointer");
