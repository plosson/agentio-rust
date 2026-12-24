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
  "get spotify:artist:demo --type album","get https://open.spotify.com/track/id --type artist",
  "search demo --offset 999","search demo --limit 0","history --after invalid",
  "top artists --range invalid","player volume 101","player repeat invalid",
  "player shuffle invalid","player seek 3:000"
];
const denied=["library save spotify:track:test","library remove spotify:album:test",
  "playlist create demo","playlist add demo spotify:track:id","playlist dedupe demo --dry-run",
  "player pause","player volume 20","player transfer demo"];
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
