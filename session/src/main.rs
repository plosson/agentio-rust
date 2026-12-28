//! One daemon-owned session. The first stdin frame supplies the encryption key.
//! Subsequent frames carry requests. Protocol state never travels back to the CLI.
mod archive;
mod connection;
#[cfg(test)]
mod history_tests;
mod identity;
mod media;
mod outgoing;
mod version;
use archive::{Archive, Failure};
use base64::{Engine, engine::general_purpose::STANDARD};
use identity::RecipientError;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncBufReadExt;
use whatsapp_rust::{download::DownloadLimits, pair_code::PairCodeOptions, prelude::*};
use whatsapp_rust_sqlite_storage::{SqliteDatabase, SqliteDatabaseConfig};
// ECMAScript whitespace for recipient names and operation parameters.
fn js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
// Bun skips broadcasts and newsletters. Preserve every other SDK chat
// namespace, even when it isn't a valid destination to type at the CLI.
fn archive_jid(j: &str) -> bool {
    use whatsapp_rust::Server;
    j.split_once('@').is_some_and(|(user, server)| {
        !user.is_empty()
            && user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
            && Server::parse_known(server)
                .is_some_and(|s| !matches!(s, Server::Broadcast | Server::Newsletter))
    })
}
fn phone(j: &str) -> Option<String> {
    j.strip_suffix("@s.whatsapp.net").map(|s| format!("+{s}"))
}
async fn download(client: &Client, msg: &wa::Message) -> Result<File, Failure> {
    let m = msg.get_base_message();
    let limits = DownloadLimits::default();
    macro_rules! fetch {
        ($field:ident) => {
            if let Some(x) = m.$field.as_option() {
                return Ok(client
                    .download_to_writer(x, tempfile::tempfile()?, limits)
                    .await?);
            }
        };
    }
    fetch!(image_message);
    fetch!(video_message);
    fetch!(document_message);
    fetch!(audio_message);
    fetch!(sticker_message);
    Err("No media".into())
}
type Db = Arc<Mutex<Archive>>;
type State = Arc<Mutex<connection::Connection>>;
fn history(db: &mut Archive, h: &wa::HistorySync, own: &str) -> Result<(), Failure> {
    // A history event is one snapshot. Do not publish phone unread counts
    // or contact mappings without the messages they describe.
    db.transaction(|db| import_history(db, h, own))
}

// A direct conversation can identify the other account through the first
// receipt on an outgoing message. Never use incoming or group receipts.
fn history_mapping(chat: &wa::Conversation) -> Option<(&str, &str)> {
    if chat.id.ends_with("@s.whatsapp.net") {
        return Some((chat.lid_jid.as_deref()?, &chat.id));
    }
    if !chat.id.ends_with("@lid") {
        return None;
    }
    let pn = chat
        .pn_jid
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            chat.messages.iter().find_map(|item| {
                let message = item.message.as_option()?;
                if message.key.as_option()?.from_me != Some(true) {
                    return None;
                }
                let jid = message.user_receipt.first()?.user_jid.as_str();
                // Baileys stops at the first phone or hosted receipt. A
                // hosted address cannot form a phone alias, but looking past
                // it could merge this conversation into an older account.
                (jid.ends_with("@s.whatsapp.net") || jid.ends_with("@hosted")).then_some(jid)
            })
        })?;
    Some((&chat.id, pn))
}

fn business_name(message: &wa::WebMessageInfo) -> Option<(&str, &str)> {
    use wa::web_message_info::StubType;
    if !matches!(
        message.message_stub_type,
        Some(StubType::BIZ_PRIVACY_MODE_TO_FB | StubType::BIZ_PRIVACY_MODE_TO_BSP)
    ) {
        return None;
    }
    let key = message.key.as_option()?;
    let sender = key
        .participant
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(key.remote_jid.as_deref())?;
    Some((sender, message.message_stub_parameters.first()?))
}

