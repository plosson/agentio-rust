#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" AGENTIO_PASSPHRASE='docker test fixture passphrase'
r() { ./target/release/agentio "$@"; }
compare() {
  r "$@" > "$HOME/r" 2>"$HOME/re"
  bun ../src/index.ts "$@" > "$HOME/b" 2>"$HOME/be" || { cat "$HOME/be"; exit 1; }
  diff -u "$HOME/b" "$HOME/r"
  diff -u "$HOME/be" "$HOME/re"
}
r vault init --no-migrate
bun tests/mock.ts > "$HOME/mock" &
mock=$!
trap 'kill "$mock" 2>/dev/null || true' EXIT
for i in $(seq 1 100); do [ -s "$HOME/mock" ] && break; sleep .1; done
base=$(cat "$HOME/mock")
r pagerio profile add --url "$base/p/abcdefghijklmnop"
compare pagerio send " Hello " --idempotency-key fixture --json
compare pagerio send Hello --idempotency-key fixture
printf '%s\ntest\nuser\n' "$base" | r discourse profile add
compare discourse categories
compare discourse list --category examples --page 2
compare discourse get 5
echo 'Discourse and Pagerio loopback checks passed'
mkdir "$HOME/bin"
cat > "$HOME/bin/codex" <<'STUB'
#!/bin/sh
set -eu
[ "$CODEX_API_KEY" = synthetic ]
[ -z "${AGENTIO_PASSPHRASE:-}${OPENAI_BASE_URL:-}${AGENTIO_HOME:-}" ]
[ "$(cat)" = "$(printf 'Prompt\n\nPiped')" ]
while [ "$1" != -o ]; do shift; done
[ "$2" = "$CODEX_HOME/answer.txt" ]
printf 'Fixture answer' > "$2"
echo '{"type":"turn.completed","usage":{"input_tokens":3}}'
STUB
chmod +x "$HOME/bin/codex"
r chatgpt profile add --api-key synthetic --model fixture
printf Piped | OPENAI_BASE_URL=https://example.invalid PATH="$HOME/bin:$PATH" r chatgpt ask Prompt --json > "$HOME/answer"
bun -e 'const r=await Bun.stdin.json(); if(r.answer!=="Fixture answer"||r.usage.input_tokens!==3||r.model!=="fixture")process.exit(1)' < "$HOME/answer"
echo 'Isolated Codex adapter checks passed'
r metube profile add --url "$base/media/" --username user --password test
compare metube list
compare status --json
compare metube list --json
compare metube status new
compare metube status sample --json
compare metube list --done --failed --json
mkdir "$HOME/files"
printf original > "$HOME/files/a b.txt"
if r metube fetch sample -o "$HOME/files/a b.txt"; then exit 1; fi
compare metube status sample
r metube fetch sample -o "$HOME/files"
[ "$(cat "$HOME/files/a b.txt")" = original ]
[ "$(cat "$HOME/files/a b (1).txt")" = 'synthetic file' ]
r metube get 'fixture:new' --no-wait --json | grep created
r metube delete new
r metube clear --done --failed
[ "$(r metube list --json)" = '[]' ]
echo 'MeTube queue, status, safe copy and removal checks passed'
r recommand profile add --url "$base" --api-key key_demo --api-secret secret_demo --profile fixture
compare recommand whoami --json
compare recommand companies list
compare recommand companies identifiers list c_1
compare recommand documents list --all --json
compare recommand documents next-number
compare recommand webhooks list
compare recommand peppol verify 0208:00001 --business-card --json
set -- recommand send invoice --number INV-100 --to 0208:00001 --buyer-name Example --buyer-street Road --buyer-city City --buyer-postal-code 1000 --buyer-country be --line 'name=Work, December,price=420.00,vat=21' --email-to fixture@example.com
compare "$@" --dry-run
if r "$@" 2>"$HOME/error"; then exit 1; fi
grep -q 'without --yes' "$HOME/error"
if r recommand documents delete d_1 2>"$HOME/error"; then exit 1; fi
grep -q 'without --yes' "$HOME/error"
compare "$@" --yes --json
r recommand profile update --profile fixture --read-only
if r "$@" --yes 2>"$HOME/error"; then exit 1; fi
grep -q PERMISSION_DENIED "$HOME/error"
compare "$@" --dry-run
echo 'Recommand document numbering, masking, live confirmation and read-only checks passed'
compare recommand profile list --strict
compare discourse profile list
compare profile reauth discourse
compare github profile list
compare gdrive profile list
echo 'Profile details, empty profile lists and reauth skip checks passed'
cat > "$HOME/bin/claude" <<'STUB'
#!/bin/sh
set -e
[ "$ANTHROPIC_API_KEY" = sk-ant-api-fixture ]
[ -z "$AGENTIO_HOME$AGENTIO_PASSPHRASE$ANTHROPIC_BASE_URL" ] 2>/dev/null || exit 1
[ "$(cat)" = "$(printf 'Prompt\n\nPiped')" ]
printf '%s\n' '{"result":"Answer","modelUsage":{"fixture":{}},"usage":{"input_tokens":3},"total_cost_usd":0.1,"duration_ms":42}'
STUB
chmod +x "$HOME/bin/claude"
r claude profile add --token sk-ant-api-fixture --model fixture
printf Piped | ANTHROPIC_BASE_URL=https://example.invalid PATH="$HOME/bin:$PATH" r claude ask Prompt --json > "$HOME/claude"
bun -e 'const r=await Bun.stdin.json(); if(r.answer!=="Answer"||r.usage.input_tokens!==3||r.model!=="fixture"||r.durationMs!==42)process.exit(1)' < "$HOME/claude"
echo 'Isolated Claude adapter checks passed'
