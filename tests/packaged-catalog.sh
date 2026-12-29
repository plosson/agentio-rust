#!/bin/sh
# Check exported packages without running the host CLI or mounting its home.
set -eu
cd "$(dirname "$0")/.."
platform=${1:?supply linux/amd64 or linux/arm64}
packages=${2:?supply the directory exported by the release build}
case "$platform" in linux/amd64|linux/arm64) ;; *) exit 2 ;; esac
shift 2
target=packaged-catalog
if [ "${1:-}" = --profiles ]; then
    target=packaged-profiles
    shift
elif [ "${1:-}" = --services ]; then
    target=packaged-services
    shift
elif [ "${1:-}" = --providers ]; then
    target=packaged-providers
    shift
fi
. ./tests/images.sh
trap cleanup_test_images EXIT
trap 'exit 1' HUP INT TERM
build_test_image "$target" --platform "$platform" --build-context packages="$packages" "$@"
if [ "$target" = packaged-providers ]; then
    DOCKER_DEFAULT_PLATFORM="$platform" sh tests/provider-run.sh "$image_prefix:$target" \
        google spotify slack dropbox revolut-cli falco-cli falco-peppol atlassian-auth \
        artifact-cli higgsfield jev github-vault picsi
else
    docker run --network none --platform "$platform" --rm "$image_prefix:$target"
fi
