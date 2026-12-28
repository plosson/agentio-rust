#!/bin/sh
# Serve the locally built release to the installer, leaving health checks real.
set -eu
case "$*" in
    *http://127.0.0.1:*) exec /usr/bin/curl "$@" ;;
esac
test "$(id -u)" = 1001
test -z "${AGENTIO_KEY+x}${AGENTIO_CONFIG+x}${AGENTIO_PASSPHRASE+x}"
while [ "$1" != -o ]; do shift; done
case "$3" in
    "https://github.com/plosson/agentio-rust/releases/latest/download/$2") cp "/dist/$2" "$2" ;;
    "https://github.com/plosson/agentio-rust/releases/download/v0.0.0/$2") exit 22 ;;
    *) exit 1 ;;
esac
