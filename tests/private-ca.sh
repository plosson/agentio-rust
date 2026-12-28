#!/bin/sh
set -eu
test -f /.dockerenv
for flags in /sys/class/net/*/flags; do
    test "$flags" = /sys/class/net/lo/flags && continue
    test "$(( $(cat "$flags") & 1 ))" = 0
done
hosts="api.spotify.com accounts.spotify.com"
if [ "${1:-}" = provider ]; then
    hosts=$(sh tests/provider-hosts.sh "$2")
elif [ "${1:-}" = slack ]; then
    hosts="slack.com files.slack.com hooks.slack.com cdn.example.test"
elif [ "${1:-}" = dropbox ]; then
    hosts="api.dropboxapi.com content.dropboxapi.com"
elif [ "$#" -gt 0 ]; then
    hosts=
    for service in www chat people gmail tasks docs sheets slides script; do
        hosts="$hosts $service.googleapis.com"
    done
else
    grep -Eq '^127\.0\.0\.1[[:space:]]+wrong\.test$' /etc/hosts
fi
san=IP:127.0.0.1
for host in $hosts; do
    awk -v h="$host" '$1=="127.0.0.1" && $2==h { found=1 } END { exit !found }' /etc/hosts
    san="$san,DNS:$host"
done
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
export HOME="$dir" AGENTIO_HOME="$dir/config" AGENTIO_NO_AUTO_UPDATE=1
export NODE_EXTRA_CA_CERTS="$dir/ca.pem"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 1 \
    -subj /CN=fixture -keyout "$dir/ca.key" -out "$dir/ca.pem"
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
    -subj /CN=fixture -keyout "$dir/server.key" -out "$dir/leaf.csr"
echo "subjectAltName=$san" > "$dir/server.ext"
openssl x509 -req -in "$dir/leaf.csr" -CA "$dir/ca.pem" -CAkey "$dir/ca.key" \
    -CAcreateserial -days 1 -extfile "$dir/server.ext" -out "$dir/server.pem"
if [ "${1:-}" = provider ]; then
    bun "tests/$2.ts" --https
    if [ "$2" = google-dashboard ]; then
        bun tests/google-renewal.ts --https
        bun tests/google-bulk-renewal.ts --https
        bun tests/google-hub-renewal.ts --https
    fi
    if [ "$2" = account-oauth ]; then bun tests/account-bulk-renewal.ts --https; fi
    if [ "$2" = atlassian-auth ]; then bun tests/atlassian-bulk-renewal.ts --https; fi
    if [ "$2" = provider-keepalive ]; then bun tests/provider-rotation.ts --https; fi
    if [ "$2" = falco-auth ]; then bun tests/falco-renewal.ts --https; fi
    if [ "$2" = github-signin ]; then bun tests/github-bulk-renewal.ts --https; fi
    exit
elif [ "${1:-}" = slack ]; then
    bun tests/slack-signin.ts --https
    bun tests/slack.ts --hubs --https
    exit
elif [ "${1:-}" = dropbox ]; then
    bun tests/dropbox-signin.ts --https
    bun tests/dropbox-transfers.ts --https
    bun tests/dropbox-bulk-renewal.ts --https
    exit
fi
if [ "$#" -gt 0 ]; then
    # Chromium runs as root only inside this offline disposable container.
    test ! -e /usr/bin/google-chrome
    printf '%s\n' '#!/bin/sh' 'exec /usr/bin/chromium --no-sandbox --user-data-dir="$HOME/chrome" "$@"' > /usr/bin/google-chrome
    chmod 755 /usr/bin/google-chrome
    for suite in "$@"; do bun "tests/$suite.ts" --https; done
    exit
fi
export AGENTIO_PASSPHRASE="temporary private issuer fixture"
./target/release/agentio vault init --no-migrate
bun tests/private-ca.ts
bun tests/spotify-commands.ts --profiles --https
bun tests/spotify-dashboard.ts --https
bun tests/spotify-hub.ts --https
bun tests/spotify-auth.ts --https
bun tests/spotify-bulk-renewal.ts --https
bun tests/spotify-playback.ts --https
