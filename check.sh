#!/bin/sh
set -eu
case "$#:${1-}" in
  0:) external=yes ;;
  1:--builtins) external=no ;;
  *) echo "Usage: $0 [--builtins]" >&2; exit 2 ;;
esac
cd "$(dirname "$0")"
. ./tests/images.sh
trap cleanup_test_images EXIT
trap 'exit 1' HUP INT TERM
run_dev() {
  docker run --network none --rm "$image_prefix:dev" "$@"
}

run_external() {
  if [ "$external" = yes ]; then
    run_dev "$@"
  fi
}

build_test_image session
docker run --network none --rm "$image_prefix:session" cargo test --release --offline --locked
docker run --network none --rm "$image_prefix:session" cargo test --release --offline --locked worker_restart -- --ignored
build_test_image release-test
docker run --network none --rm "$image_prefix:release-test"
docker run --network none --rm "$image_prefix:release-test" sh /work/desktop-oauth.sh plain
drop_test_image release-test
build_test_image release-test --build-context desktop-clients=tests/desktop-clients
docker run --network none --rm "$image_prefix:release-test" sh /work/desktop-oauth.sh bundled
drop_test_image release-test
build_test_image desktop-signin --build-context desktop-clients=tests/desktop-clients
(
  set -- --rm --network none
  for host in $(sh tests/provider-hosts.sh desktop-signin); do
    set -- "$@" --add-host "$host:127.0.0.1"
  done
  docker run "$@" "$image_prefix:desktop-signin"
)
drop_test_image desktop-signin
for target in standalone daemon; do
  build_test_image "$target" --build-context desktop-clients=tests/desktop-clients
  docker run --rm --network none -i --entrypoint sh "$image_prefix:$target" \
    -s -- bundled /usr/local/bin/agentio <tests/desktop-oauth.sh
  drop_test_image "$target"
done
build_test_image source-install-test
docker run --network none --rm "$image_prefix:source-install-test"
drop_test_image source-install-test
build_test_image dev
run_dev sh tests/install.sh
run_dev bun tests/whatsapp-history.ts |
  docker run --rm -i --network none "$image_prefix:session" sh -ec 'cat >/tmp/history.json; cargo test --release --offline --locked compare_bun_history -- --ignored'
docker run --rm --network none "$image_prefix:session" sh -ec 'cargo test --release --offline --locked pending_logout_fixture -- --ignored >&2; cat /tmp/pending.db' |
  docker run --rm -i --network none "$image_prefix:dev" sh -ec 'cat >/tmp/pending.db; test -s /tmp/pending.db; bun tests/session-store.ts'
drop_test_image session
run_dev sh -ec 'cargo test --release --offline --locked; cargo test --release --offline --locked compare_bun -- --ignored; bun tests/kite-cli.ts; sh tests/browser.sh; sh tests/parity.sh'
run_dev bun tests/spotify-cli.ts
# Start a fresh process for each zone so Bun and Rust both load TZ at startup.
run_dev sh -ec 'for zone in Europe/Brussels America/New_York Australia/Lord_Howe Pacific/Apia Asia/Kathmandu; do
  TZ="$zone" cargo test --release --offline --locked -- --ignored compare_bun_calendar_inputs
done
TZ=Europe/Brussels cargo test --release --offline --locked -- --ignored compare_bun_spotify_commands compare_bun_chat slack::compare_bun_slack'
run_dev bun tests/atlassian-cli.ts
run_dev bun tests/discourse.ts
run_dev env TZ=Europe/Brussels bun tests/memory.ts
run_dev bun tests/notes.ts
run_dev bun tests/elastic.ts
run_dev bun tests/forum-elastic-hub.ts
run_dev bun tests/recommand.ts
run_dev bun tests/metube.ts
run_dev bun tests/metube-profiles.ts
run_dev bun tests/pagerio.ts
run_dev bun tests/notifications.ts
run_dev bun tests/rss.ts
docker run --network none --rm --add-host api.spotify.com:127.0.0.1 --add-host accounts.spotify.com:127.0.0.1 --add-host wrong.test:127.0.0.1 \
  "$image_prefix:dev" sh tests/private-ca.sh
docker run --network none --rm --add-host slack.com:127.0.0.1 --add-host files.slack.com:127.0.0.1 \
  --add-host hooks.slack.com:127.0.0.1 --add-host cdn.example.test:127.0.0.1 \
  "$image_prefix:dev" sh tests/private-ca.sh slack
