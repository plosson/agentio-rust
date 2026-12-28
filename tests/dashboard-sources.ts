import { classicScript } from "../../src/daemon/ui/assets";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";

export function withRustScreens(source:string){
  // The Rust dashboard guards concurrent edits and invalidates stale reads.
  // dashboard.py exercises these changes in Chromium. Check the exact served
  // sources in Bun's original positions, keeping the rest of the bundle pinned.
  for(const screen of ["core","unlock","profiles","machines","connect","authorize","access","settings","usage","main"]){
    const path="src/daemon/ui/app/"+screen+".js";
    const upstream=classicScript(readFileSync("../"+path,"utf8"));
    assert.equal(source.split(upstream).length,2,"Missing or duplicate screen: "+screen);
    source=source.replace(upstream,()=>readFileSync(path,"utf8"));
  }
  return source;
}
