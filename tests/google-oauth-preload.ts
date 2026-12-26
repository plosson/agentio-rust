import {OAuth2Client} from "google-auth-library";
import {existsSync} from "node:fs";
const endpoint=new URL(process.env.GOOGLE_FIXTURE!);
if(!existsSync("/.dockerenv") || endpoint.hostname!=="127.0.0.1")throw Error("Expected Docker loopback fixture");
// Retain the Google SDK's grant handling, including its refresh token
// preservation. Replace the client registration and endpoint with fixtures.
for(const method of ["refreshTokenNoCache","getTokenAsync"]){
  const original=OAuth2Client.prototype[method];
  OAuth2Client.prototype[method]=function(...args){
    this._clientId="fixture";this._clientSecret="test-secret";
    this.endpoints={...this.endpoints,oauth2TokenUrl:new URL("/token",endpoint)};
    return original.apply(this,args);
  };
}
const originalFetch=globalThis.fetch;
globalThis.fetch=((input,...args)=>String(input)==="https://www.googleapis.com/oauth2/v2/userinfo"
  ?originalFetch(endpoint.origin+"/oauth2/v2/userinfo",...args):originalFetch(input,...args)) as typeof fetch;

// Chat setup validates the grant against the spaces API before saving.
if(process.env.GOOGLE_CHAT_SETUP==="1"){
  const {mock}=await import("bun:test");
  const {chat}=await import("@googleapis/chat");
  mock.module("@googleapis/chat",()=>({chat:(options:any)=>{
    const api=chat(options);
    const list=api.spaces.list.bind(api.spaces);
    api.spaces.list=(params:any)=>list(params,{rootUrl:endpoint.href,retry:false});
    return api;
  }}));
}
