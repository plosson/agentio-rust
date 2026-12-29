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
elif [ "${1:-}" = --daemon ]; then
    target=packaged-daemon
    shift
elif [ "${1:-}" = --desktop ]; then
    target=packaged-desktop
    shift
elif [ "${1:-}" = --management ]; then
    target=packaged-management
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
if [ "$target" = packaged-daemon ]; then
    version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
    test -n "$version"
    DOCKER_DEFAULT_PLATFORM="$platform" sh tests/daemon-image.sh "$image_prefix:$target" release "$version"
elif [ "$target" = packaged-desktop ]; then
    docker run --network none --platform "$platform" --rm "$image_prefix:$target" sh /work/desktop-oauth.sh plain
    set -- --network none --platform "$platform" --rm
    hosts=$(sh tests/provider-hosts.sh desktop-signin)
    for host in $hosts; do set -- "$@" --add-host "$host:127.0.0.1"; done
    docker run "$@" "$image_prefix:$target"
elif [ "$target" = packaged-providers ]; then
    volume=$(docker volume create)
    trap 'docker volume rm "$volume" >/dev/null; cleanup_test_images' EXIT
    DOCKER_DEFAULT_PLATFORM="$platform" sh tests/provider-run.sh "$image_prefix:$target" \
        --coverage-volume "$volume" \
        google spotify slack dropbox revolut-cli falco-cli falco-peppol atlassian-auth \
        artifact-cli higgsfield jev github-vault picsi
    docker run --network none --platform "$platform" --rm \
        --mount "type=volume,source=$volume,target=/tmp/coverage,readonly" \
        -e PACKAGED_COVERAGE=/tmp/coverage/providers -e PACKAGED_PROVIDERS=1 \
        "$image_prefix:$target" bun tests/packaged-coverage.ts
else
    docker run --network none --platform "$platform" --rm "$image_prefix:$target"
fi
