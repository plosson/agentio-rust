import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/native-prompts-");
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
const secret="sk-ant-api-offline",url="https://forum.example.test";
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",
  AGENTIO_PASSPHRASE:"disposable prompt fixture",AGENTIO_TOKEN:"",AGENTIO_MEMORY_TOKEN:"",
  NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",TERM:"xterm"};
const vault=()=>readFileSync(env.AGENTIO_HOME+"/vault.enc");
// Start with an already closed pipe. Ending a live pipe during the next
// readline prompt can instead submit a blank model in Bun.
function compareModel(service:string,input:string,cancelled=false){
  const flags=service==="claude"?["--method","paste"]:[];
  const results=[reference,rust].map(cmd=>{
    const before=vault();
    const child=Bun.spawnSync([...cmd,service,"profile","add",...flags],{
      env,stdin:Buffer.from(input),timeout:12000});
    const out=child.stdout.toString(),err=child.stderr.toString();
    assert.equal(child.exitCode,cancelled?1:0);
    assert(!(out+err).includes(secret));
    if(cancelled){
      assert.match(err,/User force closed the prompt with SIGINT/);
      assert(!err.includes("? Default model: "));
    }else assert(err.endsWith("? Default model: "));
    assert(before.equals(vault()),service+" modified the vault");
    return {out,err};
  });
  assert.deepEqual(results[1],results[0]);
}

// A URL must arrive separately from the password. Check the Rust behavior
// directly here because Bun can observe a live writer closing at either prompt.
async function interrupted(service:string,first:string,password:string,last:string){
  const before=vault();
  const steps=[["? "+first+": ",url],["? "+password,secret]];
  const child=Bun.spawn([...rust,service,"profile","add"],{
    env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
  let step=0;
  async function collect(stream:ReadableStream<Uint8Array>){
    let text="";
    for await(const part of stream.pipeThrough(new TextDecoderStream())){
      text+=part;
      if(step<steps.length && text.includes(steps[step][0])){
        child.stdin.write(steps[step++][1]+"\n");
        await child.stdin.flush();
        if(step===steps.length)await child.stdin.end();
      }
    }
    return text;
  }
  const [code,out,err]=await Promise.all([child.exited,collect(child.stdout),collect(child.stderr)]);
  assert(!child.signalCode && code===0,service+" did not exit cleanly");
  assert.equal(step,steps.length);
  assert(!(out+err).includes(secret));
  assert(err.endsWith("? "+last+": "),service+" did not stop at "+last);
  assert(before.equals(vault()),service+" modified the vault");
}
try{
  assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env}).exitCode,0);
  compareModel("claude",secret+"\n");
  compareModel("claude",secret+"\nsonnet\n");
  compareModel("claude",secret+"\n\x03",true);
  compareModel("jev",secret+"\n");
  await interrupted("discourse","Forum URL","API key","Username");
  await interrupted("memory","Graphiti server URL","Bearer token","Default group");
  console.log("4 Bun comparisons and 2 staged interruptions preserved the vault");
}finally{rmSync(home,{recursive:true,force:true})}
