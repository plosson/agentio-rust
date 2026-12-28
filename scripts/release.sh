#!/bin/sh
# Build the CLI and the session worker with their independent lockfiles.
set -eu
cd "$(dirname "$0")/.."
case "$(uname -s)" in
  Darwin) os=darwin ;;
  Linux) os=linux ;;
  *) echo "Unsupported release OS" >&2; exit 1 ;;
esac
case "$(uname -m)" in
  aarch64|arm64) arch=arm64 ;;
  x86_64) arch=x64 ;;
  *) echo "Unsupported release architecture" >&2; exit 1 ;;
esac
platform="$os-$arch"
version() {
  sed -n 's/^version = "\([^"]*\)"/\1/p' "$1" | head -1
}
cli_version=$(version Cargo.toml)
if [ -z "$cli_version" ] || [ "$cli_version" != "$(version session/Cargo.toml)" ]; then
  echo "CLI and session worker versions must match" >&2
  exit 1
fi

# Docker builds the worker in a separate stage with OpenSSL headers.
case "${1:-}" in
  '') cargo build --manifest-path session/Cargo.toml --release --locked --target-dir session/target ;;
  --worker-built) test -x session/target/release/agentio-session ;;
  *) echo "Usage: $0 [--worker-built]" >&2; exit 1 ;;
esac
AGENTIO_RELEASE_BUILD=1 sh scripts/build-cli.sh
mkdir -p dist
stage=$(mktemp -d dist/.package.XXXXXXXX)
trap 'rm -rf "$stage"' EXIT
cli="agentio-$platform"
worker="agentio-session-$platform"
manifest="SHA256SUMS-$platform"
bundle="agentio-$cli_version-$platform"
archive="agentio-$platform.tar.gz"
install -m 755 target/release/agentio "$stage/$cli"
install -m 755 session/target/release/agentio-session "$stage/$worker"
# Check the actual files as well as Cargo.toml. In particular a cached
# worker can be left over from an older checkout with a different version.
for binary in "$cli" "$worker"; do
  if [ "$(HOME="$PWD/$stage" AGENTIO_HOME="$PWD/$stage/config" AGENTIO_SAFE_MODE=1 AGENTIO_NO_AUTO_UPDATE=1 "$stage/$binary" --version </dev/null)" != "$cli_version" ]; then
    echo "$binary does not report version $cli_version" >&2
    exit 1
  fi
done
(
  cd "$stage"
  # The updater fetches individual assets. A fresh install needs both
  # executables with their runtime names in the same directory.
  mkdir -m 755 "$bundle"
  ln "$cli" "$bundle/agentio"
  ln "$worker" "$bundle/agentio-session"
  install -m 644 ../../LICENSE "$bundle/LICENSE"
  install -m 644 ../../vendor/agentio-collation/LICENSE-UNICODE "$bundle/LICENSE-UNICODE"
  COPYFILE_DISABLE=1 tar -czf "$archive" "$bundle"
  if command -v sha256sum >/dev/null; then
    sha256sum "$cli" "$worker" "$archive"
  else
    shasum -a 256 "$cli" "$worker" "$archive"
  fi
) > "$stage/$manifest"
mv "$stage/$cli" "$stage/$worker" "$stage/$archive" "$stage/$manifest" dist/
printf 'Packaged agentio %s for %s in dist/\n' "$cli_version" "$platform"
