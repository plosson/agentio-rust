import "./atlassian-test-app";
import assert from "node:assert/strict";
const original=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  const u=new URL(String(input));
  if(u.origin===process.env.ATL_HUB_FIXTURE)return original(input,init);
  assert(u.href==="https://auth.atlassian.com/oauth/token"||u.origin==="https://api.atlassian.com");
  return original("http://127.0.0.1:"+Number(process.env.ATL_PORT)+u.pathname+u.search,init);
}) as typeof fetch;