fn import_history(
    db: &mut Archive<&mut diesel::SqliteConnection>,
    h: &wa::HistorySync,
    own: &str,
) -> Result<(), Failure> {
    for mapping in &h.phone_number_to_lid_mappings {
        if let (Some(lid), Some(pn)) = (&mapping.lid_jid, &mapping.pn_jid) {
            db.associate(lid, pn)?;
        }
    }
    use wa::history_sync::HistorySyncType;
    match h.sync_type {
        HistorySyncType::PUSH_NAME => {
            for p in &h.pushnames {
                if let (Some(j), Some(n)) = (&p.id, &p.pushname) {
                    db.name(j, n, "self")?;
                }
            }
            return Ok(());
        }
        HistorySyncType::INITIAL_BOOTSTRAP
        | HistorySyncType::RECENT
        | HistorySyncType::FULL
        | HistorySyncType::ON_DEMAND => {}
        _ => return Ok(()),
    }
    // Baileys derives mappings from every conversation before it emits
    // contacts. A later mapping can affect an earlier contact in this batch.
    for chat in &h.conversations {
        if let Some((lid, pn)) = history_mapping(chat) {
            db.associate(lid, pn)?;
        }
    }
    for chat in &h.conversations {
        let lid = chat
            .lid_jid
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(chat.account_lid.as_deref());
        let id = db.link_contact(&chat.id, lid, chat.pn_jid.as_deref())?;
        if let Some(name) = [&chat.display_name, &chat.name, &chat.username]
            .into_iter()
            .filter_map(|s| s.as_deref())
            .find(|s| !s.is_empty())
        {
            db.name(&id, name, "contact")?;
        }
        for item in &chat.messages {
            if let Some((sender, name)) = item.message.as_option().and_then(business_name) {
                db.name(sender, name, "self")?;
            }
        }
    }
    for chat in &h.conversations {
        // lastMessageRecvTimestamp comes from the first incoming message,
        // not the lastMsgTimestamp field (which may describe a sent message).
        let at = chat.conversation_timestamp.filter(|v| *v > 0).or_else(|| {
            chat.messages.iter().find_map(|item| {
                let message = item.message.as_option()?;
                if message.key.as_option()?.from_me == Some(true) {
                    return None;
                }
                message.message_timestamp.filter(|v| *v > 0)
            })
        });
        db.sync_chat(&chat.id, chat.name.as_deref(), chat.unread_count, at)?;
    }
    // A name can arrive without a displayable message. An empty payload
    // lets the archive update the sender without adding a message row.
    let empty = wa::Message::default();
    for chat in &h.conversations {
        for item in &chat.messages {
            let Some(w) = item.message.as_option() else {
                continue;
            };
            let Some(k) = w.key.as_option() else {
                continue;
            };
            let Some(remote) = k.remote_jid.as_deref() else {
                continue;
            };
            let me = k.from_me.unwrap_or_default();
            let sender = if me {
                own
            } else {
                k.participant.as_deref().unwrap_or(remote)
            };
            db.add(
                remote,
                json!({"id":k.id,"at":w.message_timestamp,"fromMe":me,"sender":sender,"senderName":w.push_name}),
                w.message.as_option().unwrap_or(&empty),
                false,
            )?;
        }
    }
    Ok(())
}
fn store_message(
    db: &mut Archive,
    info: &MessageInfo,
    msg: &wa::Message,
    own: &str,
) -> Result<(), Failure> {
    let source = &info.source;
    let chat = source.chat.to_non_ad_string();
    if !archive_jid(&chat) || info.is_status_stanza {
        return Ok(());
    }
    let sender = source.sender.to_non_ad_string();
    if let Some(alt) = &source.sender_alt {
        db.associate_alternate(&sender, &alt.to_non_ad_string())?;
    }
    if source.is_from_me
        && !source.is_group
        && let Some(alt) = &source.recipient_alt
    {
        db.associate_alternate(&chat, &alt.to_non_ad_string())?;
    }
    let record = json!({
        "id":info.id.to_string(),
        "at":info.timestamp.as_secs(),
        "fromMe":source.is_from_me,
        "sender":if source.is_from_me { own } else { &sender },
        "senderName":info.push_name.as_str()
    });
    // Baileys appends the offline backlog without counting it as a new
    // notification. The phone also resends media placeholders on request.
    let live = !info.is_offline
        && info
            .unavailable_request_id
            .as_deref()
            .is_none_or(str::is_empty);
    db.add(&chat, record, msg, live)
}

