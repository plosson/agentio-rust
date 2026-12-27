import {strict as assert} from "node:assert";
const origin=process.env.ACCOUNT_FIXTURE!;
assert(/^http:\/\/127\.0\.0\.1:\d+$/.test(origin));
const real=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  const raw=String(input);
  if(new URL(raw).origin===process.env.ACCOUNT_HUB_FIXTURE)return real(input,init);
  if(raw.startsWith(origin+"/v1/profiles"))return real(input,init);
  assert(["https://auth.openai.com/oauth/token","https://platform.claude.com/v1/oauth/token"].includes(raw));
  return real(origin+new URL(raw).pathname,init);
}) as typeof fetch;
