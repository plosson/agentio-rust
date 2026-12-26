import assert from "node:assert/strict";
const origin=process.env.WEBHOOK_FIXTURE!;
assert(origin.startsWith("http://127.0.0.1:"));
const original=globalThis.fetch;
globalThis.fetch=((url,opts)=>{
  const {hostname,pathname}=new URL(String(url));
  if(new URL(String(url)).origin===origin && pathname.startsWith("/v1/"))return original(url,opts);
  assert(["hooks.slack.com","chat.googleapis.com","relay.example","slack.com"].includes(hostname));
  if(hostname==="slack.com")return original(origin+pathname,opts);
  return original(origin+(hostname==="hooks.slack.com"?"/slack":"/gchat"),opts);
}) as typeof fetch;