async fn read_chat(
    db: &Db,
    id: &str,
    last: usize,
    writable: bool,
    receipts: bool,
    online: bool,
    mut send: impl AsyncFnMut(Option<&str>, &[String]) -> Result<(), Failure>,
) -> Result<Value, Failure> {
    let (messages, pending, snapshot) = {
        let mut archive = db.lock().unwrap();
        let (messages, pending) = archive.messages(id, last)?;
        (messages, pending, archive.snapshot(id)?)
    };
    let mut count = 0;
    if writable && receipts && online && !pending.is_empty() {
        for batch in pending {
            send(batch.participant.as_deref(), &batch.ids).await?;
            count += batch.ids.len();
        }
        db.lock().unwrap().read(id, snapshot)?;
    }
    let chat = db.lock().unwrap().read_summary(id)?;
    Ok(json!({"chat":chat,"messages":messages,"receiptsSent":count}))
}
async fn handle(
    client: &Arc<Client>,
    db: &Db,
    state: &State,
    r: &Value,
    file: &mut Option<File>,
) -> Result<Value, Failure> {
    let op = s(r, "op");
    let p = &r["params"];
    let limit = |k: &str| p[k].as_u64().unwrap_or(20).clamp(1, 500) as usize;
    if op == "logout" {
        // Only the supervisor can send this private worker operation.
        if p["provisional"] != true || client.is_logged_in() || client.pn().is_some() {
            let _ = client.logout().await;
        }
        return Ok(Value::Null);
    }
    let live = client.is_logged_in() && client.is_socket_connected();
    if op == "status" {
        return Ok(state.lock().unwrap().status(live));
    }
    let target = match op {
        "send" => return outgoing::send(db, state, p, r["readOnly"] != false, client).await,
        "read" | "media" => Some(s(p, "chat")),
        "contacts" | "conversations" => None,
        _ => return Err("Unknown session operation".into()),
    };
    if identity::reconcile(client, db, target).await.is_err() {
        // A device-store lookup failure must not make cached history unreadable.
        eprintln!("WhatsApp contact mappings could not be refreshed");
    }
    if op == "conversations" {
        return db
            .lock()
            .unwrap()
            .conversations(p["unreadOnly"] == true, limit("limit"));
    }
    if op == "contacts" {
        let contacts = db.lock().unwrap().contacts()?;
        return Ok(json!(identity::contacts(contacts, s(p, "query"))));
    }
    let raw = s(p, "chat");
    let recipient = identity::resolve(db, raw)?;
    let id = db.lock().unwrap().canonical(&recipient.jid)?;
    let jid = id.parse::<Jid>().map_err(|_| "Invalid JID")?;

    match op {
        "read" => {
            let online = state.lock().unwrap().require_open(live).is_ok();
            read_chat(
                db,
                &id,
                limit("last"),
                r["readOnly"] == false,
                p["receipts"] != false,
                online,
                async |sender, ids| {
                    let sender = sender
                        .map(|s: &str| s.parse::<Jid>())
                        .transpose()
                        .map_err(|_| "Invalid sender")?;
                    client
                        .mark_as_read(
                            &jid,
                            sender.as_ref(),
                            &ids.iter().map(String::as_str).collect::<Vec<_>>(),
                        )
                        .await?;
                    Ok(())
                },
            )
            .await
        }
        "media" => {
            let (metadata, content) =
                media::fetch(client, state, db, &jid, &id, raw, s(p, "id")).await?;
            *file = Some(content);
            Ok(metadata)
        }
        _ => Err("Unknown session operation".into()),
    }
}
fn store_event(db: &mut Archive, event: &Event, own: &str) -> Result<(), Failure> {
    match event {
        Event::HistorySync(sync) => {
            if let Some(h) = sync.get() {
                history(db, h, own)?
            }
        }
        Event::MarkChatAsReadUpdate(update) => {
            // Baileys emits a null count for an initial read marker. Keep
            // the count supplied by history. Other markers yield zero or
            // the "marked unread" sentinel (-1), which Bun clamps to zero.
            if !update.from_full_sync || update.action.read != Some(true) {
                db.sync_chat(&update.jid.to_non_ad_string(), None, Some(0), None)?;
            }
        }
        Event::GroupUpdate(update) => {
            use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
            if let GroupNotificationAction::Subject { subject, .. } = update.action.as_ref() {
                db.group(&update.group_jid.to_non_ad_string(), subject)?;
            }
        }
        Event::ContactUpdate(update) => {
            let jid = update.jid.to_non_ad_string();
            let a = &update.action;
            // Baileys takes the phone number from the sync index when
            // present. An older pnJid in the payload must not redirect
            // the contact or its hidden chat to a different number.
            let phone = if jid.ends_with("@s.whatsapp.net") {
                Some(jid.as_str())
            } else {
                a.pn_jid.as_deref()
            };
            let id = db.link_contact(&jid, a.lid_jid.as_deref(), phone)?;
            // Pick the first nonempty value before applying the archive's
            // whitespace check, just as processContactAction does.
            if let Some(name) = [&a.full_name, &a.first_name, &a.username]
                .into_iter()
                .filter_map(|field| field.as_deref())
                .find(|name| !name.is_empty())
            {
                db.name(&id, name, "contact")?;
            }
        }
        _ => {}
    }
    Ok(())
}
#[tokio::main(worker_threads = 2)]
async fn main() -> Result<std::process::ExitCode, Failure> {
    // Packaging can check the prebuilt worker before pairing it with a CLI.
    // The daemon launches without arguments and uses stdin for initialization.
    if std::env::args_os().skip(1).eq(["--version"]) {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return Ok(std::process::ExitCode::SUCCESS);
    }
    match run().await {
        Ok(code) => Ok(code),
        // SQLCipher returns SQLITE_NOTADB when the supplied key cannot
        // read the store. Diesel exposes this SQLite error as text.
        Err(err) if err.to_string().contains("file is not a database") => {
            Ok(std::process::ExitCode::from(78))
        }
        Err(err) => Err(err),
    }
}
// The SDK requires all writes to stop before resetting a device. Preserve a
// pending reset across crashes so a restarted worker never dials a revoked link.
async fn reset_if_unlinked(database: &SqliteDatabase, db: &Db) -> Result<(), Failure> {
    let pending = db.lock().unwrap().unlinked()?;
    if pending {
        // The archive can survive without the device database. An absent
        // device is already unlinked. Let the SDK provision it on startup.
        if database.device_exists(1).await? {
            database.reset_device(1).await?;
        }
        db.lock().unwrap().reset_complete()?;
    }
    Ok(())
}
fn companion<B, T, H, R>(builder: BotBuilder<B, T, H, R>, pairing: bool) -> BotBuilder<B, T, H, R> {
    use whatsapp_rust::{features::PresencePolicy, wacore::store::DevicePropsOverride};
    // Suppress automatic availability on connect and on later push-name
    // changes. An unavailable announcement alone cannot prevent those.
    let builder = builder.with_presence_policy(PresencePolicy::Manual);
    if !pairing {
        return builder;
    }
    let mut version = wa::device_props::AppVersion::default();
    version.primary = Some(10);
    version.secondary = Some(15);
    version.tertiary = Some(7);
    // Match the history categories requested by Bun, including its
    // advertised quota and exclusion of call logs.
    let mut history = whatsapp_rust::wacore::store::device::default_history_sync_config();
    history.storage_quota_mb = Some(10240);
    history.support_call_log_history = Some(false);
    history.support_manus_history = None;
    history.support_hatch_history = None;
    builder.with_device_props(
        DevicePropsOverride::new()
            .with_os("Mac OS")
            .with_version(version)
            .with_platform_type(wa::device_props::PlatformType::CHROME)
            .with_require_full_sync(false)
            .with_history_sync_config(history),
    )
}

