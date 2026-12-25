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
AGENTIO_RELEASE_BUILD=1 cargo build --release --locked --target-dir target
mkdir -p dist
stage=$(mktemp -d dist/.package.XXXXXXXX)
trap 'rm -rf "$stage"' EXIT
cli="agentio-$platform"
worker="agentio-session-$platform"
manifest="SHA256SUMS-$platform"
install -m 755 target/release/agentio "$stage/$cli"
install -m 755 session/target/release/agentio-session "$stage/$worker"
(
  cd "$stage"
  if command -v sha256sum >/dev/null; then
    sha256sum "$cli" "$worker"
  else
    shasum -a 256 "$cli" "$worker"
  fi
) > "$stage/$manifest"
mv "$stage/$cli" "$stage/$worker" "$stage/$manifest" dist/
printf 'Packaged agentio %s for %s in dist/\n' "$cli_version" "$platform"
