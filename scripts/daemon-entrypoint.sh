#!/bin/sh
set -eu
umask 077

# A fresh Docker volume may be root-owned. Only change the mount point.
if [ "$(/usr/bin/id -u)" = 0 ]; then
    /usr/bin/chown agentio:agentio /data
    exec /usr/bin/setpriv --reuid=agentio --regid=agentio --init-groups "$0" "$@"
fi

installer=/usr/local/lib/agentio-install.sh
if [ -f "$installer" ]; then
    bin=/home/agentio/bin
    stage=$(mktemp -d "$bin/.boot.XXXXXXXX")
    trap 'rm -rf "$stage"' EXIT
    trap 'exit 1' HUP INT TERM
    # Keep vault settings out of the installer and its subprocesses.
    env -i HOME=/home/agentio PATH="$PATH" AGENTIO_INSTALL_DIR="$stage" \
        AGENTIO_INSTALL_VERSION="${AGENTIO_VERSION:-}" sh "$installer" >/dev/null
    mv -fT "$stage/agentio-session" "$bin/agentio-session"
    mv -fT "$stage/agentio" "$bin/agentio"
    rmdir "$stage"
    trap - EXIT HUP INT TERM
fi

if [ -n "${AGENTIO_KEY:-}" ] && [ -n "${AGENTIO_CONFIG:-}" ]; then
    pointer="${AGENTIO_HOME:-$HOME/.config/agentio}/vault.path"
    if [ -e "$pointer" ] || [ -L "$pointer" ]; then
        echo "Vault already present, skipping import" >&2
    else
        # A normal CLI import remembers its password. Keep that file off
        # the persistent volume so a later boot can start locked.
        scratch=$(mktemp -d /dev/shm/agentio-import.XXXXXXXX)
        trap 'rm -rf "$scratch"' EXIT
        trap 'exit 1' HUP INT TERM
        AGENTIO_PASSPHRASE_STORE="memory:$scratch/store" agentio vault import >&2
        rm -rf "$scratch"
        trap - EXIT HUP INT TERM
    fi
fi
unset AGENTIO_KEY AGENTIO_CONFIG
exec "$@"
