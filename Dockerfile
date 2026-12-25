# Only the comparison and compatibility stages need TypeScript sources.
FROM scratch AS upstream
ADD https://github.com/PLOSSON/agentio.git#c7b5aa88176bb0261546d1efd152cd8000030854 /

FROM oven/bun:1 AS reference
WORKDIR /work
COPY --from=upstream /package.json /bun.lock /bunfig.toml ./
RUN bun install --frozen-lockfile
COPY --from=upstream /src src
COPY catalog.ts rust/catalog.ts
ENV HOME=/tmp/reference AGENTIO_HOME=/tmp/reference/config NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
RUN bun rust/catalog.ts /work/catalog.json

FROM rust:1-slim AS build-base
WORKDIR /work/rust
COPY Cargo.* ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo build --locked --release && cargo clean -p agentio --release && rm src/main.rs
ENV HOME=/tmp/test AGENTIO_HOME=/tmp/test/config NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
COPY catalog.json ./
COPY src src

FROM build-base AS build
RUN cargo build --release --locked

# Separate binary because the WhatsApp SDK and SQLx use incompatible SQLite ABIs.
FROM rust:1-slim AS session
WORKDIR /work/session
RUN apt-get update && apt-get install -y --no-install-recommends libssl-dev pkg-config && rm -rf /var/lib/apt/lists/*
COPY session/Cargo.* ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo build --locked --release -j 4 && cargo clean -p agentio-session --release && rm src/main.rs
COPY session/src src
RUN cargo build --locked --release --offline -j 4

# Only the downloadable CLI opts into unattended updates. The worker must
# come from the same package version and is installed next to the CLI.
FROM build-base AS release-build
COPY --from=session /work/session/Cargo.toml /tmp/worker.toml
COPY --from=session /work/session/target/release/agentio-session /tmp/agentio-session
RUN set -eu; \
    version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)"; \
    test -n "$version"; grep -Fx "version = \"$version\"" /tmp/worker.toml; \
    case "$(uname -m)" in aarch64) arch=arm64;; x86_64) arch=x64;; *) exit 1;; esac; \
    AGENTIO_RELEASE_BUILD=1 cargo build --release --locked --offline; \
    mkdir /dist; \
    install -m 755 target/release/agentio "/dist/agentio-linux-$arch"; \
    install -m 755 /tmp/agentio-session "/dist/agentio-session-linux-$arch"; \
    cd /dist; sha256sum agentio-* > "SHA256SUMS-linux-$arch"

FROM scratch AS release
COPY --from=release-build /dist/ /

FROM debian:trixie-slim AS release-test
COPY --from=release / /dist/
COPY tests/release.sh /work/release.sh
CMD ["sh", "/work/release.sh"]

FROM build AS dev
COPY --from=session /work/session/target/release/agentio-session /work/rust/target/release/agentio-session
COPY --from=reference /usr/local/bin/bun /usr/local/bin/bun
COPY --from=reference /work /work
COPY --from=upstream /tests/helpers/authenticator.ts /work/tests/helpers/authenticator.ts
COPY --from=upstream /tests/helpers/fake-baileys.ts /work/tests/helpers/fake-baileys.ts
COPY --from=upstream /tests/plugins/slack/fixtures/canvas.html /work/tests/plugins/slack/fixtures/canvas.html
COPY tests tests

# Browser integration tests run offline with disposable daemon and browser profiles.
FROM debian:trixie-slim AS ui-browser
RUN apt-get update && apt-get install -y --no-install-recommends chromium chromium-driver python3-selenium && rm -rf /var/lib/apt/lists/*

FROM build AS browser-tests
RUN cargo test --release --locked --offline --no-run --message-format=json > /tmp/artifacts && \
    cp "$(sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' /tmp/artifacts)" /work/browser-tests

FROM ui-browser AS ui-test
COPY --from=browser-tests /work/browser-tests /work/browser-tests
COPY --from=build /work/rust/target/release/agentio /usr/local/bin/agentio
COPY tests/dashboard.py /work/dashboard.py
CMD ["python3", "/work/dashboard.py"]

FROM build AS compatibility-build
RUN cargo build --release --locked --offline --features upstream-plugins

FROM debian:trixie-slim AS compatibility
COPY --from=reference /usr/local/bin/bun /usr/local/bin/bun
COPY --from=reference /work /opt/agentio
COPY --from=compatibility-build /work/rust/target/release/agentio /usr/local/bin/agentio
ENV HOME=/tmp/home AGENTIO_HOME=/tmp/home/config AGENTIO_NO_AUTO_UPDATE=1
WORKDIR /workspace
ENTRYPOINT ["/usr/local/bin/agentio"]

FROM debian:trixie-slim AS standalone
COPY --from=session /work/session/target/release/agentio-session /usr/local/bin/agentio-session
COPY --from=build /work/rust/target/release/agentio /usr/local/bin/agentio
ENV HOME=/tmp/home AGENTIO_HOME=/tmp/home/config
WORKDIR /workspace
ENTRYPOINT ["/usr/local/bin/agentio"]
