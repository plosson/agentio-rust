#!/bin/sh
# Optional public HTTPS check. Only the Docker container runs either CLI.
set -eu
cd "$(dirname "$0")/.."
. ./tests/images.sh
trap cleanup_test_images EXIT
trap 'exit 1' HUP INT TERM
build_test_image dev
docker run --rm -i "$image_prefix:dev" timeout 150 sh -eu <<'CONTAINER'
export NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_PASSPHRASE='disposable public feed fixture'
work=$(mktemp -d)
feed=https://github.com/plosson/agentio-rust/releases.atom
rust() { HOME="$work/rust" AGENTIO_HOME="$work/rust/config" ./target/release/agentio "$@"; }
reference() { HOME="$work/bun" AGENTIO_HOME="$work/bun/config" bun ../src/index.ts "$@"; }
rust vault init --no-migrate >/dev/null
reference vault init --no-migrate >/dev/null
compare() {
  reference rss "$@" >"$work/reference" 2>"$work/reference.err" || { cat "$work/reference.err"; exit 1; }
  rust rss "$@" >"$work/rust.out" 2>"$work/rust.err" || { cat "$work/rust.err"; exit 1; }
  diff -u "$work/reference.err" "$work/rust.err"
  diff -u "$work/reference" "$work/rust.out"
}
compare info "${feed%.atom}"
grep -Fx "Feed URL: $feed" "$work/rust.out"
grep -E '^Articles: [1-9][0-9]*$' "$work/rust.out"
compare articles "$feed" --limit 1
link=$(sed -n 's/^    Link: //p' "$work/rust.out")
case "$link" in
  https://github.com/plosson/agentio-rust/releases/tag/*) ;;
  *) echo "Missing release link" >&2; exit 1 ;;
esac
compare get "$feed" "$link"
grep -Fx "Link: $link" "$work/rust.out"
grep -q '^---$' "$work/rust.out"
if grep -qx 'No content available' "$work/rust.out"; then exit 1; fi
echo 'Live GitHub Atom feed metadata, latest article and full content matched Bun'
CONTAINER
