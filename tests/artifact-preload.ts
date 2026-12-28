import {strict as assert} from "node:assert";
const original=globalThis.fetch;
globalThis.fetch=((url,opts)=>{
  if(new URL(String(url)).origin===process.env.TEST_HUB_ORIGIN)return original(url,opts);
  assert.equal(String(url),"https://api.anthropic.com/api/artifacts/mcp");
  return original(process.env.ARTIFACT_FIXTURE!,opts);
}) as typeof fetch;
