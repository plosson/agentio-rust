import { strict as assert } from "node:assert";
import { mkdtempSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

assert(existsSync("/.dockerenv"));
const home = mkdtempSync(join(tmpdir(),"spotify-cli-"));
Object.assign(process.env, {
  HOME:home, AGENTIO_HOME:home+"/config",
  AGENTIO_PASSPHRASE:"synthetic fixture only", AGENTIO_NO_AUTO_UPDATE:"1",
});
const rust=["./target/release/agentio"];
const bun=["bun","../src/index.ts"];
function run(client:string[],args:string[]) {
  const p=Bun.spawnSync([...client,...args],{env:process.env,stdin:"ignore",stdout:"pipe",stderr:"pipe"});
  return [p.exitCode,p.stdout.toString(),p.stderr.toString()];
}
assert.equal(run(rust,["vault","init","--no-migrate"])[0],0);
const {saveProfile}=await import("../../src/config/profile-store");
for(const readOnly of [false,true]) {
  await saveProfile("spotify",readOnly?"viewer":"demo",{
    clientId:"test", accessToken:"synthetic", refreshToken:"synthetic-refresh",
    expiryDate:Date.now()+3600000, authorizedAt:new Date().toISOString(),
    userId:"test",displayName:"User",readOnly,scopes:[]
  });
}
const cases=[
  "library list --type invalid","library save spotify:local:example",
  "get abc","get abc --type track","get spotify:unknown:abc",
  "get spotify:local:abc","get https://example.test/track/abc",
  "get 0123456789abcd --type local","get spotify:user:0123456789abcd --type user",
  "get short --type user","get https://open.spotify.com/user/0123456789abcd --type user",
  "get spotify:artist:demo --type album","get https://open.spotify.com/track/id --type artist",
  "search demo --offset 999","search demo --limit 0","history --after invalid",
  "top artists --range invalid","player volume 101","player repeat invalid",
  "player shuffle invalid","player seek 3:000"
];
const denied=["library save spotify:track:test","library remove spotify:album:test",
  "playlist create demo","playlist add demo spotify:track:id","playlist dedupe demo --dry-run",
  "playlist update demo --name renamed","playlist remove demo spotify:track:id",
  "playlist reorder demo --from 2 --to 1","playlist delete demo --yes",
  "playlist replace demo spotify:track:id --yes",
  "player pause","player volume 20","player transfer demo","player play","player next",
  "player previous","player shuffle on","player repeat track","player seek 1:00",
  "player queue add spotify:track:test"];
let failed=0;
for(const c of [...cases,...denied]) {
  const viewer=denied.includes(c);
  const args=["spotify",...c.split(" "),"--profile",viewer?"viewer":"demo"];
  const expected=run(bun,args);
  const actual=run(rust,args);
  try{
    assert.equal(expected[0],viewer?2:1);
    assert.deepEqual(actual,expected);
  }catch(e){console.error(c,expected,actual); failed++}
}
assert.equal(failed,0);
console.log("Matched "+(cases.length+denied.length)+" Spotify validation and read-only failures with Bun");

await saveProfile("spotify","expired",{
  clientId:"test", accessToken:"synthetic", refreshToken:"synthetic-refresh",
  expiryDate:1,authorizedAt:"2020-01-01T00:00:00.000Z",
  userId:"test",displayName:"User",readOnly:false,scopes:[]
});
for(const flags of [[],["--json"]]){
  const args=["spotify","account","--profile","expired",...flags];
  const expected=run(bun,args);
  assert.notEqual(expected[0],0);
  assert.deepEqual(run(rust,args),expected);
}
const occupied=Bun.serve({hostname:"127.0.0.1",port:3010,fetch(){return new Response(null,{status:500})}});
function manual(client:string[],flags:string[],redirect:string){
  const child=Bun.spawnSync([...client,"spotify","profile","add","--no-browser",...flags],{
    env:process.env,stdin:Buffer.from(redirect+"\n"),timeout:10000
  });
  const err=child.stderr.toString();
  const address=err.match(/https:\/\/accounts\.spotify\.com\/authorize\?\S+/)?.[0];
  const params=address?Object.fromEntries(new URL(address).searchParams):{};
  if(address){
    assert.equal(params.redirect_uri,"http://127.0.0.1:3010/callback");
    assert.equal(params.code_challenge_method,"S256");
    assert.match(params.code_challenge,/^[\w-]{43}$/);
    assert(params.state.length>=20);
    assert(!params.code_verifier);
    delete params.state;
    delete params.code_challenge;
  }
  assert.notEqual(child.exitCode,0);
  return {status:child.exitCode,out:child.stdout.toString(),err:address?err.replace(address,"<url>"):err,params};
}
try{
  for(const [args,redirect] of [
    [["--client-id"," "],""],
    [["--client-id","demo","--read-only"],"http://127.0.0.1:3010/callback?error=denied&error_description=cancelled"],
    [["--client-id","demo"],"http://127.0.0.1:3010/callback?state=bad&code=x"],
    [["--client-id","demo"],"https://["]
  ] as const){
    const expected=manual(bun,[...args],redirect);
    assert.deepEqual(manual(rust,[...args],redirect),expected);
  }
  console.log("Matched Spotify sign-in expiry and manual authorization with port 3010 occupied");
}finally{occupied.stop(true)}
