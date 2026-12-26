import assert from "node:assert/strict";
const base="http://127.0.0.1:"+Number(process.env.STATUS_PORT);
const original=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  const u=new URL(String(input));
  if(u.origin===base)return original(input,init);
  if(u.href==="https://api.spotify.com/v1/me")return original(base+"/me",init);
  if(u.href==="https://sandbox-b2b.revolut.com/api/1.0/accounts")return original(base+"/sandbox"+u.pathname,init);
  assert(["https://api.my-falco.be/user/me","https://www.picsi.ai/user/info",
    "https://api.typesafe.ai/v1/systemone","https://api.higgsfield.ai/requests/00000000-0000-0000-0000-000000000000/status",
    "https://api.atlassian.com/ex/jira/cloud/rest/api/3/myself",
    "https://api.atlassian.com/ex/jira/cloud/rest/api/3/project/search?maxResults=1",
    "https://api.atlassian.com/ex/confluence/cloud/wiki/api/v2/spaces?limit=1",
    "https://api.github.com/user","https://slack.com/api/auth.test",
    "https://api.dropboxapi.com/2/users/get_current_account"].includes(u.href));
  return original(base+u.pathname+u.search,init);
}) as typeof fetch;
