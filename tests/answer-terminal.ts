import {strict as assert} from "node:assert";
import {existsSync} from "node:fs";

assert(existsSync("/.dockerenv"));
// Send each line only after its question appears, just as a user would.
const [command,...steps]=Bun.argv.slice(2);
assert(steps.length>0 && steps.length%2===0);
const child=Bun.spawn(["script","-qec",command,"/dev/null"],{
  stdin:"pipe",stdout:"pipe",stderr:"inherit",timeout:10000
});
let pending="";
const decoder=new TextDecoder();
try{
  for await(const part of child.stdout){
    process.stdout.write(part);
    pending+=decoder.decode(part,{stream:true});
    if(steps.length && pending.includes(steps[0])){
      const [,answer]=steps.splice(0,2);
      pending="";
      child.stdin.write(answer+"\r");
      await child.stdin.flush();
    }
  }
  assert.equal(steps.length,0,"Missing prompt "+steps[0]);
  process.exitCode=(await child.exited)??1;
}finally{child.kill()}
