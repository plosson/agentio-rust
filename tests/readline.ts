// Feed the same edits into Bun's terminal readline and the Rust prompt editor.
// Compare after every key, including cursor movement between undo and redo.
import {createInterface} from "node:readline";
import {PassThrough} from "node:stream";
import {existsSync} from "node:fs";
import {strict as assert} from "node:assert";
assert(existsSync("/.dockerenv"));

const keys=["a","b","é","文","🌿"," ",".","\x01","\x05","\x02","\x06",
  "\x7f","\x1b[3~","\x0b","\x15","\x19","\x17","\x1bb","\x1bf","\x1bd",
  "\x1f","\x1e","\x1f","\x1e"];
let seed=18;
for(let trial=0;trial<64;trial++){
  const input=new PassThrough(),output=new PassThrough();
  output.resume();
  const rl=createInterface({input,output,terminal:true});
  const edits=[];
  for(let i=0;i<96;i++){
    seed=(Math.imul(seed,1664525)+1013904223)>>>0;
    const key=keys[(seed>>>8)%keys.length];
    input.write(key);
    edits.push([key,rl.line,Buffer.byteLength(rl.line.slice(0,rl.cursor))]);
  }
  rl.close();
  console.log(JSON.stringify(edits));
}
