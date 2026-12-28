#!/bin/sh
# Install both programs together without requiring root or opening a vault.
set -eu

fail() {
    echo "agentio installer: $*" >&2
    exit 1
}

download() {
    curl -q --proto '=https' -fsSL --retry 2 --connect-timeout 15 --max-time 180 -o "$1" "$base/$1"
}

# Match the updater's startup checks without exposing the caller's environment.
probe_version() {
    timeout -k 1 5 env -i HOME="$stage" AGENTIO_HOME="$stage/config" \
        AGENTIO_NO_AUTO_UPDATE=1 AGENTIO_SAFE_MODE=1 "./$1" --version </dev/null ||
        fail "Version check failed for $1. Check glibc and OpenSSL 3 compatibility or build from source at https://github.com/plosson/agentio-rust#source-installation"
}

verify() {
    # Only check the named binary. The manifest also lists a tar archive.
    digest=$(awk -v file="$1" 'NF == 2 && $2 == file { print $1 }' "$manifest")
    case "$digest" in
        *[!0-9a-fA-F]*) fail "Invalid checksum for $1" ;;
    esac
    [ "${#digest}" = 64 ] || fail "Missing or invalid checksum for $1"
    printf '%s  %s\n' "$digest" "$1" | sha256sum -c - >&2 || fail "Checksum mismatch for $1"
}

cleanup() {
    # If publishing the CLI failed, remove only our own worker link.
    if [ ! "$cli" -ef "$bin/agentio" ] && [ "$worker" -ef "$bin/agentio-session" ]; then
        rm -f "$bin/agentio-session"
    fi
    rm -rf "$stage"
}

install_agentio() {
    case "$(uname -s)" in
        Darwin)
            command -v cargo >/dev/null || fail "macOS requires Rust and Cargo"
            cargo install --locked --git https://github.com/plosson/agentio-rust.git agentio agentio-session
            return ;;
        Linux) ;;
        *) fail "Supported systems are Linux and macOS" ;;
    esac
    case "$(uname -m)" in
        x86_64|amd64) arch=x64 ;;
        aarch64|arm64) arch=arm64 ;;
        *) fail "Linux releases support x64 and ARM64" ;;
    esac
    for tool in curl sha256sum awk timeout env; do
        command -v "$tool" >/dev/null || fail "Missing $tool"
    done
    bin=${AGENTIO_INSTALL_DIR:-"$HOME/.local/bin"}
    case "$bin" in /*) ;; *) fail "Use an absolute installation directory" ;; esac
    for name in agentio agentio-session; do
        if [ -e "$bin/$name" ] || [ -L "$bin/$name" ]; then
            fail "$bin/$name already exists. Use agentio update or choose another AGENTIO_INSTALL_DIR."
        fi
    done
    version_pin=${AGENTIO_INSTALL_VERSION:-}
    version_pin=${version_pin#v}
    base=https://github.com/plosson/agentio-rust/releases
    if [ -n "${AGENTIO_INSTALL_VERSION:-}" ]; then
        case "$version_pin" in
            ''|*[!0-9.]*|.*|*.|*..*) fail "Invalid release version" ;;
        esac
        base=$base/download/v$version_pin
    else
        base=$base/latest/download
    fi
    manifest=SHA256SUMS-linux-$arch
    cli=agentio-linux-$arch
    worker=agentio-session-linux-$arch
    mkdir -p "$bin"
    stage=$(mktemp -d "$bin/.agentio-install.XXXXXXXX")
    cd "$stage"
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    download "$manifest"
    for file in "$cli" "$worker"; do
        download "$file"
        verify "$file"
        chmod 755 "$file"
    done
    version=$(probe_version "$cli")
    worker_version=$(probe_version "$worker")
    [ -n "$version" ] && [ "$version" = "$worker_version" ] || fail "Release versions differ"
    [ -z "$version_pin" ] || [ "$version" = "$version_pin" ] || fail "Unexpected release version"
    ln -T "$worker" "$bin/agentio-session"
    ln -T "$cli" "$bin/agentio"
    echo "Installed agentio $version and agentio-session in $bin"
    case ":$PATH:" in
        *":$bin:"*) ;;
        *) echo "Add $bin to PATH before running agentio." ;;
    esac
}

# A truncated download must never run a partial installation.
install_agentio
