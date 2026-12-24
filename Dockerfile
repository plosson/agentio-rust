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

FROM rust:1-slim AS build
WORKDIR /work/rust
COPY Cargo.* ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo build --locked --release && cargo clean -p agentio --release && rm src/main.rs
ENV HOME=/tmp/test AGENTIO_HOME=/tmp/test/config NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
COPY catalog.json ./
COPY src src
RUN cargo build --release --locked

# Separate binary because the WhatsApp SDK and SQLx use incompatible SQLite ABIs.
FROM rust:1-slim AS session
WORKDIR /work/session
RUN apt-get update && apt-get install -y --no-install-recommends libssl-dev pkg-config && rm -rf /var/lib/apt/lists/*
COPY session/Cargo.* ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo build --locked --release -j 4 && cargo clean -p agentio-session --release && rm src/main.rs
COPY session/src src
RUN cargo build --locked --release --offline -j 4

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
