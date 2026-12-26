# SQLite for the Rust CLI

The CLI uses SQLx with SQLite 3.54.1. SQLite supports an optional grammar for `UPDATE` and `DELETE` with `ORDER BY`, `LIMIT` and `OFFSET`. The grammar has to be present when SQLite generates its parser and the corresponding capability has to be enabled when the C compiler builds the library.

The root Cargo manifest patches `libsqlite3-sys` with [a local copy](../vendor/libsqlite3-sys) of the [0.40.0 crate](https://crates.io/crates/libsqlite3-sys/0.40.0). The copy retains the [upstream MIT license](../vendor/libsqlite3-sys/LICENSE). The source archive for the SQLite amalgamation is in the public domain. The independent session package continues to use the registry crate with SQLCipher.

## Changes to the crate

- Replace `sqlite3/sqlite3.c` with the amalgamation generated below. The SQLite headers and Rust bindings are unchanged.
- In `build.rs`, enable the limited write grammar, math functions, GeoPoly and percentile functions, and set the variable number limit to 250,000. The install command needs no environment overrides.
- Enable the session extension, pre-update hook and resumable bulk updates (RBU). Leave Soundex and STAT4 disabled to match Bun. With these settings, `ANALYZE` stores index statistics in `sqlite_stat1` and does not create `sqlite_stat4` or store index samples there.
- Omit the crate's standalone lockfile, Cargo registry metadata and upgrade notes. The CLI uses the repository lockfile.

## Checking compatibility

`tests/sql.ts` compares the available function names and virtual table modules against the reference CLI in Docker. It runs `ANALYZE` on separate copies of an indexed table and compares the statistics tables, index statistics and query plan. Compiler identification and driver-specific build flags can still differ. SQLx uses unlock notifications, for example.

## Reproducing the amalgamation

The build uses the [SQLite source archive](https://sqlite.org/2026/sqlite-src-3540100.zip) for revision `555e07ef33f69a0957d24d8e555b702464a131d6f1607f4c3c1e4551e8e6ca76`. The original crate archive has SHA-256 `b06e69070b7e12262b0cd90832f0a7396f142a2b330181255562decf9f0c6215`.

The following check runs in a disposable container and writes no files to the host. Normal builds use the checked-in C source.

```sh
docker run --rm -i rust:1-slim sh -es <<'SH'
apt-get update -qq
apt-get install -y --no-install-recommends curl unzip make tcl
cd /tmp
curl -fsSL https://sqlite.org/2026/sqlite-src-3540100.zip -o source.zip
echo '387e7f6cad4797b17848c07d453dc6606917bb356a6cfe5a3abafd38c240c71b  source.zip' | sha256sum -c -
unzip -q source.zip
cd sqlite-src-3540100
./configure --disable-shared --disable-tcl
make -j 4 sqlite3.c OPTIONS=-DSQLITE_ENABLE_UPDATE_DELETE_LIMIT
echo '75a4760a7b9727a4c4c877aec92eacf39e52a8f2921ce00bd33be6d3a8e8e254  sqlite3.c' | sha256sum -c -
SH
```

When updating SQLite, regenerate the parser from the matching source revision and check both headers against the crate. Run the Docker SQL and source-install tests. They check the persisted rows, trigger effects, returned data, read-only policy and the SQL parser shipped by Cargo.
