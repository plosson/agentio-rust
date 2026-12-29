#!/bin/sh
# Docker orchestration only. A disposable volume is the only persistent input.
set -eu
image=${1:?daemon image required}
volume=$(docker volume create)
container=
cleanup() {
    if [ -n "$container" ]; then docker rm -f "$container" >/dev/null || true; fi
    docker volume rm "$volume" >/dev/null
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
phrase='disposable container import password'
seed() {
    docker run --rm --network none -e AGENTIO_PASSPHRASE="$phrase" "$image" sh -ec '
        test "$(id -u):$(id -g)" = 1001:1001
        test "$(agentio --version)" = "$(agentio-session --version)"
        agentio vault init --no-migrate >/dev/null
        agentio secrets profile add --profile demo >/dev/null
        agentio secrets set EXAMPLE original >/dev/null
        agentio vault export --all
    '
}
start() {
    container=$(docker run -d --network none --health-interval=1s --health-start-period=2s \
        -v "$volume:/data" -e AGENTIO_KEEPALIVE_HOURS=0 "$@" "$image")
    for i in $(seq 1 50); do
        case "$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}}' "$container")" in
            'running healthy') return ;;
            'running starting') sleep .2 ;;
            *) break ;;
        esac
    done
    docker logs "$container" >&2
    exit 1
}
stop() {
    docker stop -t 10 "$container" >/dev/null
    test "$(docker inspect -f '{{.State.ExitCode}}' "$container")" = 0
    docker rm "$container" >/dev/null
    container=
}
inside() { docker exec --user 1001:1001 "$container" "$@"; }
health() { inside curl -fsS http://127.0.0.1:7890/health | grep -q "\"locked\":$1"; }
if [ "${2:-}" = release ]; then
    if docker run --rm --network none -e AGENTIO_VERSION=0.0.0 "$image" true; then
        echo 'A missing release must stop startup' >&2
        exit 1
    else
        test "$?" = 22
    fi
fi
if [ -n "${3:-}" ]; then
    # The installer runs with an empty environment. The unprivileged hub
    # command must still receive the runtime registration after installation.
    docker run --rm --network none -e AGENTIO_VERSION="v$3" \
        -e AGENTIO_GOOGLE_CLIENT_ID=fixture-google -e AGENTIO_GOOGLE_CLIENT_SECRET=fixture-one \
        -e AGENTIO_GITHUB_CLIENT_ID=fixture-github -e AGENTIO_GITHUB_CLIENT_SECRET=fixture-two \
        -e AGENTIO_ATLASSIAN_CLIENT_ID=fixture-atlassian -e AGENTIO_ATLASSIAN_CLIENT_SECRET=fixture-three \
        "$image" sh -ec '
            test "$(id -u)" = 1001
            test "$(agentio --version)" = "$1"
            test "$(agentio-session --version)" = "$1"
            test "$AGENTIO_GOOGLE_CLIENT_ID:$AGENTIO_GOOGLE_CLIENT_SECRET" = fixture-google:fixture-one
            test "$AGENTIO_GITHUB_CLIENT_ID:$AGENTIO_GITHUB_CLIENT_SECRET" = fixture-github:fixture-two
            test "$AGENTIO_ATLASSIAN_CLIENT_ID:$AGENTIO_ATLASSIAN_CLIENT_SECRET" = fixture-atlassian:fixture-three
        ' sh "$3"
    echo "Pinned release installation isolated desktop registrations from the downloader"
fi
exported=$(seed)
start --env-file /dev/stdin -e AGENTIO_PASSPHRASE="$phrase" <<EOF
$exported
EOF
health false
inside sh -ec '
    file=/data/.config/agentio/vault.enc
    test "$(stat -c %u:%g:%a "$file")" = 1001:1001:600
    test ! -e /data/.config/agentio/vault.passphrase
    test "$(agentio secrets get EXAMPLE)" = original
    agentio secrets set EXAMPLE changed
'
stop
# Deliberately stale input must not overwrite edits made after first boot.
start -e AGENTIO_KEY=invalid -e AGENTIO_CONFIG=invalid -e AGENTIO_PASSPHRASE="$phrase"
health false
test "$(inside agentio secrets get EXAMPLE)" = changed
stop
start
health true
inside sh -ec 'test ! -e /data/.config/agentio/vault.passphrase'
stop
echo 'Daemon image passed first import, ownership, edits, locked restart, health and shutdown checks'
