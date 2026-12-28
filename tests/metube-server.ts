import assert from "node:assert/strict";
import {existsSync,mkdtempSync,readFileSync,rmSync} from "node:fs";
import {createHash} from "node:crypto";

assert(existsSync("/.dockerenv"));
const base="http://media-server:8081",source="http://127.0.0.1:8800/";
const digest=process.env.MEDIA_SHA256;
assert.match(digest??"",/^[a-f0-9]{64}$/);
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const home=mkdtempSync("/tmp/metube-server-");
const downloads=home+"/Downloads";

function exercise(client:string[],side:string){
  const env={...process.env,HOME:home,AGENTIO_HOME:home+"/"+side,AGENTIO_TOKEN:"",
    AGENTIO_PASSPHRASE:"temporary media test",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  function run(args:string[]){
    const child=Bun.spawnSync([...client,...args],{env,stdin:"ignore",timeout:30000});
    const out=child.stdout.toString(),err=child.stderr.toString();
    assert.equal(child.exitCode,0,JSON.stringify({side,args,out,err}));
    return {out,err};
  }
  run(["vault","init","--no-migrate"]);
  const results=[run(["metube","profile","add","--url",base,"--username","","--profile","local"])];
  function command(...args:string[]){
    const result=run(["metube",...args,"--profile","local","--json"]);
    // The server can finish before the first poll. Compare final progress only.
    if(args[0]==="get")result.err=result.err.trimEnd().split("\n").at(-1)!;
    results.push(result);
    return JSON.parse(result.out);
  }
  function verify(path:string){
    assert(path.startsWith(downloads+"/"));
    assert.equal(createHash("sha256").update(readFileSync(path)).digest("hex"),digest);
  }
  assert.deepEqual(command("list"),[]);
  const [clip]=command("get",source+"clip.mp4","--keep");
  assert.equal(clip.state,"finished");
  verify(clip.path);
  const [listed]=command("list","--done");
  assert.equal(listed.key,clip.key);
  assert.deepEqual(command("status",clip.id),listed);
  const [copy]=command("fetch",clip.key,"--keep");
  assert.notEqual(copy.path,clip.path);
  verify(copy.path);
  verify(clip.path);
  assert.equal(command("delete",clip.id)[0].key,clip.key);
  assert.deepEqual(command("list"),[]);
  const [second]=command("get",source+"second.mp4","--keep");
  verify(second.path);
  assert.equal(command("clear","--done")[0].key,second.key);
  assert.deepEqual(command("list"),[]);
  // Reuse the same URLs with automatic removal instead of delete and clear.
  const [again]=command("get",source+"clip.mp4");
  verify(again.path);
  assert.deepEqual(command("list"),[]);
  const [retained]=command("get",source+"second.mp4","--keep");
  verify(retained.path);
  const [removed]=command("fetch",retained.key);
  verify(removed.path);
  assert.deepEqual(command("list"),[]);
  rmSync(downloads,{recursive:true});
  return results;
}
try{
  const expected=exercise(bun,"bun");
  assert.deepEqual(exercise(rust,"rust"),expected);
  console.log("Matched "+expected.length+" real MeTube responses and verified all downloaded files");
}finally{rmSync(home,{recursive:true,force:true})}
