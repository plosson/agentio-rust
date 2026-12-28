#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

# Only explicit, redistributable client registrations belong in an executable.
# Read data files without sourcing them or passing their contents as arguments.
if [ -n "${AGENTIO_DESKTOP_CLIENTS:-}" ]; then
  if [ ! -d "$AGENTIO_DESKTOP_CLIENTS" ]; then
    echo "Desktop OAuth registration directory not found" >&2
    exit 1
  fi
  for provider in GOOGLE GITHUB ATLASSIAN; do
    id="$AGENTIO_DESKTOP_CLIENTS/${provider}_CLIENT_ID"
    secret="$AGENTIO_DESKTOP_CLIENTS/${provider}_CLIENT_SECRET"
    if [ -e "$id" ] || [ -e "$secret" ]; then
      if [ ! -f "$id" ] || [ ! -f "$secret" ]; then
        echo "Incomplete desktop OAuth registration for $provider" >&2
        exit 1
      fi
      client_id=$(cat "$id")
      client_secret=$(cat "$secret")
      if [ -z "$client_id" ] || [ -z "$client_secret" ]; then
        echo "Empty desktop OAuth registration for $provider" >&2
        exit 1
      fi
      export "AGENTIO_BUNDLE_${provider}_CLIENT_ID=$client_id"
      export "AGENTIO_BUNDLE_${provider}_CLIENT_SECRET=$client_secret"
    fi
  done
fi
exec cargo build --release --locked --target-dir target
