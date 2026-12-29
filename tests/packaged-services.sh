#!/bin/sh
set -eu
test -f /.dockerenv
PACKAGED_COVERAGE=$(mktemp)
export PACKAGED_COVERAGE
trap 'rm -f "$PACKAGED_COVERAGE"' EXIT
sh tests/chatgpt.sh --preload ./tests/packaged-coverage.ts
for suite in claude discourse elastic kite-cli kite-input kite-service memory metube \
    notes pagerio recommand rss secrets secrets-exec sql whatsapp-cli whatsapp-cancel; do
    echo "Comparing $suite"
    bun --preload ./tests/packaged-coverage.ts "tests/$suite.ts"
done
bun tests/packaged-coverage.ts
