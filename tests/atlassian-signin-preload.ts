import {mock} from "bun:test";
import assert from "node:assert/strict";
import {existsSync} from "node:fs";

assert(existsSync("/.dockerenv"));
const app={clientId:"demo-id",clientSecret:"demo-secret"};
mock.module("../../src/config/credentials",()=>({JIRA_OAUTH_CONFIG:app,ATLASSIAN_OAUTH_CONFIG:app}));
const original=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  const u=new URL(String(input));
  if(u.origin===process.env.ATL_HUB_FIXTURE)return original(input,init);
  assert(u.href==="https://auth.atlassian.com/oauth/token"||u.origin==="https://api.atlassian.com");
  return original("http://127.0.0.1:"+Number(process.env.ATL_PORT)+u.pathname+u.search,init);
}) as typeof fetch;
