#!/bin/sh
# Rehearse a release with a published pair and an exported candidate.
# Only the image build needs network access. No host paths are mounted.
set -eu
cd "$(dirname "$0")/.."
platform=${1:?supply linux/amd64 or linux/arm64}
packages=${2:?supply the directory exported by the release build}
previous=${3:?supply the prior release commit}
case "$platform" in linux/amd64|linux/arm64) ;; *) exit 2 ;; esac
. ./tests/images.sh
stage=$(mktemp -d)
trap 'rm -rf "$stage"; cleanup_test_images' EXIT
trap 'exit 1' HUP INT TERM
mkdir "$stage/previous"
git archive "$previous" Cargo.toml Cargo.lock catalog.json src vendor >"$stage/source.tar"
tar -xf "$stage/source.tar" -C "$stage/previous"
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$stage/previous/Cargo.toml" | head -1)
test -n "$version"
build_test_image packaged-install --platform "$platform" --build-context packages="$packages"
docker run --network none --platform "$platform" --rm "$image_prefix:packaged-install"
drop_test_image packaged-install

tag="$image_prefix:upgrade"
if docker image inspect "$tag" >/dev/null 2>&1; then exit 1; fi
test_images="$tag"
docker build --platform "$platform" --build-arg VERSION="$version" \
    --build-context previous-source="$stage/previous" --build-context packages="$packages" \
    --target packaged-upgrade -t "$tag" .
docker run --network none --platform "$platform" --rm "$tag"
drop_test_image upgrade

build_test_image packaged-signin --platform "$platform" --build-context packages="$packages"
docker run --network none --platform "$platform" --rm --add-host github.com:127.0.0.1 \
    --add-host api.github.com:127.0.0.1 "$image_prefix:packaged-signin"
