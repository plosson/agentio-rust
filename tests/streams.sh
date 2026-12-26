#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" AGENTIO_PASSPHRASE='docker streams fixture'
unset AGENTIO_TOKEN NO_COLOR
rust=./target/release/agentio
reference='bun ../src/index.ts'
"$rust" vault init --no-migrate >/dev/null
"$rust" secrets profile add >/dev/null
# Read and write multiple pipe buffers, including a final CRLF.
head -c 262144 /dev/zero | tr '\000' x >"$HOME/value"
for cli in "$reference" "$rust"; do
  { cat "$HOME/value"; printf '\r\n'; } | $cli secrets set BIG >/dev/null
  $cli secrets get BIG | cat >"$HOME/result"
  cmp "$HOME/value" "$HOME/result"
done

# Capture the producer's status independently of the reader. A short
# delay lets head close its end before either CLI begins writing.
closed() {
  cli=$1
  shift
  ( set +e; sleep 0.05; $cli "$@" 2>"$HOME/err"; echo $? >"$HOME/code" ) | head -c0
  if grep -q 'panicked\|xxxxxxxx' "$HOME/err"; then exit 1; fi
  if grep -q EPIPE "$HOME/err"; then echo EPIPE; fi
  cat "$HOME/code"
}
compare_pipe() {
  closed "$reference" "$@" >"$HOME/b"
  closed "$rust" "$@" >"$HOME/r"
  diff -u "$HOME/b" "$HOME/r"
}
compare_pipe --help
compare_pipe --version
compare_pipe gmail list --help
compare_pipe docs --format json
compare_pipe vault status --json
compare_pipe secrets get BIG
compare_pipe secrets list --reveal
compare_pipe secrets list --json

# Keep stdout separate so only stderr is attached to the terminal.
terminal() {
  status=0
  script -qec "$1 $2 </dev/null >/dev/null" /dev/null || status=$?
  echo "exit $status"
}
for color in unset empty disabled; do
  case $color in
    unset) unset NO_COLOR ;;
    empty) export NO_COLOR='' ;;
    disabled) export NO_COLOR=1 ;;
  esac
  for cmd in 'secrets get UNKNOWN' 'secrets get' 'jev yesno Q' 'jev yesno' 'secrets set BIG value'; do
    terminal "$reference" "$cmd" >"$HOME/b"
    terminal "$rust" "$cmd" >"$HOME/r"
    diff -u "$HOME/b" "$HOME/r"
  done
done
echo 'Large stdin and stdout, closed pipes, terminal diagnostics and NO_COLOR matched Bun'
