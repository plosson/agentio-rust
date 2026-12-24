#!/bin/sh
set -eu
test -f /.dockerenv
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
printf '%s\n' '#!/bin/sh' 'exec bun tests/browser.ts "$1"' > "$dir/xdg-open"
chmod +x "$dir/xdg-open"
PATH="$dir:$PATH" AGENTIO_TOKEN=synthetic timeout 30 cargo test --release --offline --locked oauth::compare_browser -- --ignored

export HOME="$dir/home" AGENTIO_HOME="$dir/config" AGENTIO_PASSPHRASE="oauth comparison fixture"
export PATH="$dir:$PATH" AGENTIO_PLUGIN_PATHS="$dir/plugins"
mkdir -p "$HOME" "$AGENTIO_PLUGIN_PATHS"
cat > "$dir/plugins/oauthdemo.ts" <<'PLUGIN'
export default {
  apiVersion:1,id:"oauthdemo",displayName:"OAuth demo",description:"Offline OAuth fixture",
  profile:{
    browserSignIn:true,
    async validate(ctx){return {valid:!!ctx.credentials.code, info:"fixture"}},
    async setup(options,ctx){
      const response=await ctx.oauth({
        serviceName:"Example",expectedState:"expected",host:"127.0.0.1",path:"/auth/return",
        authorizationUrl(redirectUri) {
          const u=new URL("https://example.test/authorize");
          u.searchParams.set("redirect_uri",redirectUri);
          u.searchParams.set("state","expected");
          return u.href;
        }
      });
      return {credentials:response,suggestedProfileName:"demo"};
    }
  },
  commands:[{
    path:"show",description:"Show result",examples:["agentio oauthdemo show"],
    async run(_,ctx){return ctx.credentials}
  }]
};
PLUGIN
r() { timeout 12 ./target/release/agentio "$@"; }
r vault init --no-migrate
r oauthdemo profile add --profile browser </dev/null
r oauthdemo show --profile browser --json > "$dir/response"
grep -q 'fixture+code' "$dir/response"
grep -q '/auth/return' "$dir/response"
grep -q 'expected' "$dir/response"
printf 'pasted-code\n' | r oauthdemo profile add --profile pasted --no-browser
r oauthdemo show --profile pasted --json | grep -q pasted-code
printf 'http://127.0.0.1:3000/auth/return?code=ok&state=expected&iss=fixture\n' | r oauthdemo profile add --profile address --no-browser
r oauthdemo show --profile address --json | grep -q fixture
if printf 'http://127.0.0.1:3000/auth/return?code=ok&state=bad\n' | r oauthdemo profile add --profile bad --no-browser 2>"$dir/bad"; then exit 1; fi
grep -q AUTH_FAILED "$dir/bad"
echo 'Plugin OAuth browser, pasted code, pasted redirect, issuer and state checks passed'
