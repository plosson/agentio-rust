import {strict as assert} from "node:assert";
const origin=process.env.PICSI_FIXTURE!;
assert(origin.startsWith("http://127.0.0.1:"));
const original=globalThis.fetch;
globalThis.fetch=((input,options)=>{
 const u=new URL(String(input));
 if(u.origin===(process.env.PICSI_HUB_FIXTURE??process.env.TEST_HUB_ORIGIN))return original(input,options);
 assert([origin,"https://www.picsi.ai","https://cdn.example.test"].includes(u.origin));
 return original(origin+u.pathname+u.search,options);
}) as typeof fetch;
