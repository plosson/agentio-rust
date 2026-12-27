import {nestedJson,nestedMetadata} from "./nested-json";

// Keep the hub-issued secret and key ID intact. Only the JSON encoding
// and optional metadata differ between these equivalent tokens.
export function tokenVariants(token:string){
  const [prefix,encoded,secret]=token.split(".");
  const meta=JSON.parse(Buffer.from(encoded,"base64url").toString());
  function encode(raw:string,pad=false){
    const value=Buffer.from(raw).toString("base64url");
    return [prefix,pad?value.padEnd(Math.ceil(value.length/4)*4,"="):value,secret].join(".");
  }
  const raw=JSON.stringify(meta);
  return [
    encode(raw.replace('"v":1','"v":1.0')),
    encode(raw.replace('"v":1','"v":1e0')),
    encode(raw+" ".repeat((4-Buffer.byteLength(raw)%3)%3),true),
    encode(JSON.stringify({...meta,extra:nestedMetadata})),
    ...[nestedJson,'"\\ud800"', "[".repeat(540)+"0"+"]".repeat(540)].map(extra=>
      encode(raw.slice(0,-1)+',"extra":'+extra+'}')),
  ];
}
