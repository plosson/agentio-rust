// Use the same helper as Slack, Google Chat and Gmail. In a Chat export,
// a finished Drive lookup can release a provisional name out of order.
import {dedupeFilename} from "../../src/plugins/google/gchat/attachments";
import {existsSync} from "node:fs";
import assert from "node:assert/strict";
assert(existsSync("/.dockerenv"));
const used=new Set<string>(),live:string[]=[];
const events:[string|null,string][]=[];
function reserve(base:string){
  const name=dedupeFilename(base,used);
  live.push(name);
  events.push([base,name]);
}
function release(i:number){
  const [name]=live.splice(i,1);
  assert(used.delete(name.toLowerCase()));
  events.push([null,name]);
}
for(const base of ["File.csv","File (3).csv","FILE.CSV","file.csv","file.csv","FILE (3).csv"])reserve(base);
release(2);
reserve("File.csv");
release(1);
reserve("file.csv");
const names=["Report","report","report (2)","Report (2) (2)","report (3)","report.txt",
  "REPORT.TXT","Report (2).txt","report (3).txt","Report (04).txt","Report.tar.gz",
  "report.TAR.GZ","Résumé","RÉSUMÉ","ΟΣ.pdf","οσ.pdf","οσ (2).pdf","A.B_C","a.b_c","😀"];
let seed=47;
function next(n:number){seed=(Math.imul(seed,1664525)+1013904223)>>>0;return (seed>>>8)%n;}
for(let step=0;step<4096;step++){
  if(live.length && next(3)===0)release(next(live.length));
  else reserve(names[next(names.length)]);
}
console.log(JSON.stringify(events));
