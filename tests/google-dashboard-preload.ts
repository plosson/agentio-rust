import "./google-oauth-preload";
import {OAuth2Client} from "google-auth-library";

// Keep the real Google client's automatic renewal and retries. Only the
// destination of the API calls changes. The token mock is shared with setup.
const endpoint=new URL(process.env.GOOGLE_FIXTURE!);
const request=OAuth2Client.prototype.request;
OAuth2Client.prototype.request=function(options,...args){
  const url=new URL(options.url);
  if(!url.hostname.endsWith(".googleapis.com"))throw Error("Unexpected Google probe");
  return request.call(this,{...options,url:new URL(url.pathname+url.search,endpoint)},...args);
};

// Chat directory and media requests and Drive batches use fetch directly.
const originalFetch=globalThis.fetch;
globalThis.fetch=((input,...args)=>{
  const raw=String(input);
  if(/^https:\/\/(people|chat|www)\.googleapis\.com\//.test(raw)){
    const url=new URL(raw);
    return originalFetch(endpoint.origin+url.pathname+url.search,...args);
  }
  return originalFetch(input,...args);
}) as typeof fetch;

// Gmail PDF exports run in an offline Docker container as root.
if(process.argv.includes("gmail")&&process.argv.includes("export")){
  const spawn=Bun.spawnSync;
  Bun.spawnSync=((args:string[],...rest:any[])=>{
    if(Array.isArray(args)&&args[0]==="/usr/bin/chromium")
      return spawn([args[0],"--no-sandbox","--user-data-dir="+process.env.HOME+"/chrome",...args.slice(1)]);
    return spawn(args,...rest);
  }) as typeof spawn;
}
