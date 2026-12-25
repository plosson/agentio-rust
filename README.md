# Agentio in Rust

This is an in-progress port of Agentio 3.61.1 at `c7b5aa88176bb0261546d1efd152cd8000030854`. The [original TypeScript tree](https://github.com/plosson/agentio/tree/c7b5aa88176bb0261546d1efd152cd8000030854) is the reference implementation. The Rust executable has its own parser, vault, daemon, client, plugin registry and service implementations.

## Docker

Run from the repository root. The standalone build uses the checked-in command catalog. It builds two Rust binaries, the CLI and the daemon’s WhatsApp worker. The worker uses SQLCipher and OpenSSL. Its separate Cargo project keeps the SQLite versions used by SQLx and the WhatsApp SDK independent. The final image uses Debian and includes both executables. No host configuration or host binaries are mounted.

```sh
docker build --target standalone -f Dockerfile -t agentio-rust .
docker run --rm --network none agentio-rust --help
```

For a disposable local session, use synthetic data. The example runs the entire sequence in one container and discards its vault on exit.

```sh
docker run --rm --network none --entrypoint sh agentio-rust -ec '
  export AGENTIO_PASSPHRASE="disposable example passphrase"
  r=/usr/local/bin/agentio
  "$r" vault init --no-migrate
  "$r" secrets profile add --profile demo
  "$r" secrets set EXAMPLE sample
  "$r" secrets get EXAMPLE
  "$r" usage --by profile --json
'
```

To package the two Linux binaries for the Docker builder’s architecture, run the following command. The `release` target exports both executables and a SHA-256 manifest to `dist/`. It enables automatic updates in the CLI. The `release-test` target checks the exported files in a clean Debian image.

```sh
docker build --target release --output type=local,dest=dist .
docker build --target release-test -t agentio-release-test .
docker run --network none --rm agentio-release-test
```

The optional `compatibility` target adds Bun for explicitly trusted external JavaScript and TypeScript plugins. Both images run the same Rust CLI and WhatsApp worker. Neither image contains the upstream CLI. The reference source is used only for comparisons and catalog generation.

```sh
docker build --target compatibility -t agentio-rust-compat .
```

## Architecture

- `catalog.ts` registers the reference CLI during a Docker build. `catalog.json` contains public command metadata, help, examples and the complete argument signatures. Rust uses these to parse the CLI and render documentation. The catalog describes the upstream interface. Matching help output alone cannot establish behavioral parity.
- `cli/routing.rs` resolves aliases, nested command groups and implicit help for built-ins, external plugins and MCP tools. A missing subcommand prints group usage to stderr and exits with status 1. Explicit help goes to stdout and exits successfully. The argument parser distinguishes help flags from option values and literal arguments following `--`.
- `store.rs`, `crypto.rs` and `vault.rs` handle encrypted vault data, atomic writes, import, export and the local pointer. On first initialization, the CLI migrates legacy config and same-machine tokens unless you specify `--no-migrate`. It preserves the original files after writing the vault and leaves existing backups untouched during migration. Interactive setup retries invalid locations and weak passphrases before confirmation. A separate lock serializes Rust writers. Vault initialization, switching and passphrase rotation release that lock during prompts. If another command switches vaults while confirmation is pending, the CLI aborts the pending operation. Do not mix concurrent TypeScript and Rust writers. Linux passphrase persistence uses a private file. On macOS, the CLI uses a Keychain account scoped to the configuration directory and falls back to a private file. The Keychain protocol has only been tested against a simulated security tool in Docker.
- `vault export` takes a snapshot before asking which profiles to include. Use Space to toggle choices and Enter to confirm. With `--all` or piped input it exports every profile. `vault import --merge` keeps existing entries. Replacing profiles keeps machine settings and removes obsolete API key scopes. `vault clear` empties the vault. `vault reset` deletes the vault file, pointer, stored passphrase, passkeys, legacy backups and the adjacent usage database.
- `cli/setup.rs` handles typed setup questions for the external SDK and native services including SQL, Dropbox, ChatGPT, Claude, Kite and Recommand. It checks explicit flags and interactive answers against the same rules. When input is piped, ChatGPT and Claude use the default sign-in method unless you specify a method or key. This leaves the first input line available for the sign-in response.
- `plugins.rs` resolves a local or remote profile and invokes the service with its effective read-only policy. Profile setup targets local storage or a scoped hub. OAuth plugins declare the fields to omit when giving credentials to remote clients.
- `profiles/listing.rs` reads credentials only for services that register extra details for `<service> profile list`. Each local read records a usage event. Hub reads run in batches of up to 16. The CLI sorts rows using ICU collation and prints every row before applying `--strict`. A hub response of `NOT_FOUND` leaves the profile without stored credentials for display. Other failures appear on the affected row. The global `profile list` reads only profile metadata.
- `lifecycle.rs` applies the same token renewal rules to native services, external plugins and MCP. Local commands refresh within five minutes of expiry. The hub uses ten minutes. The CLI and daemon coordinate refreshes with a lock per service and profile. Unrelated vault writes can continue during network calls, MCP tool execution and validation. Before saving a refresh, both check that the vault, profile credentials and MCP definition still match. Local status checks retry a failed validation once with a forced refresh when supported, unless validation already requests reauthentication. A remote status check leaves refresh to the hub.
- `keys.rs` manages keys for both the CLI and dashboard. Both accept legacy profile-management permissions and return the current permission names. The hub checks the previous token when displaying a replacement request and again at approval. Rotating or revoking that key while approval is pending removes the replacement link.
- `daemon/transport.rs` handles HTTP connections with Hyper on a Tokio thread. Slow uploads and downloads leave the vault loop free to handle other requests. The transport allows 512 connections and queues up to 128 complete requests. The hub uses a 255-second idle timeout for request bodies and waits up to 255 seconds for a handler to reply.
- `daemon.rs` serves the hub on all IPv4 interfaces by default (`0.0.0.0:7890`), matching Bun. For local-only access, run `agentio daemon start --host 127.0.0.1`. Flags override `AGENTIO_DAEMON_HOST` and `AGENTIO_DAEMON_PORT`. Use port 0 for an available port. The private `daemon.json` record contains the local owner token for the current process. Protect it like the vault passphrase. The daemon starts locked unless `AGENTIO_PASSPHRASE` is supplied and verified. `daemon/admin.rs` handles passphrase sessions, device approvals, key administration, profile edits, credential checks and usage reports. `login.rs` polls for the result. `usage.rs` stores credential-use metadata in SQLite beside the vault, including failures for authenticated requests. Keys with profile-management permission can store and rename profiles for services whose plugins are absent on the hub. Existing profiles still require the appropriate scope. Only the dashboard owner can remove orphaned credentials through the profile API. The hub records the API key’s last use at most once per minute. A scoped `GET /v1/profiles/{service}/{name}` checks credential freshness and returns only the status and effective read-only flag.
- `sql.rs` uses SQLx for PostgreSQL, MySQL and SQLite. Supply a connection URL at the hidden prompt or use `sql profile add --interactive` for separate fields. Setup tests the connection with `SELECT 1`. As in Bun, adding a SQLite profile can create the database file even when the profile is read-only. Read-only server queries use a dedicated read-only transaction. SQLite uses query-only mode and executes only the first statement. As in Bun, SQLite integers are displayed with JavaScript number precision. Cast large IDs to text for exact output.
- `secrets.rs` manages encrypted key/value profiles locally and on the hub. Omit the value in `secrets set KEY` to type it at a hidden prompt or pipe it on stdin. The local vault is unlocked for other writers during input and rechecked before saving. Concurrent hub edits replace the full profile, so the last write wins. Listing shows names unless you use `--reveal`. Use `secrets exec -- command args...` to overlay the profile on the inherited environment.
- `dynamic.rs` builds help, profile options and the command index for external plugins and stored MCP services. The CLI lists built-ins first, followed by external plugins and then visible MCP services. The hub rejects new MCP definitions that reuse an installed plugin’s name. If an existing definition conflicts with an installed plugin, the installed plugin handles profile setup, renewal and validation. Safe mode skips external and stored plugins for local and remote CLI profile commands. An external plugin takes precedence over a stored service with the same command name.
- `mcp/` discovers tools over Streamable HTTP, persists definitions, binds typed flags and enforces access changes on refresh. The CLI includes visible stored services in top-level help, profile arguments, Markdown and JSON docs, and generated skills. Set `AGENTIO_SAFE_MODE=1` to skip loading them. The CLI generates tool help and examples from the saved schema, reuses negotiated protocol versions, prints streamed progress on stderr and renews an expired legacy session once on HTTP 404. Local and hub-backed definitions support public, bearer, header and OAuth authentication. The OAuth flow tries advertised authorization servers in order, requires S256 PKCE and supports pre-registered clients, client metadata URLs and dynamic registration. Reauthentication fetches the latest tool catalog. Local vaults save that catalog and the new credentials together. Hub clients update the catalog using its previous hash before replacing credentials. The hub refreshes expiring tokens and withholds client secrets and refresh tokens. The hub scopes discovery by profile access and checks the previous definition hash before accepting a refresh. Clients cache remote MCP definitions in private files under `cache/mcp`, separated by hub origin. A cache entry is usable only when the current key can see the service and its advertised hash matches the cached definition. It rebuilds incoming definitions in Bun field order and drops unknown metadata before hashing and storage. Remove all profiles before changing a server URL.

- The WhatsApp CLI talks to the session daemon on the local machine or a remote hub. The daemon issues a private local bearer token on startup, supervises a Rust worker per linked device and stops workers when the vault locks. Each worker uses the unofficial `whatsapp-rust` client and encrypted databases below the configuration directory. Renaming or removing a linked profile requires the daemon. On lock, the daemon cancels active operations and gives idle workers up to five seconds to flush their stores. A rename reopens the existing store under the new profile name. A mismatched store key puts the profile in the needs-pairing state until the credentials change or the vault is reopened. Removal requests logout and deletes the encrypted directory once no profile references it. Keep the matching vault and session files together. A vault export alone cannot restore the database. Existing Baileys sessions require pairing again.

### Profile status and hub credential maintenance

`agentio status` prints each profile as soon as its check finishes. An interactive terminal shows progress on stderr. Use `--no-test` to skip validation or `--json` for one complete report. Both options suppress the progress indicator.

The daemon checks idle credentials on unlock, then waits 168 hours after each pass by default. Set `AGENTIO_KEEPALIVE_HOURS=0` to disable these checks or choose an interval from 1 to 336 hours. Positive values are clamped to this range. Invalid or negative values use the default. Keepalive visits profiles in the same service order as `profile list`, one at a time, and only refreshes stale credentials. The hub runs up to 16 on-demand exchanges concurrently. Refreshes for the same profile run in order, including scheduled checks. An unrelated profile or health probe can proceed during a slow exchange. Before saving, the hub verifies that the requesting key still has access. A revoked key cannot receive the result. The daemon checks the original credentials and service definition before writing a replacement. Locking stops the pass and prevents late results from being saved.

The Rust daemon watches the selected vault path as well as the file. Changing the selection with `vault set` locks the daemon, ends browser sessions and discards pending device approvals, even if both vaults use the same passphrase. Unlock the new vault from the dashboard. The daemon checks the selected path again while holding the writer lock before saving a refresh, pairing, passkey or profile update.

In JSON mode the daemon writes operational logs to stderr and emits `listening` and `stopped` events on stdout. SIGINT and SIGTERM stop the scheduler, give active session workers up to five seconds to finish, and remove this process’s daemon record.

Use `agentio profile reauth <service> [name]` for one profile. On the vault host, `agentio reauth` shows a checklist of invalid profiles and profiles missing credentials. All start selected. With `--all` or without a terminal, renewal proceeds for all of them without showing the checklist. Remote operators need permission to manage profiles. The plugin registry selects the renewal hook before the CLI requests stored credentials. Services without a hook print manual setup instructions and skip renewal. Renewal reads the old credentials without attempting a refresh and replaces only an existing profile. For dynamically registered MCP clients, remote renewal obtains a new registration because the hub retains the old client secret.

### Browser administration and connecting machines

The hub redirects `/` to `/ui`. Its Rust HTTP handlers embed the original MIT-licensed browser interface, styles and icons from the pinned Agentio version. The browser runs ordinary JavaScript. The checked-in `src/daemon/ui/model.js` is the upstream browser model with TypeScript types and exports removed. The standalone daemon requires no JavaScript runtime. Each response authorizes the embedded script and stylesheet with a fresh nonce.

Hub audit lines include the operation, key ID and name, service, profile and outcome. A WhatsApp profile name can be a phone number, so keep these logs private. Credential reads also report whether the hub refreshed the credentials. With `daemon start --json`, these lines go to stderr so stdout stays available for lifecycle events. Session operations report their final outcome after the worker responds. Profile edits and session operations do not increment credential usage.

The hub uses the socket peer for address limits. Set `AGENTIO_TRUSTED_IP_HEADER` only behind a trusted proxy that controls that header and prevents direct access to the hub. The hub uses the last nonempty comma-separated address and groups IPv6 clients by /64. Each address has separate one-minute limits for failed API authentication (5), device login requests and polls (40), unlock attempts (5) and passkey sign-in options (30). Ten wrong passphrases across the hub exhaust the shared one-minute passphrase budget. Passkey sign-in remains available. Valid API keys have independent limits, by default 120 requests per minute.

`agentio usage` reads `usage.db` beside the configured vault without unlocking it. The database contains profile, service, command, machine and key names. Keep it private alongside the vault. Recording is best effort. Set `AGENTIO_DEBUG=1` for a warning when a write fails. A daily check on write prunes events older than 90 days. If SQLite reports corruption or an invalid database during initialization, the CLI preserves the original as `usage.db.corrupt-<timestamp>` and starts a fresh database.

The dashboard lists profiles, machines, pending sign-ins and usage. Its daily chart and machine, profile and command totals share one 30-day window and one SQLite snapshot. Up to 16 dashboard status reports can run concurrently. Each report checks profiles in order, releases the vault lock during network calls and retries a failed validation once if a forced refresh returned new credentials. Signing out or locking the vault cancels pending reports and prevents late refresh results from being saved. It shows public account details and service links after sign-in. Browser sessions expire after 30 idle minutes. As in Bun, the browser sends the session cookie to all paths on the hub host. Use a dedicated hostname when reverse proxying the hub. Signing out ends the current session. Locking the vault ends all sessions. The Docker suite opens the interface in headless Chromium and exercises the connection instructions, profile checks and edits, scoped machine approval, usage charts, navigation and locking.

The public `/install.md` guide and `/mcp` discovery endpoint work while the vault is locked. The endpoint exposes a single read-only `install_agentio` tool. It returns instructions for installing the Rust CLI with Cargo and connecting to this hub. It does not install software or grant access. A user still needs to approve the machine. Stored MCP definitions and profile credentials are excluded from public discovery. The Cargo command installs the client. A hub hosting WhatsApp also needs the separate session worker.

## Native scope

Implemented service handlers include ChatGPT, Claude, Confluence, Discourse, Dropbox, Elastic, Falco, GitHub, Google Calendar, Chat, Docs, Drive, Gmail, Sheets, Slides, Apps Script, Tasks, Higgsfield, Jev, Jira, Kite, Memory, MeTube, Notes, Pagerio, Picsi, Recommand, Revolut, RSS, Secrets, Slack, Spotify, SQL and WhatsApp. Each handler still needs broader comparison against the reference. Tests use synthetic inputs and loopback fixtures, without live service accounts.

Recommand setup verifies the API key and records whether the team uses a playground, the Peppol Test Network or the live network. A team with one company gets a default company. With several companies, pass `--company` with an ID or a unique VAT or enterprise number.

Live sends and deletion of companies or documents require `--yes`. A send with `--dry-run` submits the document to Recommand for generation without delivering it. Raw XML cannot use that option. For numbered invoices and credit notes, the client derives an idempotency key from the company, document type and number. A failed send is never retried automatically. If the outcome is uncertain, check the document list before deciding whether to retry.

Docker comparisons use separate synthetic vaults and a loopback API for Recommand. They check setup, company and team collections, Peppol lookups, pagination, document numbering, attachment bytes, email options, delivery errors and webhook secret masking. No live Peppol deliveries are exercised.

Higgsfield checks a profile key by looking up a nonexistent request. Both `estimate` and `run` upload local media found in the request body, including nested values. Each distinct path is uploaded once per command. Retries reuse the same submission key. The local `list` command reads the last 500 requests recorded for that profile on this machine. Downloads use HTTPS, check all destination names before starting and save each complete file without overwriting existing files.

Claude artifact commands use the artifact MCP endpoint directly with a subscription or account OAuth token. Updates and edits check the base revision and preserve visibility. Downloads verify the revision before saving and can use paginated text when the service refuses a bulk file. If a write cannot be confirmed, check `claude artifacts info` or `claude artifacts list` before retrying. The client never retries a write automatically.

Jev accepts state from stdin or `--state`. It sends JSON objects and arrays as structured data and other input as text. For scripts, `jev yesno` exits with 0 for yes, 1 for no, and at least 2 for errors. Profile setup and validation each send one short question to check the API key and model.

RSS supports RSS, RDF and Atom feeds. It follows redirects, discovers feeds through HTML alternate links and common feed paths, and supports article limits and date filters. Docker comparisons check the discovery requests as well as the displayed articles and errors.

Pocket Pager treats the pager URL as a secret. Profile setup and status checks send a malformed JSON probe that checks the URL without paging anyone. If you enable restart notifications in the hub settings, the hub saves a copy of the URL outside the encrypted vault in `passkeys.json` with owner-only permissions. This lets a locked hub send one page on startup. Clear the setting to remove that copy. The dashboard can send up to 16 concurrent test pages while the hub continues to serve other requests. Logging out or locking the vault stops the browser from receiving a pending result. It cannot recall a page already sent. The `boot-page` log records the outcome and, on failure, the stage and error code.

MeTube tracks queued links by server key and timestamp. Use `get --no-wait` to queue a link and `status --follow` to watch its progress. By default, `get` and `fetch` save finished files to `~/Downloads` and remove them from the server after each successful save. Use `--keep` to preserve the server copy. Files stream into temporary files in the destination directory. A name collision gets a numeric suffix, and an interrupted copy leaves the server file available for retry.

Elastic profiles can hold Elasticsearch, Kibana and Elastic Cloud connections together. Setup checks each configured endpoint before saving the profile. Read-only profiles allow search and ES|QL queries, and restrict raw requests to GET and HEAD. The CLI asks for confirmation before deleting a document unless you pass `--force`. For bulk requests, `--body -` preserves the trailing newline on stdin.

Notes uses the Apple Notes API on a Mac. Setup checks the server platform and then lists folders to verify the API key. The CLI accepts Markdown, HTML and plain text, infers the format from file extensions and reads stdin only with `--file -`. To move a note without replacing its body or changing its checklist, use `notes update <id> --folder <name>` by itself. The native Markdown renderer uses pulldown-cmark with adjustments for the reference HTML. Unusual Markdown may render differently.

Memory profiles connect to Graphiti with a bearer token supplied through `--token-stdin`, `AGENTIO_MEMORY_TOKEN` or a hidden prompt. When you run `memory forget`, the CLI scans recent episodes in one group and checks whether other documents support each fact. It keeps shared facts and asks for confirmation before deleting anything. Use `--scan` to change the search window or `--keep-facts` to remove only episodes. Failed deletions appear in the report and cause a nonzero exit. The client retries temporary gateway failures for reads and deletes, but never resubmits a queued message.

Discourse profile setup accepts a forum hostname or an HTTP(S) URL. It assumes HTTPS when the scheme is omitted and keeps the forum path for sites served under a prefix. It validates the API key and username against the categories endpoint before saving the profile. A category filter accepts an exact slug or a case-insensitive category name.

Confluence uses the v2 API for spaces, pages and footer comments, and the v1 API for CQL search. Page and comment writes accept plain text and escape it for Confluence storage. `confluence update` reads the current version and status before writing. It keeps the title unless you supply `--title` and reports version conflicts without retrying the write. When the requested view or document format is unavailable, `confluence get` uses the storage body if present.

Jira search follows continuation tokens up to `--limit` and accepts `--limit all`. Truncated results include a token for `--page-token`. Issue comments and changelogs are read separately in pages of 100. Jira retries HTTP 429 and 503 up to four times, respecting `Retry-After` up to 30 seconds. For writes, a lost connection leaves the outcome uncertain and does not trigger an automatic retry.

GitHub Actions installation and removal operate on `AGENTIO_KEY` and `AGENTIO_CONFIG` in that order. Installation encrypts each value with the repository public key. If the second operation fails, the first change remains in place. Docker tests use disposable keys and verify that the Bun client can read an export produced by Rust. No test writes to a real GitHub repository.

Dropbox setup uses an app key and the code Dropbox displays after browser authorization. Uploads through 150 MiB use one request. Larger uploads use 8 MiB chunks and a separate commit. Folder downloads produce ZIP archives. `dropbox delete` asks for confirmation unless you pass `--force`. Docker comparisons cover all 11 file and account commands, read-only profiles, OAuth exchange and refresh.

The nine Google services share OAuth handling. A routine refresh keeps the current refresh token and uses the existing scope if Google omits it. Signing in again replaces the previous grant, including when the new account returns no refresh token. A revoked grant prompts reauthentication. Docker tests compare validation requests, OAuth scopes, token responses and saved credential fields against Bun with a loopback server and synthetic accounts.

Google Chat refreshes the workspace directory after 24 hours. An incremental refresh applies additions, changes and deletions. If the sync token is rejected, the client fetches the complete directory. The private cache is scoped to the signed-in email address. Use `gchat directory refresh` to force a full sync.

`gchat attachments` reads one page at a time and downloads up to four files concurrently. The JSON and CSV manifests preserve message order and include individual failures. A partial export returns exit code 1. Use `--dry-run` to write the manifests without downloading files. An OAuth profile needs Drive read access for Drive attachments. Webhook profiles can only send messages.

Gmail send and draft commands accept inline text, UTF-8 files, piped input and JSON specs. Draft replacement preserves the existing thread and reply headers unless `--reply-to` selects a new target. The Docker suite compares decoded MIME messages with Bun, including mixed and inline attachments. The comparisons normalize random MIME boundaries. No test sends real mail.

Gmail PDF export requires a Chromium-based browser. The browser test image includes Chromium. The standalone image does not. The Rust exporter uses an isolated browser profile, blocks scripts and remote images in the message, and checks for a PDF before replacing the output file.

Gmail label and archive operations accept IDs from arguments or stdin. Use `--dry-run` to check a batch without contacting Gmail. A failed chunk does not stop later chunks. Partial failures in a batch or a multi-item draft or filter deletion return exit code 5. Gmail downloads sanitize filenames and resolve duplicates within a message without regard to case. **Existing files at the resulting paths are replaced.** All attachment requests finish before any files are written.

The Docker suite compares Google Sheets and Slides requests, terminal output and exported file bytes with the Bun client. Fixtures include quoted sheet names, range formatting, resizing, slide titles, speaker notes and read-only profiles.

Apps Script supports project creation, metadata, listing, deletion and file transfer. `gscript delete` previews the target. **With `--force` it calls Drive's permanent delete API.** A pull checks the destination's `.clasp.json` before replacing a different project. A push requires `appsscript.json` and replaces the remote file set. The Rust client skips symbolic links when collecting files and writes downloaded files directly inside the selected directory.

Google Docs checks write access before uploading a Markdown replacement, including when `--force` is set. Without that flag, the CLI reports the number of tabs, distinct pending suggestions and open comments affected by replacement and refuses to overwrite the document. Use `gdocs batch` for targeted edits. An empty pipe with no other input is rejected even with `--force`. An explicit empty string or empty file with `--force` clears the document.

Google Tasks supports list management, completion, reopening, clearing completed tasks, moving subtasks and setting their sibling order. The Docker suite compares Google SDK requests and output with Bun, including missing resources, read-only profiles, piped notes and clearing existing fields.

Google Calendar validates named time zones using an embedded IANA database. Recurring timed events inherit the event or calendar time zone and use the account setting as a fallback. The Docker suite compares requests and output for all nine Calendar operations with the Bun client and Google SDK on a loopback server. It uses synthetic credentials and does not exercise live OAuth or event delivery.

The WhatsApp CLI resolves local profiles from the vault and remote profiles from the hub listing. The daemon owns pairing and messaging. The CLI draws rotating QR codes on stderr or emits JSON events with `--json`. Use `whatsapp chats` or `whatsapp inbox` as aliases for `whatsapp conversations`. Docker comparisons check the requests and output of both CLIs against a loopback daemon, including pairing, typed failures, read-only profiles and file downloads.

WhatsApp has offline tests for encrypted storage, pairing through a simulated phone, access controls and media downloads. Live pairing, message delivery, reconnects and history synchronization have not been verified. The worker links hidden WhatsApp IDs to phone numbers supplied by history sync, address-book updates and live messages. It merges existing messages in the encrypted archive, keeps group receipt addresses and preserves saved and self-reported names separately. Name lookup requires an exact match after folding accents, case and whitespace. Partial matches appear in contact searches and suggestions. A name shared by multiple chats requires a phone number or chat ID. Contact sorting can differ from Bun’s locale order. Live phone-assisted media recovery remains unverified.

When a cached message has a media placeholder without a download reference, the worker requests up to ten history messages before the next cached message or requests the newest message directly from the phone. It waits up to 20 seconds. Recovery sends no chat message or read receipt. New archive entries store the media reference and integrity fields without thumbnails or quoted messages. File downloads have a 100 MiB limit. Expired server files return `NOT_FOUND`. Bulk downloads continue after individual failures and never replace existing files.

The worker retains the 100 most recent messages per chat, including media references. It stores previews, timestamps and unread counts separately so a sync can report more unread messages than the cache contains. **Opening an older Rust archive migrates it in place and removes cached messages beyond this limit.** Back up the encrypted session directory first if you need the older cache. This migration affects the local cache only. It does not delete messages on the phone.

A connected, writable read sends receipts for incoming messages in the requested window unless you pass `--no-read-receipts`. Successful receipts clear the previous unread count. Notifications and phone updates arriving during that request are preserved. Offline and read-only reads send no receipts. Docker tests replay synthetic events from the original Bun session against the Rust archive and compare summaries, message windows and receipt keys.

Session commands run in order per device. A pending download leaves other devices and hub routes available. The daemon checks access before dispatch and again before returning the result. Revocation cannot undo a message already sent. The profile-management permission controls pairing separately from read-only access to messages. A read-only managing key can pair devices but cannot send messages. The daemon commits pairing even if the polling client disconnects. If a linked profile’s device database is missing at startup, the daemon reports `needs_pairing` and leaves the directory untouched. It checks the initiating key and profile again before saving and keeps the outcome available to that key for ten minutes. Ctrl+C cancels the link. A replacement keeps the previous device store until the new credentials have been saved. Dashboard health probes share the device channel with ordinary commands. A delayed probe leaves the HTTP server available.

Native services and external plugins return credentials, a suggested name and an optional summary to the Rust profile host. During local setup the host releases the vault writer lock before prompts and network requests. It reloads the vault before choosing a name, preserves concurrent metadata edits and rejects stale saves if the vault or explicitly selected credentials changed.

JavaScript and TypeScript plugins require Bun on PATH and explicit paths in `AGENTIO_PLUGIN_PATHS`. Use `agentio plugin verify <paths...>` to check the plugin contract, command definitions, arguments and reserved flags. Directories are scanned one level deep for `.js`, `.mjs` and `.ts` files, skipping `.d.ts` declarations. For remote profiles, install the same trusted plugin on both the hub and client. The hub refreshes credentials and removes fields declared private by the plugin. Use only trusted modules. Verification imports and executes module code with your account permissions. Set `AGENTIO_SAFE_MODE=1` to skip automatic loading. Terminal helpers run with the CLI’s input and output streams and without the Agentio token, passphrase or vault key environment variables. For plugin OAuth, Rust reserves a loopback callback before the plugin builds its authorization URL. Browser redirects and pasted responses are accepted while the listener is active. Use `--no-browser` to skip automatic launch. The standalone image omits Bun.

`agentio update` checks GitHub releases for this Rust repository. Version checks first use the public latest-release redirect, falling back to the GitHub API. For higher API limits, set `GITHUB_TOKEN` or `GH_TOKEN`. These credentials are only sent to the API. Installation fetches metadata for the exact tag and requires both `agentio-<platform>` and `agentio-session-<platform>` with SHA-256 digests. Both files are verified before installation. Source builds and the standalone container skip unattended updates. Distribution builds compiled with `AGENTIO_RELEASE_BUILD=1` check daily for same-major upgrades unless disabled with `AGENTIO_NO_AUTO_UPDATE=1`. No release is required to build from source.

The admin page supports passphrase and WebAuthn passkey sign-in. Passkeys require a named host, HTTPS or localhost, a browser with WebAuthn JSON support and an authenticator with the PRF extension. Keep the vault passphrase available for recovery. After changing the passphrase, unlock the hub with the new passphrase once. Sign in with each passkey while the hub is unlocked to refresh that passkey. The Docker suite exercises registration, one-time app sign-in, passphrase recovery and restarts against both daemons with a software authenticator. It checks that Bun can decrypt Rust-created passkey records. Physical passkeys and browser-based passkey registration remain unverified.

Kite uses a device sign-in flow and checks the verification URL against the configured server. History reads request `record=false` for documents and canvases. Tests compare document, workspace, sharing, comment, history and readership output with the Bun formatters. A local HTTP fixture also checks CLI output and error handling against Bun.

Falco setup asks for a second factor when requested by the service. When several organizations are available, choose one in an interactive terminal. Refresh rotates both tokens in the vault. Reauthentication validates membership before attempting to revoke the previous token. The Docker suite uses synthetic accounts and scripted answers for Bun prompts.

Falco resolves billing customers by ID, VAT number or name. Invoice and credit note drafts accept individual lines, a JSON file, standard input or an existing document. Use `--dry-run` with create or send to preview the operation. Sending finalizes a draft even when delivery fails. Docker tests compare requests, text output, JSON results and errors against Bun with a simulated billing server.

Falco sync tracks document IDs in a private `.manifest.json` in the output directory. It reports page progress, reuses local XML to produce missing PDFs and returns a failure status after reporting partial downloads. Retrying without `--force` skips completed downloads. The Docker suite compares saved files and manifest entries with Bun across consecutive runs.

Falco preserves embedded PDFs. When a Peppol invoice or credit note contains no PDF, the CLI renders an A4 document with seller and buyer information, line items, VAT, totals and payment instructions. The original XML remains the legal document. Text uses Helvetica with WinAnsi encoding. Unsupported characters appear as question marks and line wrapping can differ from Bun.

Falco checks the invoice register before falling back to the Peppol inbox for payment status changes. After an accepted write it reads the status back. If confirmation fails, the CLI reports the accepted write as unverified. Import checks the returned import state separately from the visibility of the new register entry. Docker tests cover delayed results and failed confirmation reads with synthetic data.

Revolut uses a certificate-backed OAuth client. Register the public certificate with Revolut Business and give the matching RSA private key to profile setup. The vault host signs each token request. Refresh keeps the original refresh token, and the hub omits the private key and refresh token from credentials sent to clients.

The Revolut Docker tests compare CLI output, API requests and saved receipts against Bun. A loopback server verifies the client assertions using a disposable key. The tests distinguish transfers between owned accounts from drafts for counterparties, check cancellation and read-only access, and simulate receipt failures during CSV exports. They do not contact a bank.

Picsi validates the output location and both local image files before requesting a processing slot. It can wait for a busy queue and submits each swap once. Result downloads omit account credentials, including across redirects. Files are saved without overwriting existing paths. The Docker suite compares the multipart fields, synthetic bytes and errors with Bun and checks temporary browser profile cleanup with a simulated browser.

Slack and Google Chat share webhook setup and delivery in `webhook.rs`. Setup sends one test message to the selected channel or space. Google Chat also sends a test message when you replace the URL with `profile reauth gchat <name>`. A failed check leaves the previous URL in place. Status checks never post messages. Both services accept a JSON file with `send --json <file>` or read JSON from standard input with `send --json`.

Slack supports user tokens and incoming webhooks. Use `agentio slack profile add --token` to connect a user account. User tokens support direct messages, channel administration and canvas editing. Bulk channel changes resolve targets before writing and report partial failures.

Slack file downloads accept HTTPS links on Slack domains and drop authorization when a redirect changes origin. Canvas reads require a direct HTML response from `files.slack.com`. Docker tests compare setup, API requests, text and JSON output, downloaded bytes and error handling against Bun.

Slack message collection combines conversation history and search, groups replies under older threads, and resolves authors even with `--raw`. A directory cache scoped to the workspace and account stores names only. Attachment export refreshes missing file links, downloads up to four files concurrently and writes JSON and CSV manifests in message order. Failed entries include the error message, while single downloads also print recovery suggestions. The Docker suite compares both output modes and the exact manifest bytes for dry runs, missing scopes, sign-in pages and skipped files.

Slack and Google Chat share the CLI date parser with Spotify. ISO dates use UTC and timestamps without offsets use the local time zone. A date-only Slack `--until` includes the whole day. Google Chat uses the supplied end instant as an exclusive bound.

Slack canvas reads parse only the canvas HTML, omit repeated title headings and report content that cannot round-trip through Markdown. The Docker suite compares the upstream fixture and edge cases for lists, mentions, code, tables, files and layout warnings.

Google Drive setup defaults to read-only OAuth access. Use `--full` for write access. Reauthentication preserves the current access level. Recursive listings include shared drives, track visited folders and can follow shortcuts. Uploads and downloads stream file contents. The Docker suite compares CLI output, SDK requests, uploaded metadata and downloaded bytes with Bun using a loopback server.

Drive batches move files and create shortcuts using multipart requests. The client matches responses by content ID, retries individual transient failures and checks shortcut parents locally. A dry run performs metadata lookups only.

Spotify, Dropbox, ChatGPT, Claude and MCP use the same Rust PKCE helper. For Spotify, `spotify profile add --no-browser` accepts a pasted redirect address or code without opening a port. During `profile reauth spotify --no-browser`, the shared OAuth handler listens on `127.0.0.1:3010` and also accepts pasted input. The Docker suite verifies the challenge, callback, token exchange and saved credentials using a loopback provider. Refresh preserves the original 182-day authorization period and keeps the previous refresh token when Spotify omits a replacement.

`agentio doctor` reports local vault and daemon health or the connected hub’s permissions. It checks the Claude and Codex CLI versions concurrently when their profiles are available. Local Spotify profiles get a warning in the last 14 days of the authorization period. The report lists each expired or missing date. As in Bun 3.61.1, a missing date after an expired profile resets the summary to a warning, so check individual findings as well as the exit code.

Spotify history accepts relative times such as `2h`, ISO dates and timestamps, and RFC 2822 timestamps. History, sign-in diagnostics and refresh checks share the same timestamp parser. Date-only values use UTC. A timestamp without a zone uses local time. At daylight saving transitions the CLI picks the first occurrence of a repeated time and advances skipped times by the size of the gap. Docker comparisons run in UTC and Europe/Brussels.

Spotify library search matches names without regard to accents or case. It checks album names, playlist descriptions and, with `--in-playlists`, items in owned and collaborative playlists. Docker fixtures compare API calls, text, JSON, URI lists and errors against Bun across account, catalog, playlist, library, history and playback commands. They also cover batch failures, rate limits and authorization expiry. Tests use synthetic metadata, isolated vaults and a loopback API.

### Service setup

GitHub and Google sign-in reserve the first available loopback port from 3000 through 3010 and use `http://localhost:<port>/callback`. External OAuth plugins use the same range unless they specify a port. MCP tries to reuse the registered callback for the same issuer. When pasting a redirect, copy the complete URL. Rust checks the callback address and rejects duplicate authorization parameters. MCP also requires matching state and checks the issuer when supplied or required by the server.

- Jira and Confluence use `AGENTIO_ATLASSIAN_CLIENT_ID` and `AGENTIO_ATLASSIAN_CLIENT_SECRET`. Register `http://localhost:9999/callback` for the Atlassian app. Run `agentio profile add jira --no-browser` or `agentio profile add confluence --no-browser` to paste the redirect address. Port 9999 must be available even when pasting. If several sites are available, use an interactive terminal to select one with the arrow keys and Enter.
- Google requires `AGENTIO_GOOGLE_CLIENT_ID` and `AGENTIO_GOOGLE_CLIENT_SECRET`.
- GitHub uses `AGENTIO_GITHUB_CLIENT_ID` and `AGENTIO_GITHUB_CLIENT_SECRET`. GitHub Actions installation requires a local vault and exports its complete config and credentials.
- Claude prompts require a separate Claude CLI. Profiles support API keys, subscription tokens and renewable account sign-in. Account sign-in checks the state returned with the code and uses PKCE. The Docker suite compares a simulated Claude executable and synthetic OAuth responses against Bun.
- Both prompt adapters run in temporary directories, pass the prompt through stdin and time out after ten minutes. Rust restricts the child environment to keep vault credentials and ambient provider settings out of these processes.
- ChatGPT requires a separate Codex CLI for prompts. The Rust client supports API keys and ChatGPT account sign-in, using PKCE and a localhost callback on port 1455. It refreshes account credentials in the vault and gives Codex an isolated temporary home without the refresh token. The Docker suite uses synthetic token exchanges and a simulated Codex executable.
- Picsi setup opens a separate Chrome, Chromium or Edge window and prompts for your Picsi session token. Set `AGENTIO_CHROME` to choose a browser. Closing the sign-in window or waiting three minutes cancels the prompt. Agentio removes the temporary browser profile when sign-in ends. Use `agentio picsi profile add --no-browser` or `--token` to enter the token at a hidden prompt without opening a browser. The Rust client requires explicit token entry and does not automatically capture the browser callback as Bun does.

### Remaining differences

- WhatsApp is the only built-in session plugin. External plugins use the declarative SDK as in Bun. Some profile reauthentication and status checks and parts of the admin UI remain incomplete. Some interactive flows require explicit flags.
- Slack live downloads and workspace-specific scope errors remain unverified.
- Spotify live account authorization and device behavior remain unverified. Some validation and error paths differ from Bun.

Keep production credentials and vaults out of this development environment.

## Verification

```sh
./check.sh
./tests/servers.sh
```

The first script builds Docker development and Chromium test images, runs Rust tests offline, compares representative commands and vault operations with Bun, exercises local mock APIs, and checks all help pages. It also builds and smoke-tests both runtime images. Tests run with Docker networking disabled and disposable home directories. The build downloads toolchains and dependencies. The second script uses the development image to exercise PostgreSQL 17 and MySQL 8.4 on a separate internal Docker network with no published ports. It removes the database containers and their anonymous volumes on exit.

To refresh the metadata after an upstream change, regenerate it from the reference Docker stage and rerun the test suite.

```sh
docker build --target reference -t agentio-rust-reference -f Dockerfile .
docker run --rm --network none agentio-rust-reference cat /work/catalog.json > catalog.json.tmp &&
  mv catalog.json.tmp catalog.json
```
