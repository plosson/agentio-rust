#!/bin/sh
# Serve the locally built release to the installer, leaving health checks real.
set -eu
case "$*" in
    *http://127.0.0.1:*) exec /usr/bin/curl "$@" ;;
esac
test "$(id -u)" = 1001
test -z "${AGENTIO_KEY+x}${AGENTIO_CONFIG+x}${AGENTIO_PASSPHRASE+x}"
for provider in GOOGLE GITHUB ATLASSIAN; do
    for field in CLIENT_ID CLIENT_SECRET; do
        if printenv "AGENTIO_${provider}_$field" >/dev/null; then
            echo "Installer inherited $provider $field" >&2
            exit 1
        fi
    done
done
while [ "$1" != -o ]; do shift; done
case "$3" in
    "https://github.com/plosson/agentio-rust/releases/latest/download/$2") cp "/dist/$2" "$2" ;;
    "https://github.com/plosson/agentio-rust/releases/download/v0.0.0/$2") exit 22 ;;
    *)
        test -f /work/Cargo.toml
        version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' /work/Cargo.toml | head -1)
        test "$3" = "https://github.com/plosson/agentio-rust/releases/download/v$version/$2"
        cp "/dist/$2" "$2" ;;
esac
