# Only the comparison stages need the upstream TypeScript sources.
FROM scratch AS upstream
ADD https://github.com/PLOSSON/agentio.git#cfa5d7a2d0f7fcd5901ac64ae6d8ef93bedefd56 /

FROM oven/bun:1 AS bun-runtime
FROM bun-runtime AS reference
WORKDIR /work
COPY --from=upstream /package.json /bun.lock /bunfig.toml ./
RUN bun install --frozen-lockfile
COPY --from=upstream /src src
COPY catalog.ts rust/catalog.ts
ENV HOME=/tmp/reference AGENTIO_HOME=/tmp/reference/config NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
RUN bun rust/catalog.ts /work/catalog.json

# Comparisons include versioned CLI output, HTTP headers and MCP messages.
# Keep the upstream checkout and generated catalog intact in reference.
# In this disposable copy only, label Bun with the Rust package version.
FROM reference AS comparison
COPY Cargo.toml rust/Cargo.toml
RUN bun -e 'const pkg = await Bun.file("package.json").json(); pkg.version = Bun.TOML.parse(await Bun.file("rust/Cargo.toml").text()).package.version; await Bun.write("package.json", JSON.stringify(pkg))'

# Build both binaries on the oldest supported Debian release. A newer
# builder can silently introduce glibc symbols unavailable on Debian 12.
FROM rust:1-slim-bookworm AS build-deps
WORKDIR /work/rust
COPY Cargo.* ./
COPY vendor vendor
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo build --locked --release && cargo clean -p agentio --release && rm src/main.rs
ENV HOME=/tmp/test AGENTIO_HOME=/tmp/test/config NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1

FROM build-deps AS build-base
COPY catalog.json ./
COPY src src

# Optionally override this empty context with a directory of public desktop
# registrations. Bind mounting makes changes part of the build cache key.
FROM scratch AS desktop-clients

FROM build-base AS build
COPY scripts/build-cli.sh scripts/build-cli.sh
RUN --mount=type=bind,from=desktop-clients,target=/desktop-clients \
    AGENTIO_DESKTOP_CLIENTS=/desktop-clients CARGO_NET_OFFLINE=true sh scripts/build-cli.sh

# Public feed and forum comparisons need both CLIs but no worker or compiler.
FROM comparison AS cli-comparison
WORKDIR /work/rust
COPY --from=build /work/rust/target/release/agentio target/release/agentio
COPY tests/discourse-setup.ts tests/with-dashboard.ts tests/

