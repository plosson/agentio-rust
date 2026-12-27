import {strict as assert} from "node:assert";
const base=process.env.DROPBOX_FIXTURE!;
assert(/^http:\/\/127\.0\.0\.1:\d+$/.test(base));
const original=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  const url=new URL(String(input));
  if(url.origin===process.env.DROPBOX_HUB_FIXTURE)return original(input,init);
  assert.equal(url.origin,"https://api.dropboxapi.com");
  return original(base+url.pathname,init);
}) as typeof fetch;
