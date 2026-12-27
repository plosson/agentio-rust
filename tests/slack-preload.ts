import {strict as assert} from "node:assert";
const origin=process.env.SLACK_FIXTURE!;
assert(origin.startsWith("http://127.0.0.1:"));
const original=globalThis.fetch;
globalThis.fetch=((url,opts)=>{
  const u=new URL(String(url));
  if(u.hostname==="127.0.0.1"&&u.origin===process.env.SLACK_HUB_FIXTURE)return original(url,opts);
  assert(["slack.com","hooks.slack.com","files.slack.com"].includes(u.hostname));
  if(u.hostname==="files.slack.com"&&process.env.SLACK_FILES_FIXTURE){
    assert(process.env.SLACK_FILES_FIXTURE.startsWith("http://127.0.0.1:"));
    return original(process.env.SLACK_FILES_FIXTURE+u.pathname,opts);
  }
  return original(origin+(u.hostname==="hooks.slack.com"?"/webhook":u.hostname==="files.slack.com"?"/storage"+u.pathname:u.pathname),opts);
}) as typeof fetch;