# Separate binary to keep the worker’s SQLCipher features out of the SQLite CLI.
FROM rust:1-slim-bookworm AS session
WORKDIR /work/session
COPY vendor/agentio-collation /work/vendor/agentio-collation
RUN apt-get update && apt-get install -y --no-install-recommends libssl-dev pkg-config && rm -rf /var/lib/apt/lists/*
COPY session/Cargo.* ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo build --locked --release -j 4 && cargo clean -p agentio-session --release && rm src/main.rs
COPY session/src src
RUN cargo build --locked --release --offline -j 4

FROM session AS source-install-test
RUN apt-get update && apt-get install -y --no-install-recommends git && rm -rf /var/lib/apt/lists/*
COPY --from=build-base /usr/local/cargo/registry/ /usr/local/cargo/registry/
WORKDIR /work/source
COPY Cargo.* catalog.json ./
COPY vendor vendor
COPY src src
COPY session/Cargo.* session/
COPY session/src session/src
COPY tests/source-install.sh /work/source-install.sh
CMD ["sh", "/work/source-install.sh"]

# Only the downloadable CLI opts into unattended updates. The worker must
# come from the same package version and is installed next to the CLI.
FROM build-base AS release-build
COPY --from=session /work/session/Cargo.toml session/Cargo.toml
COPY --from=session /work/session/target/release/agentio-session session/target/release/agentio-session
COPY LICENSE ./
COPY scripts/build-cli.sh scripts/release.sh scripts/
RUN --mount=type=bind,from=desktop-clients,target=/desktop-clients \
    AGENTIO_DESKTOP_CLIENTS=/desktop-clients CARGO_NET_OFFLINE=true sh scripts/release.sh --worker-built

FROM scratch AS release
COPY --from=release-build /work/rust/dist/ /

FROM debian:bookworm-slim AS release-runtime
RUN apt-get update && apt-get install -y --no-install-recommends libssl3 && rm -rf /var/lib/apt/lists/*
COPY tests/release.sh tests/desktop-oauth.sh /work/
CMD ["timeout", "60", "sh", "/work/release.sh"]

FROM release-runtime AS release-test
COPY --from=release / /dist/

# Run the packaged CLI against loopback OAuth providers, without a test binary.
FROM release-runtime AS desktop-fixture
RUN apt-get update && apt-get install -y --no-install-recommends openssl && rm -rf /var/lib/apt/lists/*
COPY --from=bun-runtime /usr/local/bin/bun /usr/local/bin/bun
WORKDIR /work
COPY tests/private-ca.sh tests/provider-hosts.sh tests/provider-https.ts tests/desktop-signin.ts tests/
CMD ["sh", "tests/private-ca.sh", "provider", "desktop-signin"]

FROM desktop-fixture AS desktop-signin
COPY --from=release / /dist/

FROM build-deps AS dev
# Keep large reference layers reusable when only Rust sources change.
COPY --from=session /work/session/target/release/agentio-session /work/rust/target/release/agentio-session
COPY --from=reference /usr/local/bin/bun /usr/local/bin/bun
COPY --from=comparison /work /work
COPY --from=upstream /tests/helpers/authenticator.ts /work/tests/helpers/authenticator.ts
COPY --from=upstream /tests/helpers/fake-baileys.ts /work/tests/helpers/fake-baileys.ts
COPY --from=upstream /tests/plugins/slack/fixtures/canvas.html /work/tests/plugins/slack/fixtures/canvas.html
COPY --from=build-base /work/rust/catalog.json ./
COPY --from=build-base /work/rust/src src
COPY --from=build /work/rust/target/release/agentio target/release/agentio
COPY scripts/install.sh scripts/install.sh
COPY tests tests

# Pipe an archive of the previous release into this offline comparison.
FROM dev AS upgrade-test
COPY --from=release / /dist/
CMD ["sh", "tests/upgrade.sh"]

# tests/packaged-upgrade.sh provides the previous commit and candidate files.
# Reuse the release compiler cache. Cargo still resolves the old lockfile and
# rebuilds any dependencies whose versions or enabled features changed.
FROM scratch AS previous-source
FROM scratch AS packages

# Test the files selected for publication, including the archive and manifest.
FROM release-runtime AS packaged-install
COPY --from=packages / /dist/

# Verify an exported distribution without any bundled OAuth registration.
FROM desktop-fixture AS packaged-desktop
COPY --from=packages / /dist/
ENV TEST_RUNTIME_REGISTRATIONS=1
ARG TARGETARCH
RUN case "$TARGETARCH" in amd64) arch=x64 ;; arm64) arch=arm64 ;; *) exit 1 ;; esac && \
    cd /dist && sha256sum --strict -c "SHA256SUMS-linux-$arch"

# Check the actual release downloads against the pinned CLI without compiling Rust.
FROM comparison AS packaged-catalog
WORKDIR /work/rust
COPY catalog.json ./
COPY tests/help.ts tests/catalog-cli.ts tests/registry.ts tests/dispatch.ts tests/dispatch-inputs.ts tests/
ARG TARGETARCH
RUN --mount=type=bind,from=packages,target=/packages \
    case "$TARGETARCH" in amd64) arch=x64 ;; arm64) arch=arm64 ;; *) exit 1 ;; esac && \
    (cd /packages && sha256sum --strict -c "SHA256SUMS-linux-$arch") && \
    mkdir -p target/release && \
    cp "/packages/agentio-linux-$arch" target/release/agentio && \
    cp "/packages/agentio-session-linux-$arch" target/release/agentio-session
CMD ["sh", "-ec", "bun tests/help.ts && bun tests/catalog-cli.ts && bun tests/registry.ts && bun tests/dispatch.ts && bun tests/dispatch.ts --hub && bun tests/dispatch.ts --named && bun tests/dispatch.ts --local-named"]

FROM packaged-catalog AS packaged-services
RUN apt-get update && apt-get install -y --no-install-recommends bsdutils diffutils && rm -rf /var/lib/apt/lists/*
COPY tests tests
CMD ["sh", "tests/packaged-services.sh"]

FROM packaged-services AS packaged-management
COPY scripts/install.sh scripts/
COPY src/daemon/ui/app/ src/daemon/ui/app/
CMD ["sh", "-ec", "for suite in vault vault-transfer vault-paths daemon device login-errors hub-keys profiles status doctor usage mcp mcp-management mcp-cli; do bun tests/$suite.ts; done"]

FROM packaged-catalog AS packaged-profiles
COPY tests/migration.ts tests/profile-list.ts tests/builtin-profile-edits.ts tests/builtin-hub-profiles.ts tests/
COPY tests/admin-details.ts tests/dashboard-builtins.ts tests/with-dashboard.ts tests/
COPY tests/builtin-renewal.ts tests/builtin-status.ts tests/offline-status.ts tests/
CMD ["sh", "-ec", "for suite in migration profile-list builtin-profile-edits builtin-hub-profiles dashboard-builtins builtin-status offline-status builtin-renewal; do bun tests/$suite.ts; done"]

# Compare the exported executable with the pinned Bun CLI at the normal
# GitHub URLs. The test runner maps both hosts to a disposable TLS server.
FROM reference AS packaged-signin
RUN apt-get update && apt-get install -y --no-install-recommends openssl bsdutils && rm -rf /var/lib/apt/lists/*
WORKDIR /work/rust
COPY Cargo.toml .
COPY tests tests
ARG TARGETARCH
RUN --mount=type=bind,from=packages,target=/packages \
    case "$TARGETARCH" in amd64) arch=x64 ;; arm64) arch=arm64 ;; *) exit 1 ;; esac && \
    mkdir -p target/release && cp "/packages/agentio-linux-$arch" target/release/agentio
CMD ["sh", "tests/private-ca.sh", "provider", "github-signin"]

FROM build-deps AS previous-updater
WORKDIR /tmp/previous
COPY --from=previous-source / ./
RUN cargo test --target-dir /work/rust/target --release --no-run --locked --message-format=json >/tmp/artifacts && \
    cp "$(sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' /tmp/artifacts)" /previous-test

FROM debian:trixie-slim AS published
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
COPY scripts/install.sh /install.sh
ARG VERSION
RUN AGENTIO_INSTALL_DIR=/release AGENTIO_INSTALL_VERSION="$VERSION" sh /install.sh

FROM reference AS published-rss
WORKDIR /work/rust
COPY --from=published /release /work/rust/target/release

FROM debian:trixie-slim AS packaged-upgrade
COPY --from=bun-runtime /usr/local/bin/bun /usr/local/bin/bun
COPY --from=previous-updater /previous-test /previous-test
COPY --from=previous-source /Cargo.toml /tmp/previous/Cargo.toml
COPY --from=published /release /release
COPY Cargo.toml tests/upgrade.ts /work/
COPY --from=packages / /dist/
ENV RUST_TEST_BIN=/previous-test PREVIOUS_RELEASE=/release
WORKDIR /work
CMD ["bun", "upgrade.ts"]

# Browser integration tests run offline with disposable daemon and browser profiles.
FROM debian:trixie-slim AS ui-browser
RUN apt-get update && apt-get install -y --no-install-recommends chromium chromium-driver python3-selenium poppler-utils openssl && rm -rf /var/lib/apt/lists/*

# Exercise exported binaries with local HTTPS providers and Chromium for Gmail PDFs.
FROM ui-browser AS packaged-providers
COPY --from=reference /usr/local/bin/bun /usr/local/bin/bun
COPY --from=packaged-catalog /work /work
COPY --from=upstream /tests/plugins/slack/fixtures/canvas.html /work/tests/plugins/slack/fixtures/canvas.html
WORKDIR /work/rust
COPY tests tests
ENV HOME=/tmp/reference AGENTIO_HOME=/tmp/reference/config NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1

FROM build AS browser-tests
RUN cargo test --release --locked --offline --no-run --message-format=json > /tmp/artifacts && \
    cp "$(sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' /tmp/artifacts)" /work/browser-tests

FROM ui-browser AS ui-test
COPY --from=browser-tests /work/browser-tests /work/browser-tests
COPY --from=build /work/rust/target/release/agentio /usr/local/bin/agentio
COPY tests/dashboard.py /work/dashboard.py
CMD ["python3", "/work/dashboard.py"]

# Run the pinned CLI and daemon against their Rust counterparts in Chromium.
FROM ui-test AS ui-handoff
COPY --from=reference /usr/local/bin/bun /usr/local/bin/bun
COPY --from=comparison /work /work
COPY tests/dashboard-start.py tests/dashboard_renewal.py /work/
COPY tests/gmail-pdf.ts tests/google.ts tests/interrupted-provider.ts tests/nested-json.ts /work/rust/tests/
COPY tests/gmail-profiles.ts tests/google-profiles.ts tests/with-dashboard.ts tests/google-dashboard-preload.ts tests/google-oauth-preload.ts /work/rust/tests/
COPY tests/google-organizer.ts tests/google-editors.ts tests/drive-profiles.ts tests/chat-profiles.ts tests/drive-wire.ts tests/private-ca.sh /work/rust/tests/
COPY catalog.json /work/rust/
COPY --from=build /work/rust/target/release/agentio /work/rust/target/release/agentio
CMD ["python3", "/work/dashboard-start.py"]

FROM debian:trixie-slim AS runtime
COPY --from=session /work/session/target/release/agentio-session /usr/local/bin/agentio-session
COPY --from=build /work/rust/target/release/agentio /usr/local/bin/agentio
ENV HOME=/tmp/home AGENTIO_HOME=/tmp/home/config
WORKDIR /workspace
ENTRYPOINT ["/usr/local/bin/agentio"]

# Bun executes only explicitly loaded external plugins. Both images ship
# identical Rust binaries, with no upstream source or command dispatcher.
FROM runtime AS compatibility
COPY --from=bun-runtime /usr/local/bin/bun /usr/local/bin/bun

# Persistent hub. Keep the download-on-start and source-built variants on
# the same entrypoint, with no Rust toolchain or Bun in either image.
FROM debian:trixie-slim AS daemon-base
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl tini util-linux && \
    rm -rf /var/lib/apt/lists/* && groupadd -g 1001 agentio && \
    useradd -m -u 1001 -g agentio agentio && install -d -o agentio -g agentio /data /home/agentio/bin
COPY --chmod=755 scripts/daemon-entrypoint.sh /usr/local/bin/daemon-entrypoint
ENV HOME=/data XDG_CONFIG_HOME=/data PATH="/home/agentio/bin:${PATH}" AGENTIO_NO_AUTO_UPDATE=1
WORKDIR /data
EXPOSE 7890
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -q --noproxy '*' -fsS "http://127.0.0.1:${AGENTIO_DAEMON_PORT:-7890}/health" >/dev/null || exit 1
ENTRYPOINT ["/usr/bin/tini","--","/usr/local/bin/daemon-entrypoint"]
CMD ["agentio","daemon","start"]

FROM daemon-base AS daemon-release
COPY scripts/install.sh /usr/local/lib/agentio-install.sh

FROM daemon-release AS daemon-release-test
COPY --from=release / /dist/
COPY --chmod=755 tests/daemon-download.sh /usr/local/bin/curl

FROM daemon-release AS packaged-daemon
COPY --from=packages / /dist/
COPY --chmod=755 tests/daemon-download.sh /usr/local/bin/curl
COPY Cargo.toml /work/Cargo.toml

FROM daemon-base AS daemon
COPY --from=runtime /usr/local/bin/agentio /usr/local/bin/agentio-session /usr/local/bin/

FROM runtime AS standalone
