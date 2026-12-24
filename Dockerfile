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

FROM build AS dev
COPY --from=reference /usr/local/bin/bun /usr/local/bin/bun
COPY --from=reference /work /work
COPY tests tests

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
COPY --from=build /work/rust/target/release/agentio /usr/local/bin/agentio
ENV HOME=/tmp/home AGENTIO_HOME=/tmp/home/config
WORKDIR /workspace
ENTRYPOINT ["/usr/local/bin/agentio"]
