import {strict as assert} from "node:assert";
const origin=process.env.FALCO_FIXTURE!;
assert(origin.startsWith("http://127.0.0.1:"));
if(process.env.FALCO_TEST_NOW){
 const {setSystemTime}=await import("bun:test");
 setSystemTime(new Date(process.env.FALCO_TEST_NOW));
}
const original=globalThis.fetch;
globalThis.fetch=((input,options)=>{
 const u=new URL(String(input));
 if(u.origin===process.env.FALCO_HUB_FIXTURE)return original(input,options);
 assert([origin,"https://accounts.horus-software.be","https://api.my-falco.be","https://horusapi-billing.azurewebsites.net"].includes(u.origin));
 return original(origin+u.pathname+u.search,options);
}) as typeof fetch;
