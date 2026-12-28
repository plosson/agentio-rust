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
mkdir "$stage/previous" "$stage/current"
git archive "$previous" Cargo.toml Cargo.lock catalog.json src vendor >"$stage/source.tar"
tar -xf "$stage/source.tar" -C "$stage/previous"
cp Cargo.toml scripts/install.sh tests/upgrade.ts "$stage/current/"
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$stage/previous/Cargo.toml" | head -1)
test -n "$version"
tag="$image_prefix:upgrade"
if docker image inspect "$tag" >/dev/null 2>&1; then exit 1; fi
test_images="$tag"
docker build --platform "$platform" --build-arg VERSION="$version" \
    --build-context current="$stage/current" --build-context packages="$packages" \
    -t "$tag" -f - "$stage/previous" <<'EOF'
FROM rust:1-slim-bookworm AS compile
WORKDIR /tmp/previous
COPY . .
RUN cargo test --release --no-run --locked --message-format=json >/tmp/artifacts && cp "$(sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' /tmp/artifacts)" /previous-test
FROM debian:trixie-slim AS published
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
COPY --from=current /install.sh /install.sh
ARG VERSION
RUN AGENTIO_INSTALL_DIR=/release AGENTIO_INSTALL_VERSION="$VERSION" sh /install.sh
FROM oven/bun:1 AS bun
FROM debian:trixie-slim
COPY --from=bun /usr/local/bin/bun /usr/local/bin/bun
COPY --from=compile /previous-test /previous-test
COPY Cargo.toml /tmp/previous/Cargo.toml
COPY --from=published /release /release
COPY --from=current /Cargo.toml /upgrade.ts /work/
COPY --from=packages / /dist/
ENV RUST_TEST_BIN=/previous-test PREVIOUS_RELEASE=/release
WORKDIR /work
CMD ["bun", "upgrade.ts"]
EOF
docker run --network none --platform "$platform" --rm "$tag"
