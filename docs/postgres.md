# PostgreSQL session defaults

PostgreSQL interprets a timestamp without an explicit offset according to the session time zone when converting it to `timestamptz`. Agentio keeps the server, database or role default. The Rust client reads the resulting text with its offset and prints the instant in UTC. For example, midnight on January 1, 2024 in Kathmandu prints as `2023-12-31T18:15:00.000Z`.

SQLx 0.9.1 sets the PostgreSQL startup parameter `TimeZone` to `UTC` unconditionally. The CLI uses a [local copy of sqlx-postgres](../vendor/sqlx-postgres) with that parameter removed in `src/connection/establish.rs`. All other startup parameters are unchanged in the driver. The CLI also uses the public `extra_float_digits(None)` option to keep the server’s floating-point output setting.

The source is the crates.io `sqlx-postgres` 0.9.1 archive with SHA-256 `b0e9e02f764a1fe640eeefc8eb33eeddd274204654ec9f2db8ff851a1dee2364`. The copy includes both manifests, the Rust source and the MIT and Apache 2.0 licenses. The root Cargo lockfile controls dependency resolution.

Run `sh tests/servers.sh` to compare the Rust and Bun CLIs in Docker. The test creates a separate database with the session time zone set to `Asia/Kathmandu`. It checks the session setting, local timestamp conversion, hour extraction and arrays of timestamps across a historical offset change for both writable and read-only profiles.
