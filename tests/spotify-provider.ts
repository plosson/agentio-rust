import assert from "node:assert/strict";
import {https,providerCli} from "./provider-https";

// Keep the injected transport for socket failures. In HTTPS mode both
// clients and daemons use their production endpoints without a preload.
export function spotifyCli(native:boolean,args:string[]=[]){
  return providerCli(native,args,args.length?"spotify::auth::tests::cli":"status::comparison::probe_cli","spotify-auth");
}

export function spotifyPath(req:Request){
  const url=new URL(req.url);
  if(!https)return url.pathname;
  if(url.hostname==="127.0.0.1"){
    assert(url.pathname.startsWith("/v1/profiles"));
    return url.pathname;
  }
  if(url.hostname==="accounts.spotify.com"){
    assert.equal(url.pathname,"/api/token");
    return "/token";
  }
  assert.equal(url.hostname,"api.spotify.com");
  assert(url.pathname.startsWith("/v1/"));
  return url.pathname.slice("/v1".length);
}
