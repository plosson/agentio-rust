import {strict as assert} from "node:assert";
import {timing} from "../../src/plugins/higgsfield/requests";
const origin=process.env.HF_TEST_ORIGIN!;
assert(origin.startsWith("http://127.0.0.1:"));
timing.pollStartMs=timing.pollMaxMs=timing.jitterMs=0;
const original=globalThis.fetch;
globalThis.fetch=((url,opts)=>{
  if(new URL(String(url)).origin===process.env.TEST_HUB_ORIGIN)return original(url,opts);
  const u=new URL(String(url));
  assert(u.origin===origin||u.origin==="https://api.higgsfield.ai");
  return original(origin+u.pathname+u.search,opts);
}) as typeof fetch;
