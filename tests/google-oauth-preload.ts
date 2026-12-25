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
