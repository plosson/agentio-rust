#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" AGENTIO_PASSPHRASE="chatgpt fixture password"
export AGENTIO_HOME="$HOME/config" PATH="$HOME/bin:$PATH"
mkdir "$HOME/bin"
r() { ./target/release/agentio "$@"; }
r vault init --no-migrate
r chatgpt profile add --api-key synthetic --model fixture
if r profile reauth chatgpt default > "$HOME/out" 2>"$HOME/error"; then exit 1; else test $? = 1; fi
if bun ../src/index.ts profile reauth chatgpt default > "$HOME/ref" 2>"$HOME/error-ref"; then exit 1; else test $? = 1; fi
diff -u "$HOME/ref" "$HOME/out"
diff -u "$HOME/error-ref" "$HOME/error"
bun -e '
import {saveProfile} from "../src/config/profile-store";
await saveProfile("chatgpt","account",{kind:"chatgpt",accessToken:"example-access",idToken:"example-id",refreshToken:"must-stay-in-vault",accountId:"example-account",expiresAt:Date.now()+3600000,model:"fixture"});
'
cat > "$HOME/bin/codex" <<'STUB'
#!/usr/local/bin/bun
import assert from "node:assert/strict";
import {statSync} from "node:fs";
const home=process.env.CODEX_HOME;
for(const dir of [home,process.cwd()])assert.equal(statSync(dir).mode & 0o777,0o700);
assert(home.split("/").pop().startsWith("agentio-codex-home-"));
assert(process.cwd().split("/").pop().startsWith("agentio-codex-"));
// The reference can inherit the caller environment. Rust isolates the external tool.
if(await Bun.file(import.meta.path+".rust").exists()&&process.env.AGENTIO_TOKEN)process.exit(97);
if(process.env.CODEX_API_KEY==="synthetic"){
  assert(!await Bun.file(home+"/auth.json").exists());
}else{
  const auth=await Bun.file(home+"/auth.json").json();
  assert.equal(statSync(home+"/auth.json").mode & 0o777,0o600);
  assert.equal(auth.auth_mode,"chatgpt");
  assert.equal(auth.last_refresh,new Date(auth.last_refresh).toISOString());
  assert.deepEqual(auth.tokens,{access_token:"example-access",id_token:"example-id",account_id:"example-account",refresh_token:""});
  assert.equal(process.env.CODEX_API_KEY,undefined);
}
assert.equal(process.env.OPENAI_BASE_URL,undefined);
const prompt=await Bun.stdin.text();
if(prompt==="expired"){console.log(JSON.stringify({type:"turn.failed",error:{message:process.env.CODEX_API_KEY?"401 expired synthetic":"401 expired example-access example-id"}}));process.exit(1)}
if(prompt==="limited"){console.log(JSON.stringify({type:"error",message:"usage limit reached"}));process.exit(1)}
assert.equal(prompt,"Question\n\nContext");
await Bun.write(home+"/answer.txt","Fixture answer");
console.log(JSON.stringify({type:"turn.completed",usage:{input_tokens:5}}));
STUB
chmod 700 "$HOME/bin/codex"
printf ' Context ' | OPENAI_BASE_URL=https://example.invalid CODEX_API_KEY=ambient r chatgpt ask Question --profile account --json >"$HOME/answer"
bun -e 'const r=await Bun.stdin.json(); if(r.answer!=="Fixture answer"||r.usage.input_tokens!==5||r.model!=="fixture")process.exit(1)' < "$HOME/answer"
for mode in expired limited; do
  result=0
  r chatgpt ask "$mode" --profile account --json >"$HOME/out" 2>"$HOME/error" || result=$?
  test "$result" != 0
  ref=0
  bun ../src/index.ts chatgpt ask "$mode" --profile account --json >"$HOME/ref" 2>"$HOME/error-ref" || ref=$?
  test "$ref" = "$result"
  diff -u "$HOME/ref" "$HOME/out"
  diff -u "$HOME/error-ref" "$HOME/error"
  ! grep -Eq 'example-access|example-id|must-stay-in-vault' "$HOME/out" "$HOME/error"
done
echo 'ChatGPT account adapter, vault interoperability, reauthentication, redaction and rate limit checks passed'
bun "$@" tests/chatgpt-profiles.ts
