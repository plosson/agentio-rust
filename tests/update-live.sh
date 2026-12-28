#!/bin/sh
# Optional public GitHub check. The disposable container owns both installs.
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in
    linux/amd64|linux/arm64) platform=$1 ;;
    *) echo "Usage: $0 linux/amd64|linux/arm64 FROM_VERSION TO_VERSION" >&2; exit 2 ;;
esac
from=${2:?previous release version without v}
to=${3:?latest release version without v}
. ./tests/images.sh
trap cleanup_test_images EXIT
trap 'exit 1' HUP INT TERM
build_test_image published --platform "$platform" --build-arg "VERSION=$from"
docker run --rm --platform "$platform" "$image_prefix:published" \
    timeout 900 sh -ec "$(cat tests/update-published.sh)" sh "$from" "$to"
