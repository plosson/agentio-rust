#!/bin/sh
# Optional public HTTPS check. Only the Docker container runs either CLI.
set -eu
cd "$(dirname "$0")/.."
. ./tests/images.sh
snapshots=false
if [ "${1:-}" = --snapshots ]; then snapshots=true; shift; fi
volume=
cleanup_rss() {
  if [ -n "$volume" ]; then docker volume rm "$volume" >/dev/null || echo "Could not remove $volume" >&2; fi
  cleanup_test_images
}
trap cleanup_rss EXIT
trap 'exit 1' HUP INT TERM
case "$#:${1:-}" in
  0:) target=cli-comparison; build_test_image "$target" ;;
  3:--release)
    case "$2" in linux/arm64|linux/amd64) ;; *) exit 2 ;; esac
    test -n "$3"
    target=published-rss
    build_test_image "$target" --platform "$2" --build-arg "VERSION=$3"
    set -- --platform "$2" ;;
  *) echo "Usage: $0 [--snapshots] [--release linux/arm64|linux/amd64 VERSION]" >&2; exit 2 ;;
esac
if "$snapshots"; then
  volume=$(docker volume create)
  docker run --rm -i "$@" -v "$volume:/feeds" -e RSS_STAGE=fetch "$image_prefix:$target" \
    timeout 150 bun - <tests/rss-snapshots.ts
  docker run --rm -i "$@" -v "$volume:/feeds:ro" --network none -e RSS_STAGE=replay "$image_prefix:$target" \
    timeout 600 bun - <tests/rss-snapshots.ts
  exit
fi
docker run --rm -i "$@" "$image_prefix:$target" timeout 150 sh -eu <<'CONTAINER'
export NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_PASSPHRASE='disposable public feed fixture'
work=$(mktemp -d)
feed=https://github.com/plosson/agentio-rust/releases.atom
rust() { HOME="$work/rust" AGENTIO_HOME="$work/rust/config" ./target/release/agentio "$@"; }
reference() { HOME="$work/bun" AGENTIO_HOME="$work/bun/config" bun ../src/index.ts "$@"; }
rust vault init --no-migrate >/dev/null
reference vault init --no-migrate >/dev/null
echo "Testing agentio $(rust --version) on $(uname -m)"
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
latest=$(sed -n 's/^    Link: //p' "$work/rust.out")
compare articles "$feed" --limit 2
sed -n 's/^    Link: //p' "$work/rust.out" >"$work/links"
test "$(wc -l <"$work/links")" -eq 2
test "$(head -1 "$work/links")" = "$latest"
test "$(tail -1 "$work/links")" != "$latest"
while IFS= read -r link; do
  case "$link" in
    https://github.com/plosson/agentio-rust/releases/tag/*) ;;
    *) echo "Missing release link" >&2; exit 1 ;;
  esac
  compare get "$feed" "$link" </dev/null
  grep -Fx "Link: $link" "$work/rust.out"
  grep -q '^---$' "$work/rust.out"
  if grep -qx 'No content available' "$work/rust.out"; then exit 1; fi
done <"$work/links"
echo 'Live GitHub Atom feed metadata, two newest articles and full content matched Bun'
CONTAINER
