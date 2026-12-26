import {mock} from "bun:test";
import assert from "node:assert/strict";
const base=process.env.GH_FIXTURE!;
assert(/^http:\/\/127\.0\.0\.1:\d+$/.test(base));
mock.module("../../src/config/credentials",()=>({GITHUB_OAUTH_CONFIG:{clientId:"demo-id",clientSecret:"demo-secret"}}));
const original=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  const u=new URL(String(input));
  if(u.origin===base||u.origin===process.env.GH_HUB_FIXTURE)return original(input,init);
  if(u.origin==="https://api.github.com" && u.pathname.startsWith("/repos/owner/repo/actions/secrets/"))return original(base+u.pathname,init);
  assert(["https://github.com/login/oauth/access_token","https://api.github.com/user"].includes(u.href));
  return original(base+u.pathname,init);
}) as typeof fetch;
