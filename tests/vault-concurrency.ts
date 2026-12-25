import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, rmSync, readFileSync } from "node:fs";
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
rmSync(home,{force:true,recursive:true});
console.log("Passphrase rotation preserves concurrent edits and reset rejects a changed pointer");
