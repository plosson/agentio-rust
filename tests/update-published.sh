#!/bin/sh
# Invoked by update-live.sh inside the published Docker stage.
set -eu
test -f /.dockerenv
from=$1
to=$2
unset GH_TOKEN GITHUB_TOKEN CI NODE_ENV AGENTIO_AUTO_UPDATED AGENTIO_TOKEN
export HOME="$(mktemp -d)" AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" AGENTIO_PASSPHRASE="temporary upgrade fixture"
cd "$HOME"
test "$(/release/agentio --version)" = "$from"
test "$(/release/agentio-session --version)" = "$from"
check_version() {
    report=$("$1" update --check --json)
    echo "$report"
    test "$report" = "{\"v\":1,\"event\":\"version\",\"current\":\"$2\",\"latest\":\"$to\",\"updateAvailable\":$3}"
}
check_version /release/agentio "$from" true
# Independently verify the latest pair with the installer's SHA-256 manifest.
AGENTIO_INSTALL_DIR="$HOME/latest" sh /install.sh
test "$(latest/agentio --version)" = "$to"
test "$(latest/agentio-session --version)" = "$to"
/release/agentio vault init --no-migrate
/release/agentio secrets profile add --profile demo
printf 'local value\n' | /release/agentio secrets set EXAMPLE
vault=$(cat "$AGENTIO_HOME/vault.path")
before=$(sha256sum "$vault")
state=$AGENTIO_HOME/update-check.json
test ! -e "$state"
for mode in automatic manual; do
    mkdir "$mode"
    cp /release/agentio /release/agentio-session "$mode/"
    if [ "$mode" = automatic ]; then
        # The relaunched command must retain its arguments and run the new CLI.
        env -u AGENTIO_NO_AUTO_UPDATE "$mode/agentio" docs --service gmail >docs.md
        test "$(head -1 docs.md)" = "# agentio CLI v$to"
        test -s "$state"
        test ! -e "$AGENTIO_HOME/update.lock"
    else
        "$mode/agentio" update --yes
    fi
    for name in agentio agentio-session; do
        test "$(sha256sum "$mode/$name" | cut -d' ' -f1)" = "$(sha256sum "latest/$name" | cut -d' ' -f1)"
        test "$("$mode/$name" --version)" = "$to"
    done
    test "$(sha256sum "$vault")" = "$before"
    test "$("$mode/agentio" secrets get EXAMPLE --profile demo)" = "local value"
    check_version "$mode/agentio" "$to" false
    (cd "$mode"
     { printf '{"key":"%064d","offline":true}\n' 1; echo '{"op":"contacts"}'; } |
        timeout 20 ./agentio-session >out
     grep -Fq '"result":[]' out)
    echo "Verified $mode update $from to $to on $(uname -m), including vault and offline worker"
done
