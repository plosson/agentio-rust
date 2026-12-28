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
// Start with two cuts of different byte lengths so Alt+Y can cycle
// immediately. Exercise edits in the middle of a line, then undo and redo.
const cuts=["🌿","\x15","a","b","\x15","x","\x01","\x19","\x1by","\x1f","\x1e"];
const cycleKeys=[...keys,"\x19","\x1by","\x1by","\x15","\x0b","\x1b\x7f","\x1b[3;5~"];
function compare(keys:string[]){
  const input=new PassThrough(),output=new PassThrough();
  output.resume();
  const rl=createInterface({input,output,terminal:true});
  const edits=[];
  for(const key of keys){
    input.write(key);
    edits.push([key,rl.line,Buffer.byteLength(rl.line.slice(0,rl.cursor))]);
  }
  rl.close();
  console.log(JSON.stringify(edits));
}

// Readline accepts the file and group separators as literal input.
// They can be pasted alongside Unicode, moved over and restored by undo.
for(const separator of ["\x1c","\x1d"]){
  compare(["a","🌿",separator,"b","\x02","\x7f","\x1f","\x1e","\x1f","\x01","\x1bf","!"]);
  compare(["a","\x1b[200~","a",separator,"b","\x1b[201~","\x15","\x19","\x1f","\x1e"]);
}
let seed=18;
for(let trial=0;trial<128;trial++){
  const pool=trial<64?keys:cycleKeys;
  const sequence=[];
  for(let i=0;i<96;i++){
    seed=(Math.imul(seed,1664525)+1013904223)>>>0;
    sequence.push((trial>=64?cuts[i]:undefined)??pool[(seed>>>8)%pool.length]);
  }
  compare(sequence);
}

// Start inside a word. Readline distinguishes character movement, word
// movement and ignored combinations, including rxvt's lowercase arrows.
for(const prefix of ["[","O","[0;","[1;","[2;","[9;"]){
  for(const modifier of "0123456789"){
    for(const suffix of "CDHFcd"){
      compare([..."one two three","\x01","\x1bf","\x06","\x1b"+prefix+modifier+suffix,"!"]);
    }
  }
}
for(const key of "13478"){
  for(const modifier of "0123456789"){
    for(const suffix of "~$^"){
      compare([..."one two three","\x01","\x1bf","\x06","\x1b["+key+";"+modifier+suffix,"!","\x19","\x1f","\x1e"]);
    }
  }
}
