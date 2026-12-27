import {strict as assert} from "node:assert";
const origin=process.env.SPOTIFY_AUTH_FIXTURE!;
assert(/^http:\/\/127\.0\.0\.1:\d+$/.test(origin));
const real=globalThis.fetch;
globalThis.fetch=((input,init)=>{
  const raw=String(input);
  if(new URL(raw).origin===process.env.SPOTIFY_HUB_FIXTURE)return real(input,init);
  if(process.env.SPOTIFY_CATALOG_FIXTURE==="1"&&raw.startsWith("https://api.spotify.com/v1/"))
    return real(origin+new URL(raw).pathname+new URL(raw).search,init);
  if(raw.startsWith(origin+"/v1/profiles"))return real(input,init);
  if(["/me/player","/me/playlists","/playlists/","/me/library?"].some(path=>raw.startsWith("https://api.spotify.com/v1"+path)))return real(origin+raw.slice("https://api.spotify.com/v1".length),init);
  const path=raw==="https://accounts.spotify.com/api/token"?"/token":raw==="https://api.spotify.com/v1/me"?"/me":null;
  assert(path,"unexpected provider endpoint");
  return real(origin+path,init);
}) as typeof fetch;
