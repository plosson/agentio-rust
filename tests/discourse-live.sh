#!/bin/sh
# Only the anonymous downloader has access to the public forum.
set -eu
cd "$(dirname "$0")/.."
. ./tests/images.sh
volume=
cleanup_forum() {
  if [ -n "$volume" ]; then docker volume rm "$volume" >/dev/null || echo "Could not remove $volume" >&2; fi
  cleanup_test_images
}
trap cleanup_forum EXIT
trap 'exit 1' HUP INT TERM
build_test_image cli-comparison
volume=$(docker volume create)
docker run --rm -i -v "$volume:/forum" -e FORUM_STAGE=fetch "$image_prefix:cli-comparison" \
  timeout 150 bun - <tests/discourse-snapshots.ts
docker run --rm -i --network none -v "$volume:/forum:ro" -e FORUM_STAGE=replay "$image_prefix:cli-comparison" \
  timeout 120 bun - <tests/discourse-snapshots.ts
