import {strict as assert} from "node:assert";
const origin=process.env.REVOLUT_FIXTURE!;
assert(origin.startsWith("http://127.0.0.1:"));
const original=globalThis.fetch;
globalThis.fetch=((url,opts)=>{
 const u=new URL(String(url));
 if(u.origin===process.env.REVOLUT_HUB_FIXTURE){
   assert.equal(u.hostname,"127.0.0.1");
   return original(url,opts);
 }
 assert(["sandbox-b2b.revolut.com","b2b.revolut.com"].includes(u.hostname));
 const env=u.hostname.startsWith("sandbox-")?"sandbox":"production";
 return original(origin+"/"+env+u.pathname+u.search,opts);
}) as typeof fetch;