async fn run() -> Result<std::process::ExitCode, Failure> {
    let mut input = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    let init_frame: Value = serde_json::from_str(
        &input
            .next_line()
            .await?
            .ok_or("Missing initialization frame")?,
    )?;
    // Older supervisors omit resume. A recovery-only frame deliberately
    // omits key so an older worker cannot create a fresh device by mistake.
    let recovery = init_frame["recoveryKey"].as_str();
    let key = recovery.unwrap_or_else(|| s(&init_frame, "key")).to_owned();
    if (recovery.is_some() || init_frame["resume"] == true)
        && !std::path::Path::new("device.db").try_exists()?
        && !archive::pending_logout(&key)?
    {
        return Ok(std::process::ExitCode::from(79));
    }
    archive::verify_device(&key)?;
    let db = Arc::new(Mutex::new(Archive::open(&key)?));
    let config =
        SqliteDatabaseConfig::default().with_connection_init(move |c| archive::init(c, &key));
    let database = SqliteDatabase::open("device.db", config).await?;
    reset_if_unlinked(&database, &db).await?;
    let store = database.store(1);
    let pairing = init_frame["pairing"] == true || init_frame["phone"].is_string();
    let logout_db = db.clone();
    let state = Arc::new(Mutex::new(if init_frame["phone"].is_string() {
        connection::Connection::pairing(connection::Link::Phone)
    } else if pairing {
        connection::Connection::pairing(connection::Link::Qr)
    } else {
        connection::Connection::default()
    }));
    let (online, offline) = (state.clone(), state.clone());
    let (live, hist) = (db.clone(), db.clone());
    let admission = Arc::new(version::Admission::new(state.clone()));
    let mut builder = companion(Bot::builder().with_backend(store), pairing)
        .with_connect_admission_arc(admission.clone())
        .on_connected(move |client| {
            let state = online.clone();
            let db = live.clone();
            async move {
                state
                    .lock()
                    .unwrap()
                    .connected(client.pn().map(|j| format!("+{}", j.user)));
                // Keep notifications on the phone on every reconnect.
                let _ = client.presence().set_unavailable().await;
                if let Ok(groups) = client.groups().list_participating().await {
                    let mut db = db.lock().unwrap();
                    for g in groups {
                        if let Some(name) = g.subject {
                            let id = g.id.to_non_ad_string();
                            let _ = db.group(&id, &name);
                        }
                    }
                }
            }
        })
        .on_event_for(
            &[
                EventKind::LoggedOut,
                EventKind::StreamReplaced,
                EventKind::StreamError,
                EventKind::ConnectFailure,
                EventKind::ClientOutdated,
                EventKind::TemporaryBan,
                EventKind::PairingQrCode,
                EventKind::PairingCode,
                EventKind::PairingCodeError,
                EventKind::PairSuccess,
                EventKind::PairingQrCodesExhausted,
                EventKind::PairError,
                EventKind::Disconnected,
            ],
            move |event, _| {
                let state = offline.clone();
                let db = logout_db.clone();
                async move {
                    if state.lock().unwrap().event(event.as_ref())
                        && db.lock().unwrap().unlink().is_err()
                    {
                        eprintln!("WhatsApp logout could not be saved");
                    }
                }
            },
        )
        .on_event_for(
            &[
                EventKind::HistorySync,
                EventKind::GroupUpdate,
                EventKind::MarkChatAsReadUpdate,
                // Baileys projects a removal as an update with no name.
                // Retain the archived label until another name replaces
                // it, so a namesake cannot silently become the sole match.
                EventKind::ContactUpdate,
            ],
            move |event, client| {
                let db = hist.clone();
                async move {
                    let mut archive = db.lock().unwrap();
                    let own = client.pn().map(|j| j.to_non_ad_string());
                    if store_event(&mut archive, event.as_ref(), own.as_deref().unwrap_or("me"))
                        .is_err()
                    {
                        eprintln!("WhatsApp contact or history sync could not be saved");
                    }
                }
            },
        );
    let incoming = db.clone();
    builder = builder.on_message(move |ctx| {
        let db = incoming.clone();
        async move {
            let own = ctx.client.pn().map(|j| j.to_non_ad_string());
            if store_message(
                &mut db.lock().unwrap(),
                &ctx.info,
                &ctx.message,
                own.as_deref().unwrap_or("me"),
            )
            .is_err()
            {
                eprintln!("WhatsApp message could not be saved");
            }
        }
    });
    if let Some(phone) = init_frame["phone"].as_str() {
        builder = builder.with_pair_code(PairCodeOptions {
            phone_number: phone.trim_start_matches('+').into(),
            ..Default::default()
        })
    }
    let bot = builder.build().await?;
    let client = bot.client();
    admission.attach(&client);
    if !pairing && let Some(jid) = client.pn() {
        state.lock().unwrap().resume(format!("+{}", jid.user));
    }
    if !pairing && client.pn().is_none() {
        state.lock().unwrap().missing();
    } else if init_frame["offline"] != true {
        let worker = tokio::spawn(bot.run());
        let connection = state.clone();
        let archive = db.clone();
        tokio::spawn(async move {
            let completion = worker.await.ok();
            if connection.lock().unwrap().finished(completion.as_ref())
                && archive.lock().unwrap().unlink().is_err()
            {
                eprintln!("WhatsApp logout could not be saved");
            }
        });
    }
    while let Some(line) = input.next_line().await? {
        let request: Value = serde_json::from_str(&line)?;
        let mut file = None;
        let operation = tokio::time::timeout(
            std::time::Duration::from_secs(if request["op"] == "media" { 250 } else { 45 }),
            handle(&client, &db, &state, &request, &mut file),
        );
        let report =
            init_frame["statusFrames"] == true && !matches!(s(&request, "op"), "status" | "logout");
        let outcome = if report {
            with_status(
                operation,
                || {
                    let live = client.is_logged_in() && client.is_socket_connected();
                    state.lock().unwrap().status(live)
                },
                std::io::stdout(),
            )
            .await?
        } else {
            operation.await
        };
        let result = match outcome {
            Ok(Ok(v)) => json!({"result":v}),
            Ok(Err(e)) if e.is::<RecipientError>() => {
                let err = e.downcast_ref::<RecipientError>().unwrap();
                json!({"code":err.0,"error":err.1})
            }
            Ok(Err(e)) => {
                json!({"error":match e.to_string().as_str(){"Unknown recipient"=>"Unknown recipient","Ambiguous name. Use the chat ID"=>"Ambiguous name. Use the chat ID","Not connected"=>"Not connected",_=>"WhatsApp session request failed"}})
            }
            Err(_) => json!({"error":"WhatsApp operation timed out"}),
        };
        send_reply(
            std::io::stdout().lock(),
            result,
            file,
            init_frame["binaryMedia"] == true,
        )?;
    }
    if client.shutdown().await.is_clean() {
        reset_if_unlinked(&database, &db).await?;
    } else {
        eprintln!("WhatsApp shutdown did not finish cleanly");
    }
    Ok(std::process::ExitCode::SUCCESS)
}
// The daemon can answer status requests while an operation waits for the
// phone. Only the request loop writes frames, never during a binary reply.
async fn with_status<T>(
    operation: impl Future<Output = T>,
    snapshot: impl Fn() -> Value,
    mut output: impl Write,
) -> std::io::Result<T> {
    tokio::pin!(operation);
    let mut previous = Value::Null;
    loop {
        let current = snapshot();
        if previous != current {
            writeln!(output, "{}", json!({"sessionStatus":current}))?;
            output.flush()?;
            previous = current;
        }
        tokio::select! {
            result = &mut operation => return Ok(result),
            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
        }
    }
}

