// Observe only the test runner's direct invocations of the packaged CLI.
// Never write user arguments, provider payloads or environment values.
import assert from "node:assert/strict";
import {appendFileSync,existsSync,readFileSync} from "node:fs";
import {resolve} from "node:path";
import catalog from "../catalog.json";

assert(existsSync("/.dockerenv"));
const log=process.env.PACKAGED_COVERAGE!;
assert(log.startsWith("/tmp/"));
const binary=resolve("target/release/agentio");
const services=new Set("chatgpt claude discourse elastic kite memory metube notes pagerio recommand rss secrets sql whatsapp".split(" "));
const commands=catalog.docs.commands.filter(c=>c.group==="service")
  .map(c=>c.command.split(" ").slice(1))
  .filter(([service,action])=>services.has(service)&&(service!=="claude"||action==="ask"))
  .sort((a,b)=>b.length-a.length);

if(import.meta.main){
  const success=new Set(readFileSync(log,"utf8").trim().split("\n"));
  assert.equal(commands.length,155);
  const missing=commands.map(parts=>parts.join(" ")).filter(name=>!success.has(name));
  assert.deepEqual(missing,[],"No successful packaged invocation for "+missing.join(", "));
  console.log("Verified successful release CLI invocations for all",commands.length,"commands");
}else{
  for(const key of ["spawn","spawnSync"] as const){
    const original=Bun[key];
    Bun[key]=new Proxy(original,{
      apply(target,self,args){
        const argv=Array.isArray(args[0])?args[0]:args[0].cmd;
        const child=Reflect.apply(target,self,args);
        if(!argv?.length||resolve(argv[0])!==binary||
          argv.some(arg=>["--help","-h","--dry-run"].includes(arg)))return child;
        const command=commands.find(parts=>parts.every((word,i)=>word===argv[i+1]));
        if(command){
          const record=(code:number)=>{
            if(code===0)appendFileSync(log,command.join(" ")+"\n");
          };
          if(key==="spawnSync")record(child.exitCode);
          else child.exited.then(record);
        }
        return child;
      }
    });
  }
}
