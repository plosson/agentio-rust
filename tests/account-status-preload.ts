import assert from "node:assert/strict";
const base="http://127.0.0.1:"+Number(process.env.STATUS_PORT);
const original=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  const u=new URL(String(input));
  if(u.origin===base)return original(input,init);
  assert(["https://api.github.com/user","https://slack.com/api/auth.test",
    "https://api.dropboxapi.com/2/users/get_current_account"].includes(u.href));
  return original(base+u.pathname,init);
}) as typeof fetch;
