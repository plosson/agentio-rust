import {strict as assert} from "node:assert";
const origin=process.env.SLACK_FIXTURE!;
assert(origin.startsWith("http://127.0.0.1:"));
const original=globalThis.fetch;
globalThis.fetch=((url,opts)=>{
  const u=new URL(String(url));
  assert(["slack.com","hooks.slack.com","files.slack.com"].includes(u.hostname));
  return original(origin+(u.hostname==="hooks.slack.com"?"/webhook":u.hostname==="files.slack.com"?"/storage"+u.pathname:u.pathname),opts);
}) as typeof fetch;
