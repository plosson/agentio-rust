#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/source" AGENTIO_PASSPHRASE='docker disposable terminal test'
r() { ./target/release/agentio "$@"; }
r vault init --no-migrate
r secrets profile add --profile first
r secrets set TOKEN keep --profile first
r secrets profile add --profile second
r secrets set TOKEN omit --profile second
script -qec './target/release/agentio status' /dev/null > "$HOME/progress"
grep -q '⠋ checking secrets first (1/2)' "$HOME/progress"
grep -q '⠋ checking secrets second (2/2)' "$HOME/progress"
for mode in --no-test --json; do
  script -qec "./target/release/agentio status $mode" /dev/null > "$HOME/quiet"
  if grep -q 'checking secrets' "$HOME/quiet"; then exit 1; fi
done
# Bun treats an empty required selection as a failed command.
select_profiles='./target/release/agentio vault export --file "$HOME/selection.enc"'
if bun tests/answer-terminal.ts "$select_profiles" 'What would you like to export?' 2 'Select profiles to export:' '' > "$HOME/empty"; then exit 1; fi
grep -Fq 'Error [INVALID_PARAMS]: At least one option must be selected' "$HOME/empty"
test ! -e "$HOME/selection.enc"
bun tests/answer-terminal.ts "$select_profiles" 'What would you like to export?' 2 'Select profiles to export:' ' ' > "$HOME/transcript"
grep -q 'Exported 1 profile' "$HOME/transcript"
printf '\n' | timeout 10 script -qec './target/release/agentio vault export --file "$HOME/all.enc"' /dev/null > "$HOME/all"
grep -q 'Exported 2 profiles' "$HOME/all"
key=$(tr -d '\r' < "$HOME/transcript" | sed -n 's/^AGENTIO_KEY=//p')
test "$(stat -c '%a' "$HOME/selection.enc")" = 600
printf 'n\n' | script -qec './target/release/agentio vault clear' /dev/null > "$HOME/decline"
grep -q Aborted "$HOME/decline"
test "$(r secrets get TOKEN --profile second)" = omit
export AGENTIO_HOME="$HOME/import"
bun ../src/index.ts vault import "$HOME/selection.enc" --key "$key"
test "$(r secrets get TOKEN)" = keep
if r secrets get TOKEN --profile second; then exit 1;fi
echo 'Interactive selection, cancellation, private file and Bun import checks passed'
