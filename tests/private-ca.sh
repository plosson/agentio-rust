#!/bin/sh
set -eu
test -f /.dockerenv
for flags in /sys/class/net/*/flags; do
    test "$flags" = /sys/class/net/lo/flags && continue
    test "$(( $(cat "$flags") & 1 ))" = 0
done
grep -Eq '^127\.0\.0\.1[[:space:]]+api\.spotify\.com$' /etc/hosts
grep -Eq '^127\.0\.0\.1[[:space:]]+wrong\.test$' /etc/hosts
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
export HOME="$dir" AGENTIO_HOME="$dir/config" AGENTIO_NO_AUTO_UPDATE=1
export NODE_EXTRA_CA_CERTS="$dir/ca.pem"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 1 \
    -subj /CN=fixture -keyout "$dir/ca.key" -out "$dir/ca.pem"
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
    -subj /CN=fixture -keyout "$dir/server.key" -out "$dir/leaf.csr"
echo 'subjectAltName=IP:127.0.0.1,DNS:api.spotify.com' > "$dir/server.ext"
openssl x509 -req -in "$dir/leaf.csr" -CA "$dir/ca.pem" -CAkey "$dir/ca.key" \
    -CAcreateserial -days 1 -extfile "$dir/server.ext" -out "$dir/server.pem"
export AGENTIO_PASSPHRASE="temporary private issuer fixture"
./target/release/agentio vault init --no-migrate
bun tests/private-ca.ts
bun tests/spotify-commands.ts --profiles --https
