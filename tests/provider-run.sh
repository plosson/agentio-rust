#!/bin/sh
# One isolated loopback provider per container, for source and exported CLIs.
set -eu
image=${1:?supply test image}
shift
coverage_volume=
if [ "${1:-}" = --coverage-volume ]; then
    coverage_volume=${2:?supply coverage volume}
    shift 2
fi
run_provider() {
    suite=$1
    set -- --network none --rm -w /work/rust
    if [ -n "${coverage_volume:-}" ]; then
        set -- "$@" --mount "type=volume,source=$coverage_volume,target=/tmp/coverage" \
            -e PACKAGED_COVERAGE=/tmp/coverage/providers -e PACKAGED_PROVIDERS=1
    fi
    case "$suite" in
      google)
        for host in www chat people gmail tasks docs sheets slides script; do
            set -- "$@" --add-host "$host.googleapis.com:127.0.0.1"
        done
        docker run "$@" "$image" sh tests/private-ca.sh \
            google-organizer google-editors drive-profiles chat-profiles gmail-profiles
        ;;
      spotify)
        docker run "$@" --add-host api.spotify.com:127.0.0.1 --add-host accounts.spotify.com:127.0.0.1 \
            --add-host wrong.test:127.0.0.1 "$image" sh tests/private-ca.sh
        ;;
      slack)
        docker run "$@" --add-host slack.com:127.0.0.1 --add-host files.slack.com:127.0.0.1 \
            --add-host hooks.slack.com:127.0.0.1 --add-host cdn.example.test:127.0.0.1 \
            "$image" sh tests/private-ca.sh slack
        ;;
      dropbox)
        docker run "$@" --add-host api.dropboxapi.com:127.0.0.1 --add-host content.dropboxapi.com:127.0.0.1 \
            "$image" sh tests/private-ca.sh dropbox
        ;;
      *)
        hosts=$(sh tests/provider-hosts.sh "$suite")
        for host in $hosts; do set -- "$@" --add-host "$host:127.0.0.1"; done
        docker run "$@" "$image" sh tests/private-ca.sh provider "$suite"
        ;;
    esac
}
for name do
    echo "Comparing $name"
    run_provider "$name"
done
