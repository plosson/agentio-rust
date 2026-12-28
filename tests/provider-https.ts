import assert from "node:assert/strict";
import {existsSync} from "node:fs";

// The HTTPS suites use the real service URLs inside a network-isolated container.
// The original test executable and Bun preloads still inject raw socket failures.
export const https=process.argv.includes("--https");
assert(existsSync("/.dockerenv")&&(https||process.env.RUST_TEST_BIN));
export const listener=https?{
  hostname:"127.0.0.1",port:443,
  tls:{key:Bun.file(process.env.HOME+"/server.key"),cert:Bun.file(process.env.HOME+"/server.pem")}
}:{hostname:"127.0.0.1",port:0};

export function providerCli(rust:boolean,args:string[],fixture:string,preload:string){
  if(https)return rust?["./target/release/agentio",...args]:["bun","../src/index.ts",...args];
  return rust?[process.env.RUST_TEST_BIN!,"--exact",fixture,"--ignored","--nocapture"]:
    ["bun","--preload","./tests/"+preload+"-preload.ts","../src/index.ts",...args];
}
