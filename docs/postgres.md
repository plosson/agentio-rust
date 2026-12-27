# PostgreSQL session defaults

PostgreSQL interprets a timestamp without an explicit offset according to the session time zone when converting it to `timestamptz`. Agentio keeps the server, database or role default. The Rust client reads the resulting text with its offset and prints the instant in UTC. For example, midnight on January 1, 2024 in Kathmandu prints as `2023-12-31T18:15:00.000Z`.

SQLx 0.9.1 sets the PostgreSQL startup parameter `TimeZone` to `UTC` unconditionally. The CLI uses a [local copy of sqlx-postgres](../vendor/sqlx-postgres) with that parameter removed in `src/connection/establish.rs`. The CLI uses `extra_float_digits(None)` to keep the server’s floating-point output setting.

## Connection URL settings

For example, `postgres://demo@pg/test?search_path=team&search_path=public&TimeZone=Asia%2FKathmandu&statement_timeout=3500` searches the team schema before public and limits each statement to 3.5 seconds.

The CLI separates driver and pool options from PostgreSQL session parameters. Repeated session keys with identical spelling are joined with commas in input order. The driver patch adds a field and setter in `src/options/mod.rs` and writes the settings as individual startup fields in `src/connection/establish.rs`. PostgreSQL validates them before the profile probe or user query runs. An unrecognized setting such as `schema=team` fails setup. Use `search_path=team` to select a schema.

The CLI opens one connection per SQL command. A positive `connect_timeout` bounds the connection handshake in seconds. A timeout reports the elapsed limit without Bun’s driver-specific phase description. It does not implement Bun’s connection pool or apply pool lifetime and size parameters.

## JSON columns

PostgreSQL `json` can store escaped UTF-16 code units that have no matching surrogate. The CLI preserves them as JSON escapes in keys and values, including inside PostgreSQL arrays and multiple result sets. Literal backslashes and escaped NUL characters remain distinct. The normal limit of 512 nested JSON containers applies to each column value.

## Source and verification

The source is the crates.io `sqlx-postgres` 0.9.1 archive with SHA-256 `b0e9e02f764a1fe640eeefc8eb33eeddd274204654ec9f2db8ff851a1dee2364`. The copy includes both manifests, the Rust source and the MIT and Apache 2.0 licenses. The root Cargo lockfile controls dependency resolution.

Run `sh tests/servers.sh` to compare the Rust and Bun CLIs in Docker. The test creates a separate database with the session time zone set to `Asia/Kathmandu`. It checks the session setting, local timestamp conversion, hour extraction and arrays of timestamps across a historical offset change for both writable and read-only profiles.
