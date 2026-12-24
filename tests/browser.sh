#!/bin/sh
set -eu
test -f /.dockerenv
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
printf '%s\n' '#!/bin/sh' 'exec bun tests/browser.ts "$1"' > "$dir/xdg-open"
chmod +x "$dir/xdg-open"
PATH="$dir:$PATH" AGENTIO_TOKEN=synthetic timeout 30 cargo test --release --offline --locked oauth::compare_browser -- --ignored
