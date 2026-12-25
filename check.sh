#!/bin/sh
set -eu
cd "$(dirname "$0")"
docker build -f Dockerfile --target session -t agentio-session .
docker run --network none --rm agentio-session cargo test --release --offline --locked
docker build -f Dockerfile --target release-test -t agentio-release-test .
docker run --network none --rm agentio-release-test
docker build -f Dockerfile --target source-install-test -t agentio-source-install-test .
docker run --network none --rm agentio-source-install-test
docker build -f Dockerfile --target dev -t agentio-rust-dev .
docker run --rm --network none agentio-rust-dev bun tests/whatsapp-history.ts |
  docker run --rm -i --network none agentio-session sh -ec 'cat >/tmp/history.json; cargo test --release --offline --locked compare_bun_history -- --ignored'
docker run --network none --rm agentio-rust-dev sh -ec 'cargo test --release --offline --locked; cargo test --release --offline --locked compare_bun -- --ignored; bun tests/kite-cli.ts; sh tests/browser.sh; sh tests/parity.sh'
docker run --network none --rm agentio-rust-dev bun tests/spotify-cli.ts
docker run --network none --rm -e TZ=Europe/Brussels agentio-rust-dev cargo test --release --offline --locked -- --ignored compare_bun_spotify_commands compare_bun_chat slack::compare_bun_slack
docker run --network none --rm agentio-rust-dev bun tests/atlassian-cli.ts
docker run --network none --rm agentio-rust-dev bun tests/discourse.ts
docker run --network none --rm agentio-rust-dev bun tests/memory.ts
docker run --network none --rm agentio-rust-dev bun tests/notes.ts
docker run --network none --rm agentio-rust-dev bun tests/elastic.ts
docker run --network none --rm agentio-rust-dev bun tests/recommand.ts
docker run --network none --rm agentio-rust-dev bun tests/metube.ts
docker run --network none --rm agentio-rust-dev bun tests/pagerio.ts
docker run --network none --rm agentio-rust-dev bun tests/notifications.ts
docker run --network none --rm agentio-rust-dev bun tests/rss.ts
docker run --network none --rm agentio-rust-dev bun tests/ask-setup.ts
docker run --network none --rm agentio-rust-dev bun tests/claude.ts
docker run --network none --rm agentio-rust-dev bun tests/migration.ts
docker run --network none --rm agentio-rust-dev bun tests/vault.ts
docker run --network none --rm agentio-rust-dev bun tests/test-writes.ts
docker run --network none --rm agentio-rust-dev bun tests/vault-paths.ts
docker run --network none --rm agentio-rust-dev bun tests/vault-transfer.ts
docker run --network none --rm agentio-rust-dev bun tests/vault-terminal.ts
docker run --network none --rm agentio-rust-dev bun tests/vault-concurrency.ts
docker run --network none --rm agentio-rust-dev sh tests/terminal.sh
docker run --network none --rm agentio-rust-dev bun tests/errors.ts
docker run --network none --rm agentio-rust-dev bun tests/routing.ts
docker run --network none --rm agentio-rust-dev bun tests/dispatch.ts
docker run --network none --rm agentio-rust-dev bun tests/dispatch.ts --hub
docker run --network none --rm agentio-rust-dev bun tests/kite-input.ts
docker run --network none --rm agentio-rust-dev bun tests/registry.ts
docker run --network none --rm agentio-rust-dev bun tests/sql-setup.ts
docker run --network none --rm agentio-rust-dev bun tests/sql.ts
docker run --network none --rm agentio-rust-dev sh tests/sql-terminal.sh
docker run --network none --rm agentio-rust-dev sh tests/db.sh
docker run --network none --rm agentio-rust-dev bun tests/usage.ts
docker run --network none --rm agentio-rust-dev bun tests/usage-reads.ts
docker run --network none --rm --hostname fixture_invalid agentio-rust-dev bun tests/usage-reads.ts
docker run --network none --rm agentio-rust-dev sh tests/services.sh
docker run --network none --rm agentio-rust-dev sh tests/chatgpt.sh
docker run --network none --rm agentio-rust-dev sh tests/plugins.sh
docker run --network none --rm agentio-rust-dev bun tests/plugin-cli.ts
docker run --network none --rm agentio-rust-dev bun tests/plugin-io.ts
docker run --network none --rm agentio-rust-dev bun tests/plugin-discovery.ts
docker run --network none --rm agentio-rust-dev bun tests/plugin-hooks.ts
docker run --network none --rm agentio-rust-dev bun tests/plugin-setup.ts
docker run --network none --rm agentio-rust-dev sh tests/lifecycle.sh
docker run --network none --rm agentio-rust-dev bun tests/daemon-hooks.ts
docker run --network none --rm agentio-rust-dev bun tests/hub-refresh.ts
docker run --network none --rm agentio-rust-dev bun tests/plugin-refresh.ts
docker run --network none --rm agentio-rust-dev bun tests/status.ts
docker run --network none --rm agentio-rust-dev bun tests/status-changes.ts
docker run --network none --rm agentio-rust-dev bun tests/offline-status.ts
docker run --network none --rm agentio-rust-dev bun tests/daemon-health.ts
docker run --network none --rm agentio-rust-dev bun tests/doctor.ts
docker run --network none --rm agentio-rust-dev bun tests/oauth-callback.ts
docker run --network none --rm agentio-rust-dev bun tests/google-setup.ts
docker run --network none --rm agentio-rust-dev bun tests/google-credentials.ts
docker run --network none --rm agentio-rust-dev bun tests/service-concurrency.ts
docker run --network none --rm agentio-rust-dev bun tests/setup-concurrency.ts
docker run --network none --rm agentio-rust-dev bun tests/reauth.ts
docker run --network none --rm agentio-rust-dev bun tests/choices.ts
docker run --network none --rm agentio-rust-dev bun tests/profiles.ts
docker run --network none --rm agentio-rust-dev bun tests/profile-list.ts
docker run --network none --rm agentio-rust-dev bun tests/secrets.ts
docker run --network none --rm agentio-rust-dev bun tests/secret-terminal.ts
docker run --network none --rm agentio-rust-dev bun tests/prompt-terminal.ts
docker run --network none --rm agentio-rust-dev bun tests/whatsapp-cli.ts
docker run --network none --rm agentio-rust-dev bun tests/session-api.ts
docker run --network none --rm agentio-rust-dev sh tests/sessions.sh
docker run --network none --rm agentio-rust-dev bun tests/session-store.ts
docker run --network none --rm agentio-rust-dev bun tests/daemon.ts
docker run --network none --rm agentio-rust-dev bun tests/admin-profiles.ts
docker run --network none --rm agentio-rust-dev bun tests/admin-access.ts
docker run --network none --rm agentio-rust-dev bun tests/dashboard-check.ts
docker run --network none --rm agentio-rust-dev bun tests/device.ts
docker run --network none --rm agentio-rust-dev bun tests/hub-keys.ts
docker run --network none --rm agentio-rust-dev bun tests/login-errors.ts
docker run --network none --rm agentio-rust-dev bun tests/sdk-grant.ts
docker run --network none --rm agentio-rust-dev bun tests/remote-client.ts
docker run --network none --rm agentio-rust-dev bun tests/limits.ts
docker build --target ui-test -t agentio-ui-test .
docker run --network none --rm agentio-ui-test
docker run --network none --rm agentio-ui-test /work/browser-tests --ignored --exact google::gmail::pdf::print_gmail_pdf
docker run --network none --rm agentio-rust-dev bun tests/passkeys.ts
docker run --network none --rm agentio-rust-dev bun tests/definitions.ts
docker run --network none --rm agentio-rust-dev bun tests/plugin-precedence.ts
docker run --network none --rm agentio-rust-dev bun tests/mcp.ts
docker run --network none --rm agentio-rust-dev bun tests/mcp-cache.ts
docker run --network none --rm agentio-rust-dev bun tests/mcp-discovery.ts
docker run --network none --rm agentio-rust-dev bun tests/mcp-management.ts
docker run --network none --rm agentio-rust-dev bun tests/mcp-definitions.ts
docker run --network none --rm agentio-rust-dev bun tests/mcp-cli.ts
docker run --network none --rm agentio-rust-dev bun tests/mcp-grants.ts
docker run --network none --rm agentio-rust-dev bun tests/mcp-oauth.ts
docker run --network none --rm agentio-rust-dev bun tests/help.ts
docker build -f Dockerfile --target standalone -t agentio-rust .
docker build -f Dockerfile --target compatibility -t agentio-rust-compat .
for image in agentio-rust agentio-rust-compat; do
  target=standalone
  if [ "$image" = agentio-rust-compat ]; then target=compatibility; fi
  docker run --rm --network none --entrypoint sh "$image" -ec "$(cat tests/runtime.sh)" sh "$target"
  hashes=$(docker run --rm --network none --entrypoint sha256sum "$image" /usr/local/bin/agentio /usr/local/bin/agentio-session)
  if [ "$target" = standalone ]; then
    native_hashes=$hashes
  elif [ "$hashes" != "$native_hashes" ]; then
    echo "Runtime binaries differ" >&2
    exit 1
  fi
done
echo "Both runtime images contain identical Rust CLI and session binaries"
