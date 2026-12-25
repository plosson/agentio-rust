import {strict as assert} from "node:assert";
import {existsSync} from "node:fs";

assert(existsSync("/.dockerenv"));

export async function holdWriter(home:string,test:()=>Promise<void>){
  const writer=Bun.spawn(["flock",home+"/rust.lock","sh","-c","echo ready; read line"],{
    stdin:"pipe",stdout:"pipe",timeout:12000});
  try{
    assert(!(await writer.stdout.getReader().read()).done);
    await test();
  }finally{
    writer.stdin.end("release\n");
    await writer.exited;
  }
}