docker run --network none --rm --add-host api.dropboxapi.com:127.0.0.1 --add-host content.dropboxapi.com:127.0.0.1 \
  "$image_prefix:dev" sh tests/private-ca.sh dropbox
(
  for suite in account-oauth provider-keepalive local-dashboard account-status google-dashboard jev picsi higgsfield atlassian-auth github-signin github-vault falco-auth falco-cli falco-peppol artifact-cli revolut-cli; do
    set -- --network none --rm
    hosts=$(sh tests/provider-hosts.sh "$suite")
    for host in $hosts; do set -- "$@" --add-host "$host:127.0.0.1"; done
    docker run "$@" "$image_prefix:dev" sh tests/private-ca.sh provider "$suite"
  done
)
run_dev bun tests/ask-setup.ts
run_dev bun tests/native-prompts.ts
run_dev bun tests/terminal-profiles.ts
run_dev bun tests/ask-tools.ts
run_dev bun tests/claude.ts
run_dev bun tests/migration.ts
run_dev bun tests/vault.ts
run_dev bun tests/test-writes.ts
run_dev bun tests/vault-paths.ts
run_dev bun tests/vault-destinations.ts
run_dev sh tests/account-home.sh
run_dev bun tests/vault-transfer.ts
run_dev bun tests/vault-writes.ts
run_dev bun tests/vault-terminal.ts
run_dev bun tests/vault-concurrency.ts
run_dev sh tests/terminal.sh
run_dev sh tests/streams.sh
run_dev bun tests/event-pipes.ts
run_dev bun tests/errors.ts
run_dev bun tests/routing.ts
run_dev bun tests/catalog-cli.ts
run_dev bun tests/nested-options.ts
run_dev bun tests/dispatch.ts
run_dev bun tests/dispatch.ts --hub
run_dev bun tests/dispatch.ts --named
run_dev bun tests/dispatch.ts --local-named
run_dev bun tests/kite-input.ts
run_dev bun tests/kite-service.ts
run_dev bun tests/kite-hub.ts
run_dev bun tests/kite-profiles.ts
run_dev bun tests/registry.ts
run_dev bun tests/sql-setup.ts
run_dev bun tests/sql.ts
run_dev sh tests/sql-terminal.sh
run_dev bun tests/wrapped-prompts.ts
run_dev sh tests/db.sh
run_dev bun tests/usage.ts
run_dev bun tests/usage-errors.ts
run_dev bun tests/usage-renames.ts
run_dev bun tests/usage-reads.ts
docker run --network none --rm --hostname fixture_invalid "$image_prefix:dev" bun tests/usage-reads.ts
run_dev sh tests/services.sh
run_dev sh tests/chatgpt.sh
run_dev bun tests/codex-events.ts
run_external sh tests/plugins.sh
run_external bun tests/plugin-cli.ts
run_external bun tests/plugin-io.ts
run_external bun tests/plugin-discovery.ts
run_external bun tests/plugin-hooks.ts
run_external bun tests/plugin-setup.ts
run_dev sh tests/lifecycle.sh
run_dev bun tests/daemon-hooks.ts
run_dev bun tests/hub-refresh.ts
run_dev bun tests/hub-transfer.ts
run_external bun tests/plugin-refresh.ts
run_external bun tests/plugin-errors.ts
run_dev bun tests/status.ts
run_dev bun tests/status-no-test.ts
run_dev bun tests/status-pipes.ts
run_dev bun tests/status-changes.ts
run_dev bun tests/imported-refresh.ts
run_dev bun tests/builtin-status.ts
run_dev bun tests/builtin-renewal.ts
run_dev bun tests/offline-status.ts
run_dev bun tests/profile-probes.ts
run_dev bun tests/mixed-report.ts
run_dev bun tests/imported-servers.ts
run_dev bun tests/daemon-health.ts
run_dev bun tests/doctor.ts
run_dev bun tests/oauth-callback.ts
run_dev bun tests/oauth-concurrent.ts
run_dev bun tests/oauth-terminal.ts
run_dev bun tests/google-setup.ts
run_dev bun tests/google-credentials.ts
run_dev bun tests/google-files-cli.ts
run_dev bun tests/service-concurrency.ts
run_dev bun tests/setup-concurrency.ts
run_dev bun tests/reauth.ts
run_dev bun tests/choices.ts
run_dev bun tests/choice-pages.ts
run_dev bun tests/choice-search.ts
run_dev bun tests/profiles.ts
run_dev bun tests/builtin-profile-edits.ts
run_dev bun tests/builtin-hub-profiles.ts
run_dev bun tests/profile-list.ts
run_dev bun tests/secrets.ts
run_dev bun tests/secrets-profiles.ts
run_dev bun tests/secrets-exec.ts
run_dev bun tests/secret-terminal.ts
run_dev bun tests/prompt-terminal.ts
run_dev bun tests/session-status.ts
run_dev bun tests/whatsapp-cli.ts
run_dev bun tests/whatsapp-cancel.ts
run_dev bun tests/pairing-removal.ts
run_dev bun tests/whatsapp-profiles.ts
run_dev bun tests/whatsapp-relink.ts
run_dev bun tests/session-api.ts
run_dev bun tests/session-shared.ts
run_dev bun tests/session-exit.ts
run_dev sh tests/sessions.sh
run_dev bun tests/daemon.ts
run_dev bun tests/admin-profiles.ts
run_dev bun tests/dashboard-builtins.ts
run_dev bun tests/dashboard-edits.ts
run_dev bun tests/profile-lists.ts
run_dev bun tests/profile-edits.ts
run_dev bun tests/admin-contention.ts
run_dev bun tests/admin-passwords.ts
run_dev bun tests/admin-access.ts
run_dev bun tests/dashboard-check.ts
run_dev bun tests/device.ts
run_dev bun tests/vault-validation.ts
run_dev bun tests/hub-keys.ts
run_dev bun tests/login-errors.ts
run_dev bun tests/device-replies.ts
run_dev bun tests/token-source.ts
run_dev bun tests/sdk-grant.ts
run_dev bun tests/remote-client.ts
run_dev bun tests/hub-interrupted.ts
run_dev bun tests/hub-errors.ts
run_dev bun tests/limits.ts
build_test_image ui-test
docker run --network none --rm "$image_prefix:ui-test"
docker run --network none --rm "$image_prefix:ui-test" /work/browser-tests --ignored --exact google::gmail::pdf::print_gmail_pdf
build_test_image ui-handoff
docker run --network none --rm -e RUST_TEST_BIN=/work/browser-tests "$image_prefix:ui-handoff" bun /work/rust/tests/gmail-pdf.ts
docker run --network none --rm -w /work/rust -e RUST_TEST_BIN=/work/browser-tests "$image_prefix:ui-handoff" bun tests/gmail-profiles.ts
(
  set -- --network none --rm -w /work/rust
  for host in www chat people gmail tasks docs sheets slides script; do
    set -- "$@" --add-host "$host.googleapis.com:127.0.0.1"
  done
  docker run "$@" "$image_prefix:ui-handoff" sh tests/private-ca.sh \
    google-organizer google-editors drive-profiles chat-profiles gmail-profiles
)
docker run --network none --rm "$image_prefix:ui-handoff"
drop_test_image ui-handoff
drop_test_image ui-test
run_dev bun tests/passkey-store.ts
run_dev bun tests/passkeys.ts
run_dev bun tests/definitions.ts
run_external bun tests/plugin-precedence.ts
run_dev bun tests/mcp.ts
run_dev bun tests/mcp-cache.ts
run_dev bun tests/mcp-discovery.ts
run_dev bun tests/mcp-management.ts
run_dev bun tests/mcp-definitions.ts
run_dev bun tests/mcp-cli.ts
run_dev bun tests/mcp-refresh.ts
run_dev bun tests/mcp-grants.ts
run_dev bun tests/mcp-oauth.ts
run_dev bun tests/help.ts
drop_test_image dev
for target in standalone compatibility; do
  build_test_image "$target"
  image="$image_prefix:$target"
  docker run --rm --network none -i --entrypoint sh "$image" \
    -s -- plain /usr/local/bin/agentio <tests/desktop-oauth.sh
  docker run --rm --network none --entrypoint sh "$image" -ec "$(cat tests/runtime.sh)" sh "$target"
  hashes=$(docker run --rm --network none --entrypoint sha256sum "$image" /usr/local/bin/agentio /usr/local/bin/agentio-session)
  if [ "$target" = standalone ]; then
    native_hashes=$hashes
    build_test_image reference
    check_vault_handoff
    drop_test_image reference
  elif [ "$hashes" != "$native_hashes" ]; then
    echo "Runtime binaries differ" >&2
    exit 1
  fi
  drop_test_image "$target"
done
echo "Both runtime images contain identical Rust CLI and session binaries"
build_test_image daemon
sh tests/daemon-image.sh "$image_prefix:daemon"
drop_test_image daemon
build_test_image daemon-release-test
sh tests/daemon-image.sh "$image_prefix:daemon-release-test" release
drop_test_image daemon-release-test
