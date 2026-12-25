import {strict as assert} from "node:assert";
import {existsSync} from "node:fs";

assert(existsSync("/.dockerenv"));

// The URL and username prompts write to stderr. The masked API key
// editor writes to stdout. Each prompt owns one stdin chunk.
export async function setupForum(answers:string[],flags:string[]=[],client=["./target/release/agentio"],env=process.env){
  const child=Bun.spawn([...client,"discourse","profile","add",...flags],{
    env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
  const prompts=["? Forum URL: ","? API key","? Username: "];
  let step=0;
  async function collect(stream:ReadableStream<Uint8Array>){
    let text="";
    for await(const part of stream.pipeThrough(new TextDecoderStream())){
      text+=part;
      if(step<prompts.length && text.includes(prompts[step])){
        child.stdin.write(answers[step++]+"\n");
        child.stdin.flush();
        if(step===prompts.length)child.stdin.end();
      }
    }
    return text;
  }
  const [code,out,err]=await Promise.all([child.exited,collect(child.stdout),collect(child.stderr)]);
  assert(!child.signalCode,"Discourse setup did not finish");
  if(code===0)assert.equal(step,prompts.length);
  return {code,out,err};
}

if(import.meta.main){
  const result=await setupForum([process.argv[2],"test","user"]);
  assert.equal(result.code,0,result.err);
  assert(result.out.includes('Profile "user" configured!'),result.err);
}