// The SDK returns a rewound file only after checking the integrity of the
// complete download. Never send provisional plaintext from a retry.
fn send_reply(
    mut out: impl Write,
    mut reply: Value,
    file: Option<File>,
    binary: bool,
) -> std::io::Result<()> {
    if let Some(mut file) = file {
        if binary {
            let length = file.metadata()?.len();
            reply["mediaLength"] = length.into();
            writeln!(out, "{reply}")?;
            if std::io::copy(&mut file, &mut out)? != length {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            return out.flush();
        }
        // A running daemon from before the binary framing change can still
        // start a newly installed worker.
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        reply["result"]["bytes"] = STANDARD.encode(bytes).into();
    }
    writeln!(out, "{reply}")?;
    out.flush()
}

#[test]
fn media_reply_encoding() {
    use std::io::Seek;
    for binary in [true, false] {
        for bytes in [b"\x00\n\xff{}\n".as_slice(), b""] {
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(bytes).unwrap();
            file.rewind().unwrap();
            let mut out = Vec::new();
            send_reply(&mut out, json!({"result":{"id":"m"}}), Some(file), binary).unwrap();
            let mut parts = out.splitn(2, |b| *b == b'\n');
            let header: Value = serde_json::from_slice(parts.next().unwrap()).unwrap();
            let body = parts.next().unwrap();
            if binary {
                assert_eq!(
                    header,
                    json!({"result":{"id":"m"},"mediaLength":bytes.len()})
                );
                assert_eq!(body, bytes);
            } else {
                assert_eq!(
                    header,
                    json!({"result":{"id":"m","bytes":STANDARD.encode(bytes)}})
                );
                assert!(body.is_empty());
            }
        }
    }
}

#[test]
fn encrypted_archive() {
    let fixture = history_tests::FixtureDb::new("archive");
    let key = "ab".repeat(32);
    let mut archive = Archive::open_file(fixture.path(), &key).unwrap();
    let id = "12345678@s.whatsapp.net";
    archive.name(id, "Fixture", "self").unwrap();
    archive
        .name("22222222@s.whatsapp.net", "Fixture B", "chat")
        .unwrap();
    let names = archive.contacts().unwrap();
    assert_eq!(identity::resolve_name("Fixture", &names).unwrap().jid, id);
    assert!(identity::resolve_name("Fix", &names).is_err());

    for (key, at) in [("two", 2), ("one", 1), ("two", 2)] {
        archive
            .add(
                id,
                json!({"at":at,"sender":id,"id":key}),
                &wa::Message::text("synthetic body"),
                true,
            )
            .unwrap();
    }
    assert_eq!(archive.conversations(true, 2).unwrap()[0]["unread"], 3);
    archive.unlink().unwrap();
    drop(archive);
    let mut db = Archive::open_file(fixture.path(), &key).unwrap();
    assert!(db.unlinked().unwrap());
    db.reset_complete().unwrap();
    assert!(!db.unlinked().unwrap());
    let (msgs, refs) = db.messages(id, 20).unwrap();
    assert_eq!(msgs[0]["id"], "one");
    assert_eq!(refs[0].ids, ["one", "two"]);
    assert_eq!(refs[0].participant, None);
    let snapshot = db.snapshot(id).unwrap();
    db.read(id, snapshot).unwrap();
    assert_eq!(db.conversations(true, 2).unwrap(), json!([]));
}
