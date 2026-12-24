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
