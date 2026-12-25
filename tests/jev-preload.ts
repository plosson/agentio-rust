import {strict as assert} from "node:assert";
const original=globalThis.fetch;
globalThis.fetch=((url,opts)=>{
  assert.equal(String(url),"https://api.typesafe.ai/v1/systemone");
  return original(process.env.JEV_FIXTURE!,opts);
}) as typeof fetch;
