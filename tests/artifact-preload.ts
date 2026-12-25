import {strict as assert} from "node:assert";
const original=globalThis.fetch;
globalThis.fetch=((url,opts)=>{
  assert.equal(String(url),"https://api.anthropic.com/api/artifacts/mcp");
  return original(process.env.ARTIFACT_FIXTURE!,opts);
}) as typeof fetch;
