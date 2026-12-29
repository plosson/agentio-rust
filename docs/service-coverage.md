# Built-in service command coverage

## Current Docker audit

Both exported Linux executables from [3ae35cc](https://github.com/plosson/agentio-rust/commit/3ae35cc5fef441d68885bea8ea9b5bcdeb6ac8a8) each completed a successful test path for **405 of 405 built-in service commands**. The [local service suite](../tests/packaged-services.sh) covered the 155 commands in the historical CLI column below. The [HTTPS suites](#packaged-cli-over-https) covered the other 250 on each binary. Tests used disposable accounts and simulated providers.

The x64 run used the checksum-verified CLI and worker under Linux emulation in Docker on ARM64. The Bun runner and Chromium ran natively for the main comparisons. The [coverage check](../tests/packaged-coverage.ts) found 155 distinct successful local commands and 250 distinct successful HTTPS commands. The two sets cover the complete service catalog.

The mixed-architecture run exposed a difference in failed process launches. For a missing executable, native ARM64 Bun returned 5 with a diagnostic. Under x64 emulation both the Rust CLI and x64 Bun returned 127 with empty stderr. With both programs running in the same x64 container, all 55 child execution comparisons and 130 local and remote Secrets cases passed. Native x64 hardware was unavailable.

The [local coverage check](../tests/packaged-coverage.ts) records canonical command names when a direct CLI invocation exits successfully, excluding help and dry runs. The audit ran in stages. The expanded Kite test verified the explicit `kite versions list` spelling in text and JSON modes in addition to the shorthand. A separate ChatGPT run confirmed eight successful CLI invocations through the test daemons. WhatsApp used a simulated session endpoint and covered 293 cases and six aliases.

Both exported packages passed the [daemon image tests](../tests/daemon-image.sh). A local download fixture supplied the candidate files for the expected latest and versioned URLs. A missing version stopped startup. The installer received neither vault import settings nor desktop OAuth registrations. The command launched as UID 1001 retained all six runtime registration values. The persistent hub preserved edits across restart, skipped stale import data and started locked when the passphrase was omitted.

The separate ARM64 management audit ran in stages. The [management option](../tests/packaged-catalog.sh) groups the same suites for reuse. The CLI matched 361 vault cases, 56 daemon CLI cases, eight lifecycle scenarios, 94 login and logout cases, 82 profile comparisons, 107 status comparisons, 85 diagnostic reports and 435 MCP CLI cases. The usage tests checked concurrent writes and database replacement. In the [key test](../tests/hub-keys.ts), each CLI created and rotated a key while the other edited, listed and revoked it. Rotation retained the profile selection, read-only setting, management permission and rate limit. A separate public `update --check --json` request reported candidate 3.61.3 ahead of release 3.61.2.

The [packaged catalog check](../tests/packaged-catalog.sh) compared both exported Linux CLIs from [3.61.3 candidate 3ae35cc](https://github.com/plosson/agentio-rust/commit/3ae35cc5fef441d68885bea8ea9b5bcdeb6ac8a8) with Bun cfa5d7a in offline Docker containers. The comparison labels Bun with the candidate version for versioned output. Each architecture matched 720 help pages across 2,124 invocations, 164 catalog cases, 45 generated skill files and 40 registry checks. All 405 commands matched in each of four routing modes on both ARM64 and emulated x64. These 3,240 comparisons check command selection, validation, diagnostics and profile routing. They do not measure live provider success.

Both exported CLIs also passed the [profile suite](../tests/packaged-catalog.sh) with `--profiles`. Each architecture matched seven first-run migrations, 83 profile listings, local edits for 33 services, 111 dashboard requests and 181 profile previews. All four combinations of Bun and Rust clients and daemons passed 102 scoped profile commands each. The offline checks compared a report covering 128 malformed or incomplete profiles. Locally and through each hub, 32 services matched Bun on missing-credential renewal and Picsi passed a separate cancellation check.

The 3.61.3 candidate passed [clean installs and upgrades](../tests/packaged-upgrade.sh) on Linux ARM64 and emulated x64 in Docker. The Debian 12 check matched each archive to its standalone CLI and worker. On Debian 13, the [v3.61.2 updater](../tests/upgrade.ts) used both simulated GitHub release metadata and the exported checksum manifest after an API rate limit. Both paths rejected a damaged worker without changing either executable or the saved data. Successful upgrades reopened the encrypted vault and offline WhatsApp databases. Both clients and both daemon versions enforced the original scoped reader after a profile rename. Each candidate CLI passed 93 GitHub sign-in and vault comparisons against Bun with a loopback provider.

The [packaged desktop OAuth check](../tests/desktop-signin.ts) ran against the exported 3.61.3 ARM64 and emulated x64 executables. Neither package includes desktop registrations. Each passed 48 registration checks across nine Google services, GitHub, Jira and Confluence. On each architecture, all 12 services completed initial sign-in and renewal using two different sets of synthetic runtime registrations. The next 12 exchanges were rejected. After each rejection the encrypted vault remained byte-for-byte unchanged. A fresh process verified all saved grants after each round.

A separate ARM64 build with synthetic registrations bundled at compile time also passed three rounds. Each service completed a localhost callback and exchanged the code over loopback HTTPS using its bundled registration, then renewed with a runtime override. In the third round the provider rejected the exchange. After each round a fresh `status --json` process reopened the encrypted vault and probed all 12 services with their last successful grants. The container has no external network access.

The Linux ARM64 audit used [Rust 1e3402f](https://github.com/plosson/agentio-rust/commit/1e3402fd91c45215bbfbe241c0af54972c696dd4) and [Bun cfa5d7a](https://github.com/PLOSSON/agentio/commit/cfa5d7a2d0f7fcd5901ac64ae6d8ef93bedefd56). This checks source changes since the v3.61.2 release. All 405 built-in service commands matched Bun in four [dispatch modes](../tests/dispatch.ts) covering local and hub access with default and named profiles. These 1,620 comparisons check routing and diagnostics. Successful command coverage across revisions is reported separately below.

The [built-in suite](../check.sh) ran in stages. After correcting test assumptions, we reran each affected test and resumed the remaining checks. The webhook test now waits for the masked prompt without a colon. The two dashboard tests compare the served page with Bun's template and [substitute ten Rust screen sources](../tests/dashboard-sources.ts) in their original positions. [Chromium](../tests/dashboard.py) checked concurrent edits, revocation during key replacement, profile renames and usage links with a paired CLI. Dashboard requests covered all 33 services with profiles. Tests used disposable accounts and vaults. Live authorization and WhatsApp phone pairing remain unverified.

The suite passed 179 standard CLI unit tests, 27 standard session worker tests and 66 Bun comparison tests. It matched 435 MCP CLI cases and 720 help pages across 2,124 invocations. Both runtime images contained identical CLI and worker binaries. Both daemon deployments passed import, edits, locked restart, health and shutdown checks. The vault handoff also passed rollback.

Six separate Docker integrations passed.

| Integration | Observed result |
| --- | --- |
| [PostgreSQL and MySQL](../tests/servers.sh) | 303 query outcomes, 63 checks per client and hub pair, and TLS checks |
| [Elasticsearch](../tests/elastic-server.sh) | 15 authenticated comparisons |
| [Python MCP SDK](../tests/mcp-server.sh) | 18 CLI comparisons per transport for SSE and JSON, plus scoped calls through both hubs |
| [MeTube](../tests/metube-server.sh) | 16 responses, downloaded bytes, progress and cancellation |
| [GitHub Atom](../tests/rss-live.sh) | Feed metadata, two newest entries and full content |
| [Discourse](../tests/discourse-live.sh) | Nine comparisons using six public forum snapshots |

## Earlier checks

The download fixtures compare Latin-1 filenames from `Content-Disposition` in Docker. [Kite](../tests/kite-input.ts) saves `Café.png` and prefers an encoded UTF-8 name when both forms appear. [WhatsApp](../tests/whatsapp-cli.ts) saves `Résumé.pdf` locally and through a simulated hub. [Revolut](../tests/revolut-cli.ts) saves two receipts with the same suggested name as `Reçu.pdf` and `Reçu-2.pdf`.

Spotify, Slack, Jira, Higgsfield, Kite and Recommand combine repeated `Retry-After` headers in wire order, matching Bun's Fetch API. A loopback server sends separate values of `0` and `2`. The [Spotify test](../tests/spotify-commands.ts) measures the one-second fallback before the second request. [Kite](../tests/kite-input.ts) checks the combined hint in JSON and [Recommand](../tests/recommand.ts) checks the diagnostic and verifies that the simulated invoice is submitted only once.

The expanded [help comparison](../tests/help.ts) matched all 720 registered pages across 2,124 Docker invocations. It checks the root, command groups, hidden commands and actions against Bun, including aliases, both help flags and the `help <command>` form where Commander provides it. It also checks that the catalog lists exactly the same pages.

On 2026-12-28, [Rust 38768e3](https://github.com/plosson/agentio-rust/commit/38768e33189f97073d74f2a518519b418a26e55c) passed the four Docker checks below on Linux ARM64 against [Bun source cfa5d7a](https://github.com/PLOSSON/agentio/commit/cfa5d7a2d0f7fcd5901ac64ae6d8ef93bedefd56). This builds the source on `main`, which includes changes made after the v3.61.2 release. Run the scripts from the repository root.

```sh
./check.sh --builtins
./tests/servers.sh
./tests/elastic-server.sh
./tests/rss-live.sh
```

The [built-in suite](../check.sh) passed 170 CLI unit tests, 27 standard session worker tests, 66 Bun comparison tests, 600 help pages and 309 MCP CLI cases. All 405 service commands matched Bun in each dispatch mode (local, hub and named profile). These checks verify command routing and diagnostics. The successful operations described below have separate evidence. The comparison image sets the Bun package version to match Rust for version-sensitive output. The nine dedicated external plugin suites were skipped.

The same run checked Chromium dashboard handoff in both directions, installation from source and archive, identical binaries in both runtime images, both daemon deployments and vault upgrade and rollback. The database suites matched 303 PostgreSQL and MySQL query outcomes and 15 authenticated Elasticsearch cases. The public GitHub Atom feed matched for metadata, the two newest articles and full content. Account tests used disposable vaults and local fixtures. Live account authorization and WhatsApp phone pairing remain unverified.

The Docker audit of Agentio 3.61.1 at Rust revision `86d9827` with the expanded Kite cases exercised a successful path for each of the 405 service commands in [the catalog](../catalog.json). The reference was [Bun revision cfa5d7a](https://github.com/PLOSSON/agentio/tree/cfa5d7a2d0f7fcd5901ac64ae6d8ef93bedefd56).

The CLI column counts commands run through the Rust executable. The fixture column counts commands run through the Rust test binary, which can route provider calls to local servers. Some fixtures call a handler directly after parsing its arguments. The Gmail export fixture runs in Chromium and checks text extracted from the resulting PDF.

For this audit a disposable Docker build recorded canonical command names on successful handler returns. It skipped help and dry runs and counted `secrets exec` only when the child succeeded. The log covered 404 distinct commands. The separate PDF test covered `gmail export`. The counters existed only in the audit container. Run [check.sh](../check.sh) to execute the underlying suites.

| Service | Commands | CLI | Fixture | Tests |
| --- | ---: | ---: | ---: | --- |
| chatgpt | 1 | 1 | 0 | [chatgpt.sh](../tests/chatgpt.sh) |
| claude | 12 | 1 | 11 | [claude.ts](../tests/claude.ts), [artifact-cli.ts](../tests/artifact-cli.ts) |
| confluence | 8 | 0 | 8 | [confluence.ts](../tests/confluence.ts) |
| discourse | 3 | 3 | 0 | [discourse.ts](../tests/discourse.ts) |
| dropbox | 11 | 0 | 11 | [dropbox.ts](../tests/dropbox.ts) |
| elastic | 12 | 12 | 0 | [elastic.ts](../tests/elastic.ts), [Elasticsearch server](../tests/elastic-server.sh) |
| falco | 16 | 0 | 16 | [falco-cli.ts](../tests/falco-cli.ts), [falco-peppol.ts](../tests/falco-peppol.ts) |
| gcal | 9 | 0 | 9 | [calendar.ts](../tests/calendar.ts) |
| gchat | 9 | 0 | 9 | [chat.ts](../tests/chat.ts) |
| gdocs | 7 | 0 | 7 | [docs.ts](../tests/docs.ts) |
| gdrive | 15 | 0 | 15 | [drive.ts](../tests/drive.ts) |
| github | 2 | 0 | 2 | [github.ts](../tests/github.ts) |
| gmail | 19 | 0 | 19 | [gmail.ts](../tests/gmail.ts), [PDF test](../src/google/gmail/pdf.rs) |
| gscript | 8 | 0 | 8 | [script.ts](../tests/script.ts) |
| gsheets | 12 | 0 | 12 | [workspace.ts](../tests/workspace.ts) |
| gslides | 7 | 0 | 7 | [workspace.ts](../tests/workspace.ts) |
| gtasks | 12 | 0 | 12 | [tasks.ts](../tests/tasks.ts) |
| higgsfield | 8 | 0 | 8 | [higgsfield.ts](../tests/higgsfield.ts) |
| jev | 3 | 0 | 3 | [jev.ts](../tests/jev.ts) |
| jira | 8 | 0 | 8 | [jira.ts](../tests/jira.ts) |
| kite | 39 | 39 | 0 | [kite-cli.ts](../tests/kite-cli.ts), [kite-input.ts](../tests/kite-input.ts), [kite-service.ts](../tests/kite-service.ts) |
| memory | 5 | 5 | 0 | [memory.ts](../tests/memory.ts) |
| metube | 6 | 6 | 0 | [metube.ts](../tests/metube.ts), [MeTube server](../tests/metube-server.sh) |
| notes | 7 | 7 | 0 | [notes.ts](../tests/notes.ts) |
| pagerio | 1 | 1 | 0 | [pagerio.ts](../tests/pagerio.ts) |
| picsi | 2 | 0 | 2 | [picsi.ts](../tests/picsi.ts) |
| recommand | 64 | 64 | 0 | [recommand.ts](../tests/recommand.ts) |
| revolut | 17 | 0 | 17 | [revolut-cli.ts](../tests/revolut-cli.ts) |
| rss | 3 | 3 | 0 | [rss.ts](../tests/rss.ts) |
| secrets | 6 | 6 | 0 | [secrets.ts](../tests/secrets.ts), [secrets-exec.ts](../tests/secrets-exec.ts) |
| slack | 24 | 0 | 24 | [slack.ts](../tests/slack.ts) |
| spotify | 42 | 0 | 42 | [spotify-commands.ts](../tests/spotify-commands.ts) |
| sql | 1 | 1 | 0 | [sql.ts](../tests/sql.ts) |
| whatsapp | 6 | 6 | 0 | [whatsapp-cli.ts](../tests/whatsapp-cli.ts), [pairing cancellation](../tests/whatsapp-cancel.ts) |
| **Total** | **405** | **155** | **250** | |

This measures whether each command completed at least once with test data. It does not establish that every option, provider response, live grant or device works. The [dispatch tests](../tests/dispatch.ts) separately compare all commands with an empty vault and denied hub access. Profile management and global commands are outside the 405-command count.

## Named profile dispatch

The [dispatch suite](../tests/dispatch.ts) also runs with `--named`. It selects `Équipe #2 + QA` after a read-only profile named `demo`. With only the minimum required arguments, 83 profile commands stopped at input validation before requesting a profile. The [additional inputs](../tests/dispatch-inputs.ts) supply synthetic documents, message bodies and other required values so those commands reach the hub.

The Linux ARM64 v3.61.2 executable matched Bun on all 405 commands in this mode. A fresh build of [2fd5e42](https://github.com/plosson/agentio-rust/commit/2fd5e42) matched all 1,215 comparisons across the empty vault, single-profile hub and named profile passes. The test checks the HTTP method, encoded profile path, query string and `X-Agentio-Command` header alongside stdout, stderr and exit status.

| Commands | Expected behavior |
| ---: | --- |
| 396 | Request credentials for the selected profile and identify the canonical command in the usage header. |
| 6 | Request WhatsApp session operations for that profile without fetching credentials. |
| 3 | Read RSS data from a local feed without requesting any profile. |

The fixture denies every credential and session request. These checks verify routing and permission errors. They exercise no authenticated provider operations.

The `--local-named` pass uses two copies of the same encrypted vault and separate usage databases for Bun and Rust. Only `demo` has a credentials entry. All 396 commands that read credentials must report the missing entry for `Équipe #2 + QA`. Each database must contain exactly one `not_found` event per command with that profile and the canonical command name. The six WhatsApp commands must send their requests to the selected profile on a simulated local daemon. The three RSS commands must succeed against a loopback feed. Neither group should record a credential read.

## Packaged CLI over HTTPS

The [3.61.3 ARM64 candidate](https://github.com/plosson/agentio-rust/commit/3ae35cc5fef441d68885bea8ea9b5bcdeb6ac8a8) passed the [provider suites](../tests/provider-run.sh) for all 250 commands in the historical fixture column. The Docker build verified the exported package checksums. The suites ran in four groups, each with loopback HTTPS and synthetic accounts. The checks covered 98 Google commands including Gmail PDF text, 42 Spotify commands, 24 Slack commands, 11 Dropbox commands and the 75 commands in the provider table below. This run used the release CLI with both Bun and Rust hubs. The results below identify earlier builds for comparison.

Across the recorded Docker runs, the standalone Rust CLI completed at least one successful path for **405 of 405 built-in service commands**. The historical audit above covered 155 through the executable. The [private CA suite](../tests/private-ca.sh) covered the other 250 through the packaged Linux ARM64 executable. Those 250 comprise Spotify (42), nine Google services (98), Slack (24), Dropbox (11) and the 75 commands in the table below. This total combines revisions. It does not represent a single run on either published release binary or prove live account compatibility.

The HTTPS fixture uses a temporary certificate authority and loopback addresses inside Docker with external networking disabled. Both CLIs use their normal service URLs without a test endpoint override. Spotify matched 248 comparisons locally and through both vault hubs, with 42 additional read-only key denials. RSS and hub connections rejected untrusted issuers and mismatched hostnames.

The [Google suite](../tests/google-profiles.ts) compares request hostnames, paths, methods, query parameters, bodies and profile selection, alongside CLI output and exit codes. The packaged run used Rust [4cef546](https://github.com/PLOSSON/agentio-rust/commit/4cef546) with local vaults and both hub implementations. It covered Calendar and Tasks (21 commands), Docs, Sheets, Slides and Apps Script (34), Drive (15), Chat (9) and Gmail (19). Chromium printed synthetic messages and the suite compared the extracted PDF text. The routine Docker run uses the standalone CLI built by the `ui-handoff` stage.

The packaged [Slack](../tests/slack-hubs.ts) and [Dropbox](../tests/dropbox-transfers.ts) runs used Rust [6db87fc](https://github.com/plosson/agentio-rust/commit/6db87fc). Slack matched all 24 commands and an extra webhook send locally, plus 148 comparisons across both vault hubs. The storage server checked that redirected downloads carried no Slack authorization header. Dropbox matched 72 successful operations, 12 deletion prompts, 36 read-only refusals and six missing downloads across local vaults and both hubs. The suite compared binary file contents after upload and download and checked that a missing download preserved the existing file.

The [provider suites](../tests/provider-hosts.sh) run the Rust executable and Bun CLI in separate processes using synthetic accounts. The [shared launcher](../tests/provider-https.ts) keeps the original HTTP fixtures for tests that interrupt a response or simulate an offline provider. The HTTPS runs used the Linux ARM64 package built from [7c9bf62](https://github.com/plosson/agentio-rust/commit/7c9bf62). These runs covered the following operations.

| Service | Commands | Checks |
| --- | ---: | --- |
| [Revolut](../tests/revolut-cli.ts) | 17 | 265 local cases including profile management, plus 90 hub comparisons. Both clients followed signed HTTPS receipt redirects without sending authorization to the storage host. Rust rejected a downgrade to HTTP before sending a request. |
| [Falco](../tests/falco-profiles.ts) | 16 | Customer and billing operations, Peppol documents and invoice sync locally, plus 96 hub comparisons. |
| [Jira and Confluence](../tests/atlassian-auth.ts) | 16 | All commands locally, 64 successful hub operations, 20 read-only refusals, 40 renewals and 40 subsequent listings. |
| [Claude artifacts](../tests/artifact-cli.ts) | 11 | 170 cases including 52 hub comparisons. The historical CLI count already includes Claude ask. |
| [Higgsfield](../tests/higgsfield.ts) | 8 | 193 cases including 46 hub comparisons. The standalone run uses normal polling delays for recovery after transient failures. |
| [Jev](../tests/jev.ts) | 3 | 194 cases including 32 hub comparisons covering typed answers and exit codes. |
| [GitHub](../tests/github-vault.ts) | 2 | 40 comparisons plus eight against vault daemons. Installation requires a local vault. |
| [Picsi](../tests/picsi.ts) | 2 | 140 cases including 14 hub comparisons. The fixture accepts a synthetic token and returns synthetic image bytes. |

## Live RSS verification

The [offline RSS comparisons](../tests/rss.ts) also cover publishers that put blank lines, a comment or a stylesheet instruction before the XML declaration. On `main`, all three RSS commands read these feeds directly without probing fallback URLs. A malformed feed retains Bun's error location even when an emoji precedes the declaration.

The [public feed test](../tests/rss-live.sh) passed with both [v3.61.2 Linux downloads](https://github.com/plosson/agentio-rust/releases/tag/v3.61.2) against Bun revision `cfa5d7a`. Docker installed each release pair from GitHub on `linux/amd64` and `linux/arm64`. Each architecture matched Bun’s stdout and stderr on five calls. The clients discovered the Atom feed from the GitHub releases page, listed one and two articles in the same order, and fetched the full v3.61.2 and v3.61.1 notes by link. This covers public HTTPS access without credentials. The [offline RSS tests](../tests/rss.ts) also check which URLs were requested when a page advertises multiple feeds.

The [snapshot test](../tests/rss-snapshots.ts) compares both clients on 22 public feeds, including Japanese, French and German news, software release notes and podcasts. Each architecture downloads its own snapshots. The clients then use the same local copies for all 110 commands per architecture. The test compares exit status, stdout and stderr. It exercises feed metadata, up to 50 articles, a date cutoff and two full article lookups per feed.

On each of the v3.61.2 Linux builds (ARM64 and x64), 108 calls succeeded and two GitHub Changelog lookups returned the same error in both clients. The feed uses categories with a `domain` attribute. Bun represents them as objects and reports `No default value` when joining them as text. Rust preserves that error. The test counts these separately and fails on any other error.

## Profile management

The catalog lists five profile commands for each of 33 services. RSS runs without profiles.

| Commands | Coverage |
| --- | --- |
| 33 lists | [Profile listings](../tests/profile-list.ts) compares output from both CLIs against a local vault and a simulated hub. |
| 33 updates, 33 renames and 33 removals | [Profile edits](../tests/builtin-profile-edits.ts) starts both CLIs with identical encrypted fixtures. It checks the stored metadata, credentials and key scopes after each operation across all services. Each implementation uses its own daemon for WhatsApp edits. |
| 33 services across four client and hub combinations | [Remote profile edits](../tests/builtin-hub-profiles.ts) runs both CLIs against both daemons. A scoped management key can rename and remove each visible profile. Both CLIs reject remote changes to the read-only flag. The test compares output, exit codes, visible profiles, stored metadata, credentials and key scopes after each batch. |
| 33 services with profiles and stateless RSS in the owner dashboard | [Dashboard edits](../tests/dashboard-builtins.ts) compare the full service list, status labels and account links before and after changing descriptions and read-only flags, renaming profiles and removing them. The test decrypts each batch to check credentials and key scopes, and checks nonce uniqueness across all 99 writes. |
| 33 additions | All 33 services saved a profile and credentials in an encrypted test vault. See [setup fixtures](#profile-setup-fixtures). |

[First-run migration](../tests/migration.ts) compares both CLIs on a synthetic pre-vault installation with all 33 profile services. It checks the imported configuration and credentials, the original backup bytes, profile listings and a Secrets read from each CLI. Separate cases cover missing and unreadable token files, empty profiles, 12-byte and 16-byte initialization vectors and a damaged authentication tag. These checks use the same disposable Docker machine for creation and migration.

[Local vault writes](../tests/vault-writes.ts) alternate Bun and Rust writers on the same vault. The test compares decrypted snapshots with a Bun-only run after initialization, profile setup, a secret update, rename, backup merge, passphrase rotation and a subsequent edit. It checks the stored parameters and nonce on each write.

[Global profile tests](../tests/profiles.ts) cover shared commands and restricted remote access. [Status tests](../tests/builtin-status.ts) compare service capabilities, incomplete credentials and denied renewal requests.

[Missing credentials](../tests/builtin-renewal.ts) covers `profile reauth` for all 33 built-in profile services with a local vault and both hub implementations. For 32 services it compares Bun and Rust diagnostics, exit codes and any authorization URLs, accounting for client registrations and per-request values. Rust also supplies OAuth state for Google. Picsi has a separate manual cancellation check. The suite verifies that profiles and credentials survive cancellation, denied sign-in and missing setup information. It also checks occupied callback ports for Google, GitHub, Jira, Confluence and ChatGPT. These checks use disposable vaults and simulated denials in Docker.

### Profile setup fixtures

A separate Docker audit at Rust revision `e1b2547` checked the first successful local setup for each service. The disposable build reopened the encrypted file after the CLI saved a profile, or after the daemon committed a WhatsApp pairing. It decrypted the file, located the requested name and compared the stored service profile list and credential object with the values in memory. All 33 service IDs matched the catalog. Only the audit build contained these extra checks.

The suites below run with local test accounts, temporary vaults and simulated providers. They establish one working setup path per service. Live authorization, phone pairing and alternate sign-in methods need separate verification.

| Setup path | Test suites |
| --- | --- |
| Google Calendar, Chat, Docs, Drive, Gmail, Apps Script, Sheets, Slides and Tasks | [Google setup and renewal](../tests/google-renewal.ts) |
| Dropbox, GitHub, Jira, Confluence and Spotify | [Dropbox](../tests/dropbox-signin.ts), [GitHub](../tests/github-signin.ts), [Atlassian](../tests/atlassian-auth.ts), [Spotify](../tests/spotify-auth.ts) |
| ChatGPT and Claude | [Prompted account setup](../tests/ask-setup.ts) compares terminal choices and saved credentials. It removes the simulated Claude executable while the menu is open and checks both fallback paths. A second executable on `PATH` runs when available. Otherwise the user can paste a token directly. |
| Discourse, Elastic, Kite, Memory, MeTube, Notes, Pagerio and Recommand | [Discourse](../tests/discourse.ts), [Elastic](../tests/elastic.ts), [Kite](../tests/kite-cli.ts), [Memory](../tests/memory.ts), [MeTube](../tests/metube.ts), [Notes](../tests/notes.ts), [Pagerio](../tests/pagerio.ts), [Recommand](../tests/recommand.ts) |
| Falco, Higgsfield, Jev, Picsi, Revolut and Slack | [Falco](../tests/falco-auth.ts), [Higgsfield](../tests/higgsfield.ts), [Jev](../tests/jev.ts), [Picsi](../tests/picsi.ts), [Revolut](../tests/revolut-cli.ts), [Slack](../tests/slack.ts) |
| Secrets, SQL and WhatsApp | [Secrets profiles](../tests/profiles.ts), [SQL setup](../tests/sql-setup.ts), [Simulated WhatsApp pairing](../tests/sessions.sh) |

[Terminal profile setup](../tests/terminal-profiles.ts) runs both `<service> profile add` and `profile add <service>` without setup flags for Discourse, Memory, MeTube and Notes. Each CLI creates a disposable encrypted vault. Both clients read each vault and check the profiles against loopback servers. The test compares stored settings, credentials, provider requests and status reports. It also checks that Ctrl+C at a masked prompt leaves existing vault bytes unchanged and makes no provider request.

[GitHub sign-in and renewal](../tests/github-signin.ts) matched Bun in 93 local HTTPS cases and 109 cases with an injected transport, including interrupted responses. Both runs checked a long paste split inside an encoded character, a carriage return, and a browser callback after an unfinished pipe closed. Denied, incomplete, blank and malformed redirects made no token request and left the encrypted vault byte-for-byte unchanged. These Docker tests use synthetic accounts.

[Dropbox sign-in](../tests/dropbox-signin.ts) and [GitHub sign-in](../tests/github-signin.ts) check malformed account details with automatic and explicit profile names. Setup must be able to display both the identity and the email. Renewal only needs to print the GitHub login or Dropbox email. A conversion failure leaves the previous encrypted vault unchanged. [Dropbox account output](../tests/dropbox.ts) retains each line printed before an error, and status checks ignore an unusable display name when the email and account type are valid.

### Client and hub comparisons

The [Notes Markdown comparison](../tests/notes-markdown.ts) checks Rust HTML against Bun for empty checklist items, continued lines, nested lists, tables and code fences. The [Notes CLI suite](../tests/notes.ts) also compares the request bodies sent to a simulated Notes service when creating a note with `--body` and updating one from standard input with `--file - --format markdown`.

The [two-tab access test](../tests/dashboard.py) opens a machine’s profile form or delays an access table update while the owner removes a different profile in another Chromium tab. The Rust dashboard sends the original list as `expectedAllowedProfiles`. The hub compares it under the vault write lock and returns HTTP 409 if the list changed. The dashboard reloads the current permissions, and a paired CLI checks that the removed profile stays inaccessible. This check requires both the updated dashboard and the Rust hub. Older clients that omit the field can still replace the list directly.

The [single-tab access test](../tests/dashboard.py) uses a paired CLI to verify two overlapping profile removals on one machine. Chromium holds the first reply while the owner filters the table and removes the second profile. The Rust dashboard sends each change in click order and keeps both controls disabled while waiting. If the first reply is lost after the hub saves the change, the dashboard cancels queued edits and asks the owner to refresh. This ordering applies within one dashboard tab.

The [dashboard refresh checks](../tests/dashboard.py) delay real hub responses in Chromium while the owner saves a profile description, approves a CLI sign-in and changes a machine’s request limit. When each older response arrives, the dashboard keeps the saved values, shows the paired machine once and leaves the completed sign-in out of the waiting list. These checks use the Rust hub and CLI in an isolated Docker container.

The same browser suite delays profile and machine save responses while the owner starts another edit. It checks that a late response preserves a new draft in the same field, a newer machine request limit and the current page after navigation. A rejected duplicate profile name shows an inline error only while the submitted draft is still active. The paired CLI confirms that the successful rename updated its access.

The [machine settings checks](../tests/dashboard.py) compare Chromium’s permission switches with a paired CLI’s status after the daemon commits overlapping changes to read-only access, profile management and the request limit. The browser receives responses out of order, including a delayed read during a third edit. The suite counts nine PATCH requests for nine actions to check that the dashboard never resubmits a change when it refreshes the machine.

Chromium also opens the profile and request-limit editors together. It checks that redraws preserve the access mode, individual profile choices, typed limit and “No limit” setting. Delayed saves must leave newer drafts open. After a second tab removes access, the first tab forces a redraw before saving. The daemon must reject the stale selection, and the paired CLI must still lack the removed profile.

The [dashboard sign-out test](../tests/dashboard.py) delays a background refresh until after the owner signs out. Chromium checks that the sign-in screen stays visible, that the next sign-in starts with an untested profile, and that running a new check reports the stored secret count.

The [Chromium dashboard test](../tests/dashboard.py) holds a profile check response while the owner tries a duplicate name and then completes a rename. When the response arrives, the renamed profile shows the result and its Test button becomes available again. [Daemon checks](../tests/dashboard-edits.ts) compare status reports with Bun while the owner removes or renames a profile during validation.

The service suites below cover the 33 built-in services that use profiles. The catalog contains 402 commands for these services. The other three commands read RSS feeds directly. These suites use different fixtures and run independently. Some commands intentionally fail on a hub, including GitHub installation, which needs a local vault.

[Google terminal sign-in](../tests/google-terminal.ts) runs both CLIs in a Docker pseudo-terminal. For each of the nine Google services it follows the printed callback address, compares requested scopes and the browser confirmation page, then decrypts the saved test vault. A second CLI process renews the profile with a different simulated email address and refresh token. The check verifies that the profile keeps its original name and access level. It covers both Drive access choices and the Chat OAuth menu. The token exchange and account lookup use local servers.

The [Google sign-in and refresh checks](../tests/google-status.ts) include synthetic OAuth responses with non-string values. The clients preserve the original JSON types in the vault and convert values to text for HTTP headers and forms. The [command retry tests](../tests/google-commands-auth.ts) verify that Drive and Tasks use the replacement value on retry. Rust also redacts reflected refresh values from status errors.

The [Google setup and renewal suite](../tests/google-renewal.ts) covers all nine services with 127 CLI comparisons and 20 terminal callbacks. Valid account responses can contain unrelated metadata larger than 1 MiB or numbers outside the ordinary JSON decoder’s range. Rust reads the entire response before using the last email field. It rejects truncated responses and oversized email fields. An email or Drive access label that cannot be displayed leaves the original vault unchanged.

[Google hub renewal](../tests/google-hub-renewal.ts) runs both clients against both daemons with a simulated OAuth provider. All nine Google services renew expired profiles. Each client and daemon combination runs 36 cases. Gmail, Drive and Chat also exercise malformed email values, unrelated metadata, denied authorization, omitted refresh tokens, deletion during sign-in and changes to the description and read-only flag while sign-in is pending. The test compares CLI output, requested scopes, stored grants and profile metadata. It checks that remote credential responses omit refresh tokens.

[Google Calendar and Tasks](../tests/google-organizer.ts) runs all 21 commands through the Bun and Rust CLI entry points with local vaults and both hub implementations. The Rust test binary and the Google SDK send provider calls to a loopback server. The comparison checks request paths, query parameters, bodies, selected accounts, output and exit status. It verifies piped descriptions and notes, clearing a due date and preserving other guests during an RSVP. All 13 write commands are tried with a read-only profile and with a read-only hub key on a writable profile. Both restrictions must stop the command before any provider request. The suite covers 158 successful commands, 130 read-only refusals and 12 missing items.

[Google editors](../tests/google-editors.ts) runs all 34 Docs, Sheets, Slides and Apps Script commands through the [same CLI and hub comparisons](../tests/google-profiles.ts). It checks 268 successful commands, 180 read-only refusals and 24 missing files. The loopback server records the empty write-access check before a forced Docs replacement, the Markdown uploads, typed cell values and batch requests. Both clients must save the same PDF bytes, pull the Apps Script sources and project ID, preserve unrelated files during a single-file edit and push the pulled project.

[Drive profile checks](../tests/drive-profiles.ts) cover all 15 commands using local vaults and both hub implementations. Each client uploads and downloads binary data against a loopback server and previews moves and shortcuts without sending a write. The suite checks all nine edits under read-only profiles and read-only hub keys. Six operations also check the OAuth grant's access level independently. A piped CSV move returns batch replies out of order. One lookup is denied and one write receives a temporary error. Both clients must retry only that write, report two successes and one failure, and exit with status 5.

[Chat profile checks](../tests/chat-profiles.ts) compare all nine commands in the Bun and Rust CLIs, locally and through each vault hub. Simulated Google APIs serve a two-page directory and messages with Chat and Drive attachments. The checks compare the private directory cache, downloaded bytes, export manifests and a threaded reply with an uploaded file. They also verify that read-only profiles and read-only hub keys block sends.

[Gmail profile checks](../tests/gmail-profiles.ts) run all 19 commands with simulated mailboxes locally and through both vault hubs. The two clients must produce matching requests, CLI output, decoded MIME replies, downloaded attachment bytes and PDF text extracted after Chromium export. The suite also checks that read-only profiles and read-only hub keys reject writes before any Gmail request.

The [Drive comparisons](../tests/drive.ts) include accented names in JSON and multipart response headers. A successful batch move must issue exactly one PATCH and report success. The [Drive profile checks](../tests/drive-profiles.ts) require exactly one POST when creating a shortcut locally and through either hub. The same kind of header appears in [MCP event streams](../tests/mcp-cli.ts), [Spotify JSON errors](../tests/spotify-commands.ts) and [Latin-1 RSS feeds](../tests/rss.ts). The fixtures compare progress messages, error output and decoded feed text with Bun.

The download checks include accented filenames in HTTP `Content-Type` parameters. [Slack](../tests/slack.ts) accepts HTML canvases, rejects a sign-in page returned for a binary file and records the failed batch download in the manifest. [Falco](../tests/falco-peppol.ts) rejects HTML returned for a Peppol invoice. Both suites check that an existing file survives the refusal. [Picsi](../tests/picsi.ts) verifies the bytes saved for a PNG response.

[Slack thread checks](../tests/slack.ts) return replies before their parent on separate pages. Both clients assemble the thread without another parent lookup, which would fail for a token with limited permissions. The tests compare text, JSON and attachment manifests. They also verify that malformed thread timestamps stop file downloads when Slack provides a workspace URL for permalinks.

[Slack sign-in checks](../tests/slack-signin.ts) run both standalone CLIs against a loopback HTTPS workspace. Fourteen comparisons cover the masked prompt, workspace request, account labels and encrypted vault outcome. They compare the decrypted profile and credentials on success and require the original vault bytes on failure. Each client also tries a rejected setup and a successful read-only retry on each hub. Individual dashboard checks verify that unusable user or team names fail validation and that the same profile recovers on a later valid reply.

[Slack hub checks](../tests/slack-hubs.ts) run all 24 Slack commands with both clients against each vault daemon. The [simulated workspace](../tests/slack.ts) records API calls and serves file downloads. Each client must keep the Slack token off the storage redirect, preserve existing files on a scope denial, and produce matching attachment manifests even when a file fails. All 14 write commands are checked with a writable profile, a read-only profile and a read-only key.

[GitHub vault commands](../tests/github-vault.ts) run through both daemons with writable and read-only keys. Remote installation must fail before contacting the simulated GitHub repository. Uninstall sends two deletion requests with a writable key and none with a read-only key.

[ChatGPT](../tests/chatgpt-profiles.ts) and [Claude](../tests/claude.ts) run prompts through each daemon with account and API-key profiles. Disposable Codex and Claude executables check prompt handling, usage reporting and credential selection. The tests compare the clients’ responses, including authentication errors. ChatGPT elapsed time is checked separately because it varies between invocations. The Rust client also keeps the hub key out of the external tool’s environment. The Bun reference can pass it through.

[Claude artifacts](../tests/artifact-cli.ts) exercises all eleven commands through both daemons. The clients send requests to a simulated artifact server. The suite compares request bodies, output, downloaded file hashes and permissions. A read-only profile or read-only key must prevent all four write operations before they reach the server.

[GitHub bulk renewal](../tests/github-bulk-renewal.ts) compares both clients with piped input, with `--all` and in a terminal. The test selects three profiles in reverse order, checks that the CLI processes them in profile order and follows a rejected exchange with a browser callback and a pasted code. Each daemon checks the vault written by the opposite CLI. The test also verifies that interrupting the menu or submitting an empty selection leaves the encrypted vault byte-for-byte unchanged.

[GitHub, Dropbox and Picsi hub renewal](../tests/hub-signin.ts) exercises both clients against both daemons. For each provider it checks a successful sign-in, rejected credentials, an owner edit or deletion during sign-in, and a client without management permission. The test compares terminal output, the encrypted vault contents after decryption and the dashboard profile list. A second client reads each successful replacement and checks that the Dropbox refresh token stays on the hub. For Picsi, the Bun test substitutes a hidden prompt for the browser step and the Rust client uses `--no-browser`. The dashboard must show the replacement account after success and retain the original one after a refusal.

[Dropbox transfers](../tests/dropbox-transfers.ts) exercises all 11 service commands using both clients with local vaults and both hub implementations. The suite runs with the Rust test binary and with the standalone CLI over HTTPS. A loopback server tracks uploaded bytes through copy, move, download and deletion. The test compares requests, output and exit status, verifies the downloaded bytes, and checks that a missing remote file leaves the previous download intact. It covers 72 successful operations, 12 delete prompts, 36 read-only refusals and six missing downloads.

[ChatGPT and Claude sign-in](../tests/account-oauth.ts) runs with injected endpoints and with standalone CLIs against a loopback HTTPS provider. The suite compares first-time setup, account labels, saved models and status refresh. Both clients accept a complete grant with 10 MiB of unrelated metadata. Rust also checks that a truncated reply leaves the vault unchanged.

For ChatGPT, a temporary browser launcher records the authorization URL during setup. The test sends a request to the callback on port 1455 and compares the browser page, CLI output and encrypted vault contents. It repeats the callback during reauthentication with `--no-browser` and verifies that the launcher stays idle. Cases cover success with stdin open or closed, user denial, missing code, mismatched state and an occupied port. A rejected callback must leave the vault untouched and make no token request.

The same suite compares account renewal through both clients and both daemons. Each case starts with a read-only profile. The test checks rejected authorization, a missing refresh token and a successful replacement. ChatGPT also receives a denied callback and a successful callback through each client and daemon combination. It compares the stored model setting, profile metadata and credentials returned by the hub. Separate local cases check how each client handles imported model values outside the current string format.

[ChatGPT and Claude bulk renewal](../tests/account-bulk-renewal.ts) compares both CLIs in a terminal and over pipes. Each service starts with two expired accounts. The first sign-in is interrupted or declined and the second succeeds. The test checks that a cancelled paste cannot answer another profile’s prompt, that a browser callback still works after partial input, and that the terminal settings are restored. The other CLI opens the encrypted vault and retries only the failed profiles. A final check leaves the vault unchanged.

[Atlassian sign-in](../tests/atlassian-auth.ts) runs Jira and Confluence profile setup with simulated OAuth responses and a disposable encrypted vault. Each CLI invocation starts a new process. Both the test executable and the standalone HTTPS client sign in with a site list containing 4 MiB of unrelated metadata. The comparison checks that a denied renewal, an unprintable site URL or a malformed choice label leaves the vault byte-for-byte unchanged. Rust also rejects a truncated large site list without replacing the grant. The test then switches sites under the same read-only profile. It verifies the site and authorization header used by `jira projects` and `confluence spaces` before and after the switch.

The same suite runs 40 remote renewal attempts across both CLIs and both vault daemons. A scoped management key can renew the two read-only profiles. The user selects the second site in a terminal, then the suite checks that no accessible sites, a missing interactive selection and a rejected code all leave the grant unchanged. Switching back to a single available site without a new refresh token clears the old one. After each attempt a separate CLI process lists projects or spaces through the hub and verifies the selected site in the API request.

[Atlassian bulk renewal](../tests/atlassian-bulk-renewal.ts) gives Jira and Confluence a profile named `team` and a second valid profile each. Both CLIs reuse port 9999 for consecutive callbacks over IPv4 and IPv6. Six scenarios compare successful sign-in, an empty site list, declined consent, choosing a second site, interrupting a selection and skipping Jira. Each run checks the requested scopes, provider requests and decrypted credentials. The other implementation then opens the vault and checks the four profiles through its dashboard API.

The [Atlassian suite](../tests/atlassian-auth.ts) also runs all eight Jira and eight Confluence commands through each combination of Bun and Rust clients and daemons. The test executable uses HTTP endpoint overrides. The standalone client uses the normal HTTPS endpoints mapped to loopback. The Bun reference loads a synthetic OAuth app for renewals to match the test app supplied to Rust. The suite compares output, exit status, request paths, headers and bodies for 64 successful calls with a writable profile. It repeats the five write commands with a read-only profile and checks that all 20 refusals happen before any provider request.

[Jev](../tests/jev.ts), [Higgsfield](../tests/higgsfield.ts) and [Picsi](../tests/picsi.ts) exercise all 13 service commands through both vault daemons. The [shared harness](../tests/profile-daemons.ts) starts each daemon with its own local CLI’s disposable vault. The Rust and Bun clients use separate temporary homes and receive a scoped hub key. The checks compare exit codes, output and requests to simulated providers. They also check that the clients keep the hub keys out of their output.

Jev covers all three question types, model selection, threshold exits and a provider rejection. Higgsfield compares uploads, job submission, polling, downloaded files, local request history, cancellation and deletion. Picsi compares account details and result files from both inline and downloaded responses using synthetic bytes. The two file services check write denials separately for a read-only profile and a read-only key on a writable profile. Denied operations must send no provider requests.

[Spotify error handling](../tests/spotify-commands.ts) compares malformed provider messages and reason codes. Bun checks the provider code only for HTTP 403 and 404. A recognized Premium or playback error takes precedence over a malformed message. Otherwise, when JavaScript cannot convert the selected field to text, both clients report `No default value`. The [profile suite](../tests/spotify-profiles.ts) compares text and JSON diagnostics and checks that each failed account lookup sends just one request.

[Spotify CLI validation](../tests/spotify-cli.ts) compares exit codes, stdout and stderr with Bun for malformed input, missing options, empty pipes, unknown profiles and read-only operations. It checks which error takes priority when several arguments are invalid and which profile wins when both `player queue` and `add` receive a profile flag. These checks use a disposable vault without a Spotify connection.

[Spotify pagination checks](../tests/spotify-commands.ts) compare 36 cases with malformed artist cursors and item totals. The clients stop before requesting another page if they cannot convert the continuation value. A completed page needs no cursor. Text output uses the total for the playlist heading or the remaining-item hint, while JSON preserves the original value and URI-only output skips it.

[Spotify playlist cleanup](../tests/spotify-commands.ts) tracks the connections used to read playlist metadata, fetch two pages and remove a duplicate. Both clients reuse one connection when the server keeps it open. When the server closes it after the first page, both reconnect once and send the deletion exactly once.

[Spotify profile checks](../tests/spotify-profiles.ts) compare all 42 commands in the Bun and Rust CLIs, locally and through each vault daemon. A simulated provider records the authenticated requests, including queue order, playlist changes, cover uploads and library edits. The suite compares stdout, stderr and exit status. It separately checks the Rust client's enforcement of read-only hub keys on writable profiles, including all 21 write operations. The pinned Bun client relies on the Spotify credential's read-only flag for these operations.

The [private CA suite](../tests/private-ca.sh) also checks the standalone CLI and both daemons against a local HTTPS server for `accounts.spotify.com` and `api.spotify.com` with external networking disabled. It compares 161 [sign-in and renewal cases](../tests/spotify-auth.ts), 81 playback and playlist cases, 32 client and hub operations, and 21 dashboard profiles. The separate injected tests cover refused, reset and interrupted connections. All accounts and devices are simulated.

[Spotify playback](../tests/spotify-playback.ts) compares both CLIs using a disposable encrypted vault with a writable profile, a read-only profile and a profile that needs token rotation. A loopback provider records playback commands and simulates device loss, rate limits, Premium restrictions and failed renewal. The comparison checks the selected account, device IDs, queue order, request bodies and persisted credentials. It also checks the authorization header and response for imported profiles with a missing, empty or non-string access token using both `spotify account` and `spotify player devices`. The fixture checks that malformed device names stop playback before a write, that multiline API messages stay in the JSON message field, and that playlist denials preserve the difference between an empty body and an empty array.

[Spotify hub renewal](../tests/spotify-hub.ts) runs both clients against both daemons with a simulated provider. A rejected sign-in preserves the previous grant. After successful renewal, listing devices triggers a refresh on the daemon. The test checks the refresh value sent to the provider, the original sign-in time, scopes and profile metadata. Both clients can list devices, and only the writable profile can pause playback. The hub omits the refresh token from its response to the client.

[Falco sign-in](../tests/falco-auth.ts) runs both with injected failures and with the standalone CLIs against a loopback HTTPS provider. It checks organization selection, password and two-factor prompts, token rotation and the saved grant. Malformed account details or organization labels must fail before saving a new profile. A failed membership check during renewal must leave the previous grant intact and skip revocation.

[Falco and Revolut hub renewal](../tests/falco-renewal.ts) covers all four Rust and Bun client and daemon combinations. A rejected Falco password or an unreadable organization name leaves the profile unchanged. A successful two-factor sign-in updates the organization name and both tokens in the encrypted vault. Revolut directs the user to renew on the hub. Both services keep refresh tokens on the hub, and Revolut also withholds the private key.

[Falco hub checks](../tests/falco-profiles.ts) compare all 16 service commands through both clients and both daemons. The [billing cases](../tests/falco-cli.ts) cover customers, invoice previews, draft creation, credit notes, deletion and delivery through a simulated provider. The [document cases](../tests/falco-peppol.ts) compare downloaded XML, PDFs, sync manifests, Peppol imports and payment updates. Both suites check that read-only profiles and keys allow reads and previews while blocking writes.

[Revolut CLI checks](../tests/revolut-cli.ts) cover 17 service commands and five profile commands locally. Both clients also run all 17 service commands through each vault daemon with a simulated provider. The checks compare receipt bytes and permissions, distinguish transfers between owned accounts from external payment drafts, and confirm that read-only keys and profiles prevent writes. A profile outside the key’s scope must fail before contacting the provider.

[Kite sign-in](../tests/kite-cli.ts) checks that setup and renewal leave the encrypted vault unchanged when the account email cannot be converted to text. A truncated device challenge or an unusable polling interval stops the client before its first poll. Valid replies can contain unused metadata with isolated UTF-16 escapes or nesting beyond the normal decoder limit.

[Kite hub renewal](../tests/kite-hub.ts) runs both clients against both daemons with a simulated Kite server. It verifies that a refusal or an unusable email leaves the profile unchanged and that a successful sign-in replaces the account under the same name. The test moves a document by workspace ID, by name and back to the inbox. Each move is checked through a separate `kite organize` command. Read-only profiles can list workspaces and documents, and their move attempts stop before contacting Kite.

[Kite commands](../tests/kite-profiles.ts) compares all 39 commands against a simulated Kite provider through both vault daemons. It checks JSON output, provider requests, exported bytes, canvas edit versions and write denials for both read-only keys and read-only profiles. The provider returns fixed examples and does not persist edits.

[Discourse and Elastic hub checks](../tests/forum-elastic-hub.ts) compare 14 imported profiles and 144 operations across the Bun and Rust clients and hubs. They check Latin-1 credentials, invalid headers, redirects, provider errors and streamed responses. Read-only keys allow search and ES|QL over POST and block writes before they reach the provider.

[Imported Notes, Memory and Kite profiles](../tests/imported-servers.ts) compare 48 status rows and 39 local commands with a simulated provider that can accept or reject the same credentials. Both clients connect to both hubs for 72 operations using scoped keys. The checks cover all seven Notes commands, Memory search and Kite workspace listing. The read-only key blocks note creation, updates and deletion before a request reaches the provider.

[Memory](../tests/memory.ts) runs all five commands with a writable profile, a read-only profile and a read-only key. Both clients use both daemons. They compare provider requests and results for searches, entities, episode lists, additions from stdin and deletion with and without retained facts. A denied addition or deletion must send no provider requests.

[Pagerio](../tests/pagerio.ts) checks delivery through both daemons using a simulated pager. The checks compare text and JSON output, verify the idempotency key and count requests on success, rate limits and server errors. Neither a read-only key nor a read-only profile can send a page.

[Secrets](../tests/secrets-profiles.ts) exercises all six commands through both daemons. Each client writes a synthetic value from stdin, imports two entries, reads them back through a child process and removes the entries. The test reopens the encrypted vault to check the stored values. It also checks that writes denied by a read-only profile, a read-only key or a key without profile management leave the values unchanged. The daemon can still record key usage.

[Recommand profile checks](../tests/recommand.ts) compare setup, `whoami` and `playground show` when a provider omits fields or returns unexpected team data. The tests decrypt both disposable vaults and verify that failed setup leaves no profile, an omitted team ID stays absent and an explicit null ID stays null. Ten additional setup comparisons check which company becomes the default and when an unusable name stops setup. Eighteen invoice previews compare ambiguous or malformed company lists in text and JSON. Each stops after a single company lookup, before requesting a customer or sending an invoice.

[Recommand hub checks](../tests/recommand.ts) replay all 64 service commands with a management key and a scoped read-only key across all four Rust and Bun client and daemon combinations. Each run creates a remote profile and checks its dashboard status. The suite compares provider requests, idempotency keys, CLI output and downloads with the local Bun results. It checks that denied writes make no provider requests and that read-only Peppol lookups still work over POST. All deliveries go to a simulated provider inside Docker.

[MeTube server checks](../tests/metube-server.sh) compare the standalone clients against MeTube 2026.12.25 with yt-dlp 2026.12.12. The 16 comparisons cover profile setup, all six commands, requeueing, filename collisions and automatic removal. The test compares final progress because a short download can finish between polls. It verifies the SHA-256 digest of each saved file against a silent video generated inside the server container. With `DELETE_FILE_ON_TRASHCAN=ask`, the test also verifies that the files disappear from the server. No external video site is involved.

[Active MeTube queue checks](../tests/metube-queue.ts) run in the same Docker suite. Both CLIs follow a real job through each vault daemon after `get --no-wait`. The video source releases the remaining bytes only after both clients report progress. The test checks the final status, compares the saved bytes for a read-only fetch with `--keep` and a writer fetch without it, then starts another job. A read-only key cannot cancel that transfer. Once a writer cancels it, both watchers must exit with matching `NOT_FOUND` diagnostics.

[MeTube hub checks](../tests/metube.ts) run all six commands across both clients and hubs using an imported profile. The 56 comparisons cover scoped keys with and without write permission. A read-only key can fetch a file with `--keep`. Fetching without that flag would delete the server copy, so both clients reject the command before contacting MeTube.

[SQL setup checks](../tests/sql-prompts.ts) drive both interactive clients against disposable PostgreSQL and MySQL databases with special characters in the user, password and database names. Each client queries the profiles saved by both implementations. The checks cover explicit password precedence, the default port, and environment password fallback for PostgreSQL, MySQL, `mysql2` and `mariadb` URLs. The two MySQL aliases use the MySQL server. The test decrypts the saved profiles to confirm that environment passwords stay out of the vault.

[SQL hub checks](../tests/sql-hub.ts) run both clients against both daemons with PostgreSQL and MySQL in [the Docker database suite](../tests/servers.sh). They compare remote setup, dashboard connection status, query output, errors and exit codes. They verify stored rows after denied writes, toggle read-only access through the dashboard, and check that scoped access follows a rename and ends on removal.

### Dashboard status

The [mixed report test](../tests/mixed-report.ts) holds a Memory health check open while the dashboard reads a Secrets profile, lists accounts and deletes a later profile. Both daemons retain the initial report order and show the deleted profile as missing credentials. The test compares counts across 128 stored profiles and checks the remaining encrypted vault contents after the edit.

[First-run dashboard checks](../tests/dashboard-start.py) open an empty vault in Chromium and compare all 33 setup dialogs and their copy buttons with the Bun command catalog. The Rust CLI adds Secrets and SQLite profiles to a Bun hub, then the suite repeats with the implementations reversed. The browser checks both profiles together, shows the repair command when the SQLite file is missing and retests after restoration. After an owner edits the description, the other daemon opens the same encrypted vault. Both CLIs verify the description, read-only flag, stored secret and SQLite query result.

The same suite opens 33 profiles with missing credentials on each daemon. Chromium compares the displayed command with the Copy button and checks that shell quoting preserves a name containing spaces, an apostrophe, Unicode, `#`, `+` and `%`. A simulated Companion bridge receives all 33 setup actions and the 20 supported sign-in actions. The other 13 services keep their setup commands. Revoking permission before a click suppresses the sign-in callback. The encrypted vault stays byte-for-byte unchanged. These checks cover the dashboard side of the bridge. They do not launch the desktop app.

[MCP CLI comparisons](../tests/mcp-cli.ts) cover tool responses that contain isolated UTF-16 units, as can happen when a server truncates an emoji. The suite compares text, JSON, raw output and combined flags over HTTP and server-sent events. It checks that JSON preserves escaped units in keys and values, that terminal text uses replacement characters, and that progress notifications, nested resources and error messages match Bun.

The same suite compares outgoing JSON-RPC requests after merging stdin, inline JSON, files and typed flags. It distinguishes isolated UTF-16 units from literal backslashes and NULs in keys and values. When a legacy session expires, the test checks that the renewed session sends the identical request body.

[Python MCP SDK checks](../tests/mcp-server.sh) run a [FastMCP inventory service](../tests/mcp-server.py) using SDK 1.30.0. The suite compares 18 CLI results per transport, including generated help, typed array and boolean flags, JSON on stdin, structured results, error handling, refresh and removal. The stateful event stream server allows only one active session to check that each CLI releases it. A second run uses stateless JSON responses. For each transport, both clients use scoped keys from both daemons. After each denied or successful write, the other client reads the server value to verify the result.

[Python MCP client checks](../tests/mcp-client.py) use the same SDK to initialize, ping, list tools and call `install_agentio` on both daemons. They run before unlock, after unlock and after relocking. Each hub returns its own `/install.md` contents. The test compares discovery metadata after accounting for the temporary addresses and one intentional difference. Bun advertises the stored inventory service in public instructions. Rust omits it. Both authenticated dashboards show the service after unlock. The test reads the instructions without running them.

[Browser renewal checks](../tests/dashboard_renewal.py) use a loopback MCP server and OAuth provider. One CLI creates a read-only profile and the other renews it, first with Bun as the creator and then with Rust. Chromium follows the redirect to each CLI’s callback listener. Declining consent preserves the previous grant, which the test uses for a read. After the provider revokes that grant, the dashboard shows a failed check and a shell-quoted repair command. A callback without a code leaves the vault unchanged. After successful renewal, the dashboard retests the profile and both CLIs can read. The provider records every tool call so the test can confirm that neither CLI sends a write.

[Local dashboard checks](../tests/local-dashboard.ts) compare 26 ChatGPT, Claude, Secrets and SQLite profiles in a single encrypted vault using both injected endpoints and standalone daemons over loopback HTTPS. Both daemons run a report without validation, a full check, individual checks and another full report. The test compares the status rows, requests to a loopback OAuth provider and decrypted results. It checks that fresh grants stay unchanged, successful renewals persist and rejected renewals leave the original grant intact. A null refresh token retains the existing token. An explicit false value rejects the exchange. A returned array keeps its JSON type in the vault and remains private to the hub. After refresh, ChatGPT reports the updated email and Claude reports the account sign-in type.

The [background refresh checks](../tests/local-dashboard.ts) start both daemons locked and unlocked, then open each saved vault with the other implementation. Across the two accounts, ten successful renewals persist and only the four failed exchanges are retried. The [Claude CLI comparison](../tests/claude.ts) also checks which credential variable reaches the simulated CLI for imported profiles.

[Dropbox bulk renewal](../tests/dropbox-bulk-renewal.ts) uses a simulated HTTPS provider to compare `reauth --all` and terminal selection. It checks automatic refresh, rejected grants, missing credentials and a successful sign-in after an earlier failure. Both dashboards read the opposite CLI’s encrypted vault. Cancelling a second sign-in preserves the first replacement and the cancelled account’s original credentials.

[Spotify bulk renewal](../tests/spotify-bulk-renewal.ts) compares `reauth --all` and terminal selection with five profiles. Both CLIs reuse port 3010 for consecutive callbacks with separate state and PKCE values. The test checks automatic refresh, rejected grants, declined consent, multiline identity errors and missing credentials. After each run the opposite daemon reads the saved vault and checks the profiles through the dashboard API.

[Spotify account output](../tests/spotify-commands.ts) covers imported or returned values that cannot be converted to text. Plain text keeps the rows printed before the first conversion error. JSON retains the original fields, and URI-only mode skips formatting. An unusable display name stops setup and renewal before either can replace stored credentials. Dashboard checks use the ID only when the display name is absent or empty. An imported sign-in date that fails conversion prevents both identity and token requests.

[Spotify dashboard checks](../tests/spotify-dashboard.ts) compare 21 profiles across skipped, full, individual and repeated checks. A local provider records each identity lookup and refresh. The test decrypts the temporary vault to check token rotation, preserved sign-in dates and retry behavior when a refreshed grant fails validation. It also checks that five HTTP errors at the token endpoint leave stored credentials unchanged.

[WhatsApp client and daemon checks](../tests/whatsapp-profiles.ts) run all six commands with both clients against each daemon. A [synthetic phone peer](../tests/whatsapp-peer.ts) implements the Rust worker protocol and the Bun session interface. The checks compare CLI output, worker requests, downloaded bytes and file permissions. They verify that read-only profiles and read-only keys both suppress receipts and prevent sends. The fixture never connects to WhatsApp or pairs a phone.

[WhatsApp session checks](../tests/session-api.ts) compare aggregate dashboard status and a single profile with missing session state. [Worker queue checks](../tests/session-queue.ts) exercise the Rust dashboard during an active session command. [Worker exit checks](../tests/session-exit.ts) pause the test daemon while a synthetic worker replies and exits. They verify that the daemon returns a complete acknowledgement or provider error only to the original authorized request. An incomplete reply leaves delivery uncertain. The daemon never retries the send or passes its reply to a queued operation.

[History checks](../tests/whatsapp-history.ts) feed the same encoded WhatsApp history packets to Bun and Rust to compare contact names, phone mappings, chat order and message visibility. The [worker restart test](../session/src/history_tests.rs) checks that the encrypted archive preserves names and mappings across restarts. For standalone phone mappings, the fixture passes a `pnForLidChat` action through Baileys and writes the same pair through the Rust SDK’s persistence API. It compares reads by either ID, contact search and conversation summaries. The test starts after the SDK receives the mapping and does not exercise delivery from a live phone.

The worker on main retains hosted WhatsApp accounts (`@hosted` and `@hosted.lid`) separately from phone and hidden IDs with the same digits. The 186 history comparisons include lookup by saved name, unread counts and group receipt recipients. For both hosted address types, the fake socket verifies the destination selected by a saved name and by a phone lookup that returns a device suffix.

The archive also keeps `@bot`, `@msgr`, `@interop` and `@call` conversations. The tests compare these histories with Bun and check that broadcast and newsletter messages stay out of the conversation list. The CLI still rejects these raw addresses and raw hosted addresses as typed destinations. The offline restart test reopens the encrypted archive through the worker executable and reads a hosted chat and a bot chat by name. Live delivery remains unverified.

For two contacts with the same saved name, the test compares a Baileys contact removal patch with the Rust SDK’s removal event. Both clients keep the archived name and reject an ambiguous send before and after the archive reopens. The fake socket records no send. A subsequent rename makes both contacts individually identifiable again.

The history test also checks that unrelated chats remain separate after a restart. A hosted receipt stops the search for a phone number before an older receipt can link the wrong account. A sync record with reversed phone and hidden ID fields is ignored. A later group message can still establish a valid link with either address as the primary participant. These changes came after v3.61.2 and do not undo earlier merges.

[Google status and renewal](../tests/google-dashboard.ts) compares both the CLI and the dashboard for all nine Google services. The local provider accepts replacement access tokens and rejects the original ones. The comparison covers missing access tokens, missing expiry dates, fresh and stale grants and revoked authorization. It checks request order, status rows and the decrypted vault after each report, including whether a temporary Google SDK renewal changed the saved grant.

[Google bulk renewal](../tests/google-bulk-renewal.ts) tests all nine services in a single vault. Tasks refreshes automatically. A declined Gmail sign-in, a rejected Docs exchange and a missing Sheets email leave three profiles for the opposite CLI to retry. The test compares consent scopes, request order, account names, Drive access, both credential formats and the final dashboard report. It checks that a third pass prompts for nothing and leaves the encrypted file unchanged. Both clients use port 3000 throughout the run and repeat on port 3001 while the first port is occupied.

The [offline HTTPS run](../tests/private-ca.sh) uses the standalone Rust CLI and the pinned Bun source. The setup and renewal suites substitute a [test desktop registration](../tests/google-registration.ts) for Bun and pass matching client settings to Rust. The dashboard suite runs without this substitution. Docker maps the OAuth, Gmail, Tasks, Chat and shared Google API hosts to a local server. The dashboards skip validation without contacting the provider or changing the vault, run a full report, check all 45 profiles individually and repeat the report. The test compares the requested hosts, paths and queries and verifies that the follow-up checks leave the renewed vault byte-for-byte unchanged.

[Concurrent Jira refresh](../tests/provider-rotation.ts) holds a loopback HTTPS response open while five additional readers wait. Both daemons share a successful exchange, retry once after a denial, allow a different profile to refresh and preserve an owner’s description edit. An explicit `refresh=false` read still returns the stored access token during the exchange.

Rust also checks a local `jira projects` command and a hub request sharing a vault, with each starting first. A replacement grant wins over a late provider reply. Locking the vault cancels pending reads, and unlocking before the reply arrives does not restore the cancelled write. Both daemons then reopen the Rust vault and the test checks that the saved rotations and profile edits survived.

[Background refresh across six providers](../tests/provider-keepalive.ts) runs both standalone daemons against loopback HTTPS endpoints for Jira, Confluence, Dropbox, Falco, Revolut and Spotify. Of 42 read-only profiles, 22 refresh successfully, eight stay fresh, six have no credentials and six are denied. The test compares provider requests, daemon outcomes and decrypted vault contents. It includes imported array values, large grant replies and profiles inside the ten-minute hub refresh window. Both locked and unlocked starts are covered. When either daemon reopens the other’s vault, only the six denied profiles make another request.

[Google background refresh](../tests/google-dashboard.ts) compares both daemons with 54 read-only or unconfigured profiles across all nine Google services. Each daemon starts locked and unlocked, then reopens vaults written by both implementations. The first pass refreshes nine accounts inside the ten-minute hub buffer, leaves 27 fresh, skips nine without credentials and logs nine revoked grants. On restart only those nine failures reach the simulated provider again. The test compares request order, operator reports and decrypted vault contents. It normalizes new expiry timestamps after checking that each advanced.

[Account status](../tests/account-status.ts) compares both daemons against the same local providers for GitHub, Slack, Dropbox, Spotify, Revolut, Jira, Confluence, Falco, Jev, Picsi and Higgsfield. It checks all 289 profiles individually and in aggregate reports with and without validation, for 867 dashboard rows. It also compares 1,734 CLI status rows across local and hub connections. The tests compare the provider requests as well as the returned rows. Jira and Revolut checks cover valid nested metadata with out-of-range numbers and malformed replies that must still fail validation. The test explicitly checks one difference for malformed Higgsfield credentials. Rust omits the account label when there is no separator between the public ID and secret.

The same account checks run over offline HTTPS with the standalone CLIs and daemons. They compare provider hostnames, paths, request bodies and account details, including Unicode names and trailing whitespace. For same-origin redirects the tests verify that HTTP 303 switches a POST to a GET and HTTP 307 preserves the method and body. Both Picsi clients reject either redirect before making a second authenticated request. The fixture uses accounts that need no renewal and checks that every report leaves the encrypted vault unchanged.

[Imported MeTube profiles](../tests/metube-profiles.ts) compare individual and aggregate dashboard checks, CLI status and history requests for 11 saved profiles. The local server checks the request path and Basic authentication header. The test verifies that reads leave the encrypted vault unchanged.

[Offline status](../tests/offline-status.ts) compares dashboard reports for unreachable providers, SQL connection diagnostics, older account formats and incomplete profiles. [Profile probes](../tests/profile-probes.ts) check Discourse, Elastic, Kite, Memory, MeTube, Notes, Pagerio and Recommand against local providers. They compare aggregate reports, 58 individual dashboard checks and the requests each check sends. The individual cases include denied requests, rate limits, unavailable servers, empty replies, a JSON byte order mark and ten variations of Recommand team metadata. Pagerio receives only the invalid JSON probe used to check a pager URL without sending a page. [Built-in status](../tests/builtin-status.ts) compares capabilities and missing or blank credentials across all 33 services. These tests exercise the daemon HTTP API using disposable vaults and do not authenticate with live accounts.
