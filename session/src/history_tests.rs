use super::*;

// Each migration/reopen test needs a fresh on-disk database, even when
// the same Docker container runs the suite several times.
pub(super) struct FixtureDb(String);

impl FixtureDb {
    pub fn new(name: &str) -> Self {
        let path = format!("/tmp/agentio-{name}-{}.db", std::process::id());
        std::fs::File::create_new(&path).unwrap();
        Self(path)
    }
    pub fn path(&self) -> &str {
        &self.0
    }
}
impl Drop for FixtureDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn session() -> Result<Db, Failure> {
    Ok(Arc::new(Mutex::new(Archive::open_file(
        ":memory:",
        &"ab".repeat(32),
    )?)))
}

#[tokio::test]
async fn read_receipt_races() -> Result<(), Failure> {
    let db = session()?;
    let id = "12345678@s.whatsapp.net";
    let add = |key: &str| {
        db.lock().unwrap().add(
            id,
            json!({"id":key,"at":10,"fromMe":false,"sender":id}),
            &wa::Message::text("hello"),
            true,
        )
    };
    add("1")?;
    let offline = read_chat(&db, id, 1, true, true, false, async |_, _| {
        panic!("offline receipt")
    })
    .await?;
    assert_eq!(offline["chat"]["unread"], 1);
    let fail = read_chat(&db, id, 1, true, true, true, async |_, _| {
        Err("disconnected".into())
    })
    .await;
    assert!(fail.is_err());
    assert_eq!(db.lock().unwrap().read_summary(id)?["unread"], 1);
    let newer = read_chat(&db, id, 1, true, true, true, async |_, _| add("2")).await?;
    assert_eq!(newer["chat"]["unread"], 1);
    let synced = read_chat(&db, id, 1, true, true, true, async |_, _| {
        db.lock().unwrap().sync_chat(id, None, Some(12), None)
    })
    .await?;
    assert_eq!(synced["chat"]["unread"], 12);
    Ok(())
}

#[tokio::test]
async fn partial_group_receipts_preserve_unread() -> Result<(), Failure> {
    let db = session()?;
    let chat = "105@g.us";
    for (id, sender) in [
        ("a", "909@lid"),
        ("b", "909@lid"),
        ("c", "800@lid"),
        ("d", "909@lid"),
    ] {
        db.lock().unwrap().add(
            chat,
            json!({"sender":sender,"fromMe":false,"id":id,"at":10}),
            &wa::Message::text("hello"),
            true,
        )?;
    }
    let mut sent = vec![];
    let result = read_chat(&db, chat, 4, true, true, true, async |participant, ids| {
        sent.push((participant.unwrap().to_string(), ids.to_vec()));
        if sent.len() == 2 {
            return Err("offline".into());
        }
        Ok(())
    })
    .await;
    assert!(result.is_err());
    assert_eq!(
        json!(sent),
        json!([["909@lid", ["a", "b"]], ["800@lid", ["c"]]])
    );
    assert_eq!(db.lock().unwrap().read_summary(chat)?["unread"], 4);
    Ok(())
}

// Compare the SDK's effective settings, not just builder inputs. Never
// run the network loop or provision a real linked account in this test.
async fn check_companion(recording: &Value) -> Result<(), Failure> {
    use whatsapp_rust::features::PresencePolicy;
    for pairing in [true, false] {
        let path = FixtureDb::new(if pairing {
            "new-device"
        } else {
            "existing-device"
        });
        let db = SqliteDatabase::open(path.path(), SqliteDatabaseConfig::default()).await?;
        let bot = companion(Bot::builder().with_backend(db.store(1)), pairing)
            .build()
            .await?;
        let client = bot.client();
        let online = client.presence_policy() == PresencePolicy::Automatic;
        assert_eq!(recording["companion"]["online"], online);
        if pairing {
            let device = client.persistence_manager().get_device_snapshot();
            let props = &device.device_props;
            use whatsapp_rust::protobuf::Message as _;
            let bytes = STANDARD.decode(s(&recording["companion"], "deviceProps"))?;
            let expected = wa::DeviceProps::decode_from_slice(&bytes)?;
            assert!(
                props.as_ref() == &expected,
                "registration differs: {:?} vs {:?}",
                protobuf_codec::device_props_to_vec(props),
                bytes
            );
        }
        assert!(client.shutdown().await.is_clean());
    }
    Ok(())
}

fn check_pairing_closes(recording: &Value) {
    use connection::{Connection, Link};
    use whatsapp_rust::wacore::net::DisconnectReason;
    use whatsapp_rust::wacore::types::events::{Disconnected, StreamError};
    let cases = recording["pairingCloses"].as_array().unwrap();
    assert_eq!(cases.len(), 26);
    for case in cases {
        let (link, key) = match s(case, "flow") {
            "qr" => (Link::Qr, "qr"),
            "phone" => (Link::Phone, "code"),
            _ => panic!("unknown pairing method"),
        };
        let code = case["code"].as_u64().map(|n| n as u16);
        let lost = Event::Disconnected(
            Disconnected::builder()
                .reason(DisconnectReason::StreamEnded)
                .build(),
        );
        let stream = code.map(|n| {
            Event::StreamError(StreamError::builder().code(n.to_string()).build())
        });
        let mut causes = vec![stream];
        if let Some(n) = code {
            use whatsapp_rust::wacore::types::events::{ConnectFailure, ConnectFailureReason};
            causes.push(Some(Event::ConnectFailure(
                ConnectFailure::builder()
                    .reason(ConnectFailureReason::from(i32::from(n)))
                    .message("private server detail".into())
                    .build(),
            )));
        }
        for cause in causes {
            for lost_first in [false, true] {
                let mut state = Connection::pairing(link);
                state.challenge(json!({"state":"pairing", (key):"pending"}));
                if lost_first {
                    state.event(&lost);
                }
                if let Some(event) = &cause {
                    state.event(event);
                }
                state.event(&lost);
                state.finished(None);
                state.connected(None);
                let status = state.status(false);
                // Translate worker status as the daemon does for pairing polls.
                let actual = match s(&status, "state") {
                    "needs_pairing" | "closed" | "replaced" => {
                        json!({"state":"error","message":status["detail"]})
                    }
                    _ => status,
                };
                assert_eq!(actual, case["status"], "{case}, lost_first={lost_first}");
            }
        }
    }
}

fn check_pairing(recording: &Value) {
    use connection::{Connection, Link};
    use whatsapp_rust::pair_code::PairCodeRejection;
    use whatsapp_rust::wacore::types::events::{PairingCode, PairingCodeError, PairingQrCode};
    let cases = recording["pairing"].as_array().unwrap();
    assert_eq!(cases.len(), 7);
    for case in cases {
        let flow = s(case, "flow");
        let mut state = Connection::pairing(if flow == "qr" { Link::Qr } else { Link::Phone });
        let timeout = std::time::Duration::from_secs(60);
        for (i, qr) in ["first", "second"].into_iter().enumerate() {
            state.event(&Event::PairingQrCode(
                PairingQrCode::builder()
                    .code(qr.into())
                    .timeout(timeout)
                    .build(),
            ));
            if i == 0 && flow != "qr" {
                assert_eq!(state.status(false), json!({"state":"connecting"}));
                if flow == "phone" {
                    state.event(&Event::PairingCode(
                        PairingCode::builder()
                            .code("ABCD1234".into())
                            .timeout(timeout)
                            .build(),
                    ));
                } else {
                    let rejection = match flow {
                        "bad-request" => PairCodeRejection::BadRequest,
                        "forbidden" => PairCodeRejection::Forbidden,
                        "feature-not-available" => PairCodeRejection::FeatureNotAvailable,
                        "rate-overlimit" => PairCodeRejection::RateOverlimit,
                        "internal-server-error" => PairCodeRejection::InternalServerError,
                        _ => panic!("unknown fixture"),
                    };
                    state.event(&Event::PairingCodeError(
                        PairingCodeError::builder()
                            .rejection(rejection)
                            .error("sensitive diagnostic".into())
                            .build(),
                    ));
                }
            }
            let mut actual = state.status(false);
            if actual["state"] == "pairing" {
                actual["state"] = json!("waiting");
            }
            assert_eq!(actual, case["states"][i], "{flow} {i}");
        }
    }
}

async fn check_reconnects(recording: &Value) -> Result<(), Failure> {
    use whatsapp_rust::wacore::net::DisconnectReason;
    use whatsapp_rust::wacore::types::events::{ConnectFailure, Disconnected, StreamError};
    let db = session()?;
    let socket = FakeSocket::default();
    let state = open_connection();
    let retries = recording["retries"].as_array().unwrap();
    assert_eq!(retries.len(), 9);
    for case in retries {
        {
            let mut c = state.lock().unwrap();
            if case["reset"] == true {
                c.connected(phone(s(recording, "me")));
                assert!(c.require_open(true).is_ok());
            }
            let start = std::time::Instant::now();
            match case["code"].as_i64() {
                Some(code @ (500 | 503)) => {
                    c.event(&Event::ConnectFailure(
                        ConnectFailure::builder()
                            .reason((code as i32).into())
                            .build(),
                    ));
                }
                Some(code) => {
                    c.event(&Event::StreamError(
                        StreamError::builder().code(code.to_string()).build(),
                    ));
                }
                None => {}
            }
            c.event(&Event::Disconnected(
                Disconnected::builder()
                    .reason(DisconnectReason::StreamEnded)
                    .build(),
            ));
            assert_eq!(c.status(false), case["status"]);
            let wait = std::time::Duration::from_millis(case["delay"].as_u64().unwrap());
            assert!(c.retry_delay(start) >= wait);
            assert!(c.retry_delay(std::time::Instant::now() + wait).is_zero());
        }
        let failure = outgoing::send(&db, &state, &case["params"], false, &socket)
            .await
            .unwrap_err();
        let err = failure.downcast_ref::<RecipientError>().unwrap();
        assert_eq!(err.0, case["errorCode"]);
        assert_eq!(err.1, case["error"]);
        assert!(socket.sent.borrow().is_empty());
    }
    state.lock().unwrap().connected(phone(s(recording, "me")));
    let params = json!({"to":"+33670000999","text":"after recovery"});
    outgoing::send(&db, &state, &params, false, &socket).await?;
    assert_eq!(socket.sent.borrow().len(), 1);
    assert_eq!(socket.sent.borrow()[0]["text"], "after recovery");
    Ok(())
}

#[tokio::test]
async fn phone_mapping_requires_current_ownership() -> Result<(), Failure> {
    use whatsapp_rust::wacore::store::traits::LidPnMappingEntry;
    let device = FixtureDb::new("mapping-ownership");
    let store = SqliteDatabase::open(device.path(), SqliteDatabaseConfig::default()).await?;
    let bot = Bot::builder().with_backend(store.store(1)).build().await?;
    let client = bot.client();
    let backend = client.persistence_manager().backend();
    let db = session()?;
    for (lid, phone, at, source) in [
        ("811", "33612345678", 10, "other"),
        ("812", "33612345678", 20, "other"),
        ("813", "33612345679", 30, "usync"),
    ] {
        backend.put_lid_mapping(&LidPnMappingEntry {
            lid: lid.into(),
            phone_number: phone.into(),
            created_at: at,
            updated_at: at,
            learning_source: source.into(),
        }).await?;
        db.lock().unwrap().name(&format!("{lid}@lid"), lid, "contact")?;
    }
    // A rejected send must not move contact labels or history. The
    // supervisor normally filters read-only writes before dispatch.
    let state = open_connection();
    for (read_only, text, code) in [
        (true, "hello", "PERMISSION_DENIED"),
        (false, " ", "INVALID_PARAMS"),
        (false, "hello", "API_ERROR"),
    ] {
        let request = json!({
            "op":"send","params":{"to":"812@lid","text":text},"readOnly":read_only
        });
        let error = handle(&client, &db, &state, &request, &mut None)
            .await
            .unwrap_err()
            .downcast::<RecipientError>()?;
        assert_eq!(error.0, code);
        assert_eq!(db.lock().unwrap().canonical("812@lid")?, "812@lid", "{code}");
    }
    identity::reconcile(&client, &db, Some("811@lid")).await?;
    identity::reconcile(&client, &db, None).await?;
    {
        let mut archive = db.lock().unwrap();
        assert_eq!(archive.canonical("811@lid")?, "811@lid");
        assert_eq!(archive.canonical("812@lid")?, "33612345678@s.whatsapp.net");
        assert_eq!(archive.canonical("813@lid")?, "813@lid");
    }
    assert!(client.shutdown().await.is_clean());
    Ok(())
}

#[tokio::test]
#[ignore = "check.sh supplies a recording from the upstream fake socket"]
async fn compare_bun_history() -> Result<(), Failure> {
    let recording: Value = serde_json::from_slice(&std::fs::read("/tmp/history.json")?)?;
    use whatsapp_rust::wacore::types::events::{ConnectFailureReason, LoggedOut, StreamReplaced};
    check_companion(&recording).await?;
    check_pairing(&recording);
    check_pairing_closes(&recording);
    check_reconnects(&recording).await?;
    let cases = recording["connections"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for case in cases {
        let mut connection = connection::Connection::default();
        let code = case["code"].as_i64().unwrap() as i32;
        if code == 0 {
            connection.missing();
        } else {
            connection.connected(phone(s(&recording, "me")));
            let event = match code {
                440 => Event::StreamReplaced(StreamReplaced::builder().build()),
                _ => Event::LoggedOut(Box::new(
                    LoggedOut::builder()
                        .on_connect(false)
                        .reason(ConnectFailureReason::from(code))
                        .build(),
                )),
            };
            assert_eq!(connection.event(&event), code == 401);
            connection.challenge(json!({"qr":"stale"}));
            connection.connected(None);
        }
        assert_eq!(connection.status(false), case["status"]);
        let error = connection.require_open(true).unwrap_err();
        assert_eq!(error.0, case["errorCode"]);
        assert_eq!(error.1, case["error"]);
    }
    let path = FixtureDb::new("recorded-history");
    let open = || Archive::open_file(path.path(), &"ab".repeat(32));
    let mut db = Arc::new(Mutex::new(open()?));
    let mut checks = 0;
    let socket = FakeSocket::default();
    let state = open_connection();
    let started = whatsapp_rust::time::now_secs() as i64;
    for step in recording["steps"].as_array().unwrap() {
        let payload = &step["payload"];
        let event = s(step, "event");
        if event == "reopen" {
            drop(db);
            socket.sent.borrow_mut().clear();
            db = Arc::new(Mutex::new(open()?));
            continue;
        }
        if event == "phone-mapping" {
            use whatsapp_rust::wacore::types::lid_pn::LearningSource;
            let device = FixtureDb::new("phone-mapping");
            let store = SqliteDatabase::open(device.path(), SqliteDatabaseConfig::default()).await?;
            let bot = Bot::builder().with_backend(store.store(1)).build().await?;
            let client = bot.client();
            let lid = s(payload, "lid").strip_suffix("@lid").unwrap();
            let pn = s(payload, "pn").strip_suffix("@s.whatsapp.net").unwrap();
            // The same persistence call used by the SDK for pnForLidChat.
            client
                .add_lid_pn_mappings(vec![(lid.into(), pn.into())], LearningSource::Other)
                .await?;
            let frame = json!({"op":payload["operation"],"params":payload["params"],"readOnly":true});
            let actual = handle(&client, &db, &state, &frame, &mut None).await?;
            assert_eq!(actual, payload["expected"], "phone mapping for {lid}");
            assert!(client.shutdown().await.is_clean());
            continue;
        }
        if event == "delayed-media" {
            let chat = s(payload, "chat");
            let id = s(payload, "id");
            let wait = std::time::Duration::from_millis(payload["waitMs"].as_u64().unwrap());
            let (_, info) = media::resolve(&db, chat, chat, id, wait, async |request| {
                assert_eq!(
                    matches!(request, media::Request::History { .. }),
                    payload["older"] == true
                );
                db.lock().unwrap().add(
                    chat,
                    json!({"id":id,"sender":chat,"at":payload["at"],"fromMe":false}),
                    &fixture_message(&payload["message"]),
                    false,
                )?;
                tokio::time::sleep(wait * 2).await;
                Ok(())
            })
            .await?;
            assert_eq!(info["media"]["mimetype"], "image/jpeg");
            continue;
        }
        if !event.is_empty() {
            let mut archive = db.lock().unwrap();
            match event {
                "wire" => {
                    let bytes = STANDARD.decode(payload.as_str().unwrap())?;
                    let sync = protobuf_codec::history_sync_decode(&bytes)?;
                    history(&mut archive, &sync, s(&recording, "me"))?;
                    continue;
                }
                "read-marker" => {
                    use whatsapp_rust::wacore::types::events::MarkChatAsReadUpdate;
                    let mut action = wa::sync_action_value::MarkChatAsReadAction::default();
                    action.read = payload["read"].as_bool();
                    let update = MarkChatAsReadUpdate::builder()
                        .jid(s(payload, "id").parse()?)
                        .timestamp(whatsapp_rust::Timestamp::UNIX_EPOCH)
                        .action(Box::new(action))
                        .from_full_sync(payload["initial"] == true)
                        .build();
                    store_event(
                        &mut archive,
                        &Event::MarkChatAsReadUpdate(update),
                        s(&recording, "me"),
                    )?;
                    continue;
                }
                "groups.update" => {
                    use whatsapp_rust::wacore::{
                        stanza::groups::GroupNotificationAction, types::events::GroupUpdate,
                    };
                    for row in payload.as_array().unwrap() {
                        let action = GroupNotificationAction::subject()
                            .subject(s(row, "subject").into())
                            .build();
                        let group = GroupUpdate::builder()
                            .group_jid(s(row, "id").parse()?)
                            .timestamp(whatsapp_rust::Timestamp::UNIX_EPOCH)
                            .is_lid_addressing_mode(false)
                            .action(Box::new(action))
                            .build();
                        store_event(
                            &mut archive,
                            &Event::GroupUpdate(group),
                            s(&recording, "me"),
                        )?;
                    }
                    continue;
                }
                "contact-removed" => {
                    use whatsapp_rust::wacore::types::events::ContactRemoved;
                    let removal = ContactRemoved::builder()
                        .jid(s(payload, "id").parse()?)
                        .timestamp(whatsapp_rust::Timestamp::UNIX_EPOCH)
                        .from_full_sync(false)
                        .build();
                    store_event(
                        &mut archive,
                        &Event::ContactRemoved(removal),
                        s(&recording, "me"),
                    )?;
                    continue;
                }
                "contact-action" => {
                    use whatsapp_rust::protobuf::Message as _;
                    use whatsapp_rust::wacore::types::events::ContactUpdate;
                    let bytes = STANDARD.decode(s(payload, "bytes"))?;
                    let action =
                        wa::sync_action_value::ContactAction::decode(&mut bytes.as_slice())?;
                    let update = ContactUpdate::builder()
                        .jid(s(payload, "id").parse()?)
                        .timestamp(whatsapp_rust::Timestamp::UNIX_EPOCH)
                        .action(Box::new(action))
                        .from_full_sync(false)
                        .build();
                    store_event(
                        &mut archive,
                        &Event::ContactUpdate(update),
                        s(&recording, "me"),
                    )?;
                    continue;
                }
                "contacts.upsert" => {
                    for row in payload.as_array().unwrap() {
                        use whatsapp_rust::wacore::types::events::ContactUpdate;
                        let mut action = wa::sync_action_value::ContactAction::default();
                        action.full_name = row["name"].as_str().map(String::from);
                        action.lid_jid = row["lid"].as_str().map(String::from);
                        action.pn_jid = row["phoneNumber"].as_str().map(String::from);
                        let update = ContactUpdate::builder()
                            .jid(s(row, "id").parse()?)
                            .timestamp(whatsapp_rust::Timestamp::UNIX_EPOCH)
                            .action(Box::new(action))
                            .from_full_sync(false)
                            .build();
                        store_event(
                            &mut archive,
                            &Event::ContactUpdate(update),
                            s(&recording, "me"),
                        )?;
                        archive.name(s(row, "id"), s(row, "notify"), "self")?;
                    }
                    continue;
                }
                "lid-mapping.update" => {
                    archive.associate(s(payload, "lid"), s(payload, "pn"))?;
                    continue;
                }
                _ => {}
            }
            // Chat updates already contain the projected timestamp and
            // title. Unlike raw history these events do not supply contacts.
            if event == "chats.update" {
                for chat in payload.as_array().unwrap() {
                    archive.sync_chat(
                        s(chat, "id"),
                        chat["name"].as_str(),
                        chat["unreadCount"].as_u64().map(|n| n as u32),
                        chat["conversationTimestamp"].as_u64()
                            .filter(|n| *n > 0)
                            .or_else(|| chat["lastMessageRecvTimestamp"].as_u64()),
                    )?;
                }
                continue;
            }
            assert_eq!(event, "messages.upsert");
            for msg in payload["messages"].as_array().into_iter().flatten() {
                let key = &msg["key"];
                let chat = s(key, "remoteJid");
                let mut info = MessageInfo::default();
                info.source.chat = chat.parse()?;
                info.source.is_group = chat.ends_with("@g.us");
                info.source.is_from_me = key["fromMe"] == true;
                info.source.sender = if info.source.is_from_me {
                    key["participant"].as_str().unwrap_or(s(&recording, "me"))
                } else {
                    key["participant"].as_str().unwrap_or(chat)
                }
                .parse()?;
                info.source.sender_alt =
                    key["participantAlt"].as_str().map(str::parse).transpose()?;
                if !info.source.is_group {
                    let alt = key["remoteJidAlt"].as_str().map(str::parse).transpose()?;
                    if info.source.is_from_me {
                        info.source.recipient_alt = alt;
                    } else {
                        info.source.sender_alt = alt;
                    }
                }
                info.is_offline = payload["type"] == "append";
                info.push_name = s(msg, "pushName").into();
                info.unavailable_request_id = payload["requestId"].as_str().map(String::from);
                info.id = s(key, "id").into();
                info.timestamp =
                    whatsapp_rust::Timestamp::from_secs(msg["messageTimestamp"].as_i64().unwrap())
                        .unwrap();
                store_message(
                    &mut archive,
                    &info,
                    &fixture_message(&msg["message"]),
                    s(&recording, "me"),
                )?;
            }
            continue;
        }
        let params = &step["params"];
        let mut receipts = vec![];
        let mut actual = match s(step, "operation") {
            "send" => {
                let before = socket.sent.borrow().len();
                let result =
                    outgoing::send(&db, &state, params, step["readOnly"] == true, &socket).await;
                assert_eq!(json!(&socket.sent.borrow()[before..]), step["sent"]);
                match result {
                    Ok(value) => value,
                    Err(error) => {
                        let error = error.downcast::<RecipientError>()?;
                        json!({"code":error.0,"error":error.1})
                    }
                }
            }
            "contacts" => json!(identity::contacts(
                db.lock().unwrap().contacts()?,
                s(params, "query")
            )),
            "resolve" => {
                match identity::resolve_name(s(params, "input"), &db.lock().unwrap().contacts()?) {
                    Ok(recipient) => json!({"jid":recipient.jid,"name":recipient.name}),
                    Err(RecipientError(code, error)) => json!({"code":code,"error":error}),
                }
            }
            "conversations" => db.lock().unwrap().conversations(
                params["unreadOnly"] == true,
                params["limit"].as_u64().unwrap_or(20) as usize,
            )?,
            "read" => {
                let target = identity::resolve(&db, s(params, "chat"))?;
                let canonical = db.lock().unwrap().canonical(&target.jid)?;
                let chat = canonical.as_str();
                read_chat(
                    &db,
                    chat,
                    params["last"].as_u64().unwrap_or(20) as usize,
                    step["readOnly"] != true,
                    params["receipts"] != false,
                    true,
                    async |participant, ids| {
                        for id in ids {
                            let mut key = json!({"remoteJid":chat,"fromMe":false,"id":id});
                            if let Some(p) = participant {
                                key["participant"] = json!(p)
                            }
                            receipts.push(key);
                        }
                        Ok(())
                    },
                )
                .await?
            }
            _ => panic!("unexpected command"),
        };
        if step["arrivalTime"] == true {
            let at = actual["messages"][0]["at"].as_i64().unwrap();
            assert!((started..=whatsapp_rust::time::now_secs() as i64).contains(&at));
            assert_eq!(actual["chat"]["lastMessageAt"], at);
            let recorded = &step["expected"]["messages"][0]["at"];
            actual["messages"][0]["at"] = recorded.clone();
            actual["chat"]["lastMessageAt"] = recorded.clone();
        }
        checks += 1;
        assert_eq!(actual, step["expected"], "result {checks}");
        assert_eq!(json!(receipts), step["receipts"], "receipts {checks}");
    }
    assert_eq!(checks, 186);
    Ok(())
}

fn fixture_message(value: &Value) -> wa::Message {
    use whatsapp_rust::protobuf::MessageField;
    let mut m = wa::Message::default();
    if let Some(v) = value.get("imageMessage") {
        let mut x = wa::message::ImageMessage::default();
        x.caption = Some(s(v, "caption").into());
        x.direct_path = Some(s(v, "directPath").into());
        x.media_key = Some(vec![0]);
        x.mimetype = Some(s(v, "mimetype").into());
        x.file_length = v["fileLength"].as_u64();
        m.image_message = MessageField::some(x);
    } else if let Some(v) = value.get("documentMessage") {
        let mut x = wa::message::DocumentMessage::default();
        x.caption = Some(s(v, "caption").into());
        x.file_name = Some(s(v, "fileName").into());
        x.direct_path = Some(s(v, "directPath").into());
        x.media_key = Some(vec![0]);
        x.file_length = v["fileLength"].as_u64();
        m.document_message = MessageField::some(x);
    } else if let Some(v) = value.get("videoMessage") {
        let mut x = wa::message::VideoMessage::default();
        x.gif_playback = v["gifPlayback"].as_bool();
        x.caption = Some(s(v, "caption").into());
        m.video_message = MessageField::some(x);
    } else if let Some(v) = value.get("audioMessage") {
        let mut x = wa::message::AudioMessage::default();
        x.ptt = v["ptt"].as_bool();
        m.audio_message = MessageField::some(x);
    } else if value.get("stickerMessage").is_some() {
        m.sticker_message = MessageField::some(Default::default());
    } else if value.get("contactMessage").is_some() {
        m.contact_message = MessageField::some(Default::default());
    } else if value.get("locationMessage").is_some() {
        m.location_message = MessageField::some(Default::default());
    }
    m.conversation = value["conversation"].as_str().map(str::to_owned);
    if let Some(v) = value.get("extendedTextMessage") {
        let mut ext = wa::message::ExtendedTextMessage::default();
        ext.text = Some(s(v, "text").into());
        m.extended_text_message = MessageField::some(ext);
    }
    macro_rules! fields {
        ($($json:literal => $field:ident),*) => {$(
            if value.get($json).is_some() {
                m.$field = MessageField::some(Default::default());
            }
        )*};
    }
    fields!("protocolMessage"=>protocol_message,"senderKeyDistributionMessage"=>sender_key_distribution_message,
        "reactionMessage"=>reaction_message,"messageContextInfo"=>message_context_info,
        "keepInChatMessage"=>keep_in_chat_message,"pollUpdateMessage"=>poll_update_message,
        "groupInviteMessage"=>group_invite_message,"buttonsResponseMessage"=>buttons_response_message,
        "eventMessage"=>event_message);
    for (name, field) in [
        ("ephemeralMessage", &mut m.ephemeral_message),
        ("editedMessage", &mut m.edited_message),
        ("botInvokeMessage", &mut m.bot_invoke_message),
    ] {
        if let Some(v) = value.get(name) {
            let mut wrapper = wa::message::FutureProofMessage::default();
            wrapper.message = MessageField::some(fixture_message(&v["message"]));
            *field = MessageField::some(wrapper);
        }
    }
    m
}

#[tokio::test]
async fn recover_pending_logout() -> Result<(), Failure> {
    let path = format!("/tmp/wa-logout-{}", std::process::id());
    std::fs::create_dir(&path)?;
    let archive = format!("{path}/archive.db");
    let device = format!("{path}/device.db");
    let key = "cd".repeat(32);
    let config = SqliteDatabaseConfig::default()
        .with_connection_init(|c| archive::init(c, &"cd".repeat(32)));
    let database = SqliteDatabase::open(&device, config).await?;
    database.provision_device(1).await?;
    let mut before = Archive::open_file(&archive, &key)?;
    let chat = "12345678@s.whatsapp.net";
    before.add(
        chat,
        json!({"id":"1","at":1,"sender":chat}),
        &wa::Message::text("cached"),
        true,
    )?;
    before.unlink()?;
    drop(before);
    let db = Arc::new(Mutex::new(Archive::open_file(&archive, &key)?));
    reset_if_unlinked(&database, &db).await?;
    assert!(!db.lock().unwrap().unlinked()?);
    assert_eq!(db.lock().unwrap().messages(chat, 1)?.0[0]["id"], "1");
    assert_eq!(database.list_devices().await?.len(), 1);
    drop(db);
    drop(database);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[derive(Default)]
struct FakeSocket {
    offline: std::cell::Cell<bool>,
    disconnect_during_lookup: bool,
    mapping_failure: bool,
    missing_ack: bool,
    sent: std::cell::RefCell<Vec<Value>>,
}

impl outgoing::Socket for FakeSocket {
    fn live(&self) -> bool {
        !self.offline.get()
    }

    async fn reconcile(&self, _: &Db, _: &str) -> Result<(), Failure> {
        if self.mapping_failure {
            return Err("Device store unavailable".into());
        }
        Ok(())
    }

    async fn lookup(&self, number: &Jid) -> Result<Option<(bool, Jid)>, Failure> {
        self.offline.set(self.disconnect_during_lookup);
        Ok(match number.user.as_str() {
            "33670000999" => Some((true, "33670000008@s.whatsapp.net".parse()?)),
            "33670000990" => Some((true, "33681111110:4@hosted".parse()?)),
            "33670000991" => Some((true, "8700:4@hosted.lid".parse()?)),
            _ => Some((false, number.clone())),
        })
    }

    async fn submit(&self, jid: Jid, text: &str) -> Result<outgoing::Sent, Failure> {
        let mut sent = self.sent.borrow_mut();
        sent.push(json!({"jid":jid.to_non_ad_string(),"text":text}));
        let n = sent.len();
        Ok(outgoing::Sent {
            id: if self.missing_ack {
                String::new()
            } else {
                format!("SENT{n}")
            },
            sender: "33600000000@s.whatsapp.net".into(),
            at: 1_800_000_000 + n as i64,
            message: Arc::new(wa::Message::text(text.to_owned())),
        })
    }
}

fn open_connection() -> State {
    let mut connection = connection::Connection::default();
    connection.connected(Some("+33600000000".into()));
    Arc::new(Mutex::new(connection))
}

#[tokio::test]
async fn send_stops_on_mapping_failure() -> Result<(), Failure> {
    let db = session()?;
    let state = open_connection();
    let socket = FakeSocket {
        mapping_failure: true,
        ..Default::default()
    };
    db.lock().unwrap().name("812@lid", "Robin", "contact")?;
    for to in ["Robin", "812@lid", "+33670000999"] {
        let params = json!({"to":to,"text":"Hello"});
        let error = outgoing::send(&db, &state, &params, false, &socket)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Device store unavailable");
    }
    assert!(socket.sent.borrow().is_empty());
    assert_eq!(db.lock().unwrap().conversations(false, 10)?, json!([]));
    Ok(())
}

#[tokio::test]
async fn send_disconnect_and_missing_ack() -> Result<(), Failure> {
    let db = session()?;
    let state = open_connection();
    let params = json!({"to":"+33670000999","text":"Hello"});
    let mut socket = FakeSocket {
        disconnect_during_lookup: true,
        ..Default::default()
    };
    let err = outgoing::send(&db, &state, &params, false, &socket)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not connected"));
    assert!(socket.sent.borrow().is_empty());

    socket.disconnect_during_lookup = false;
    socket.offline.set(false);
    socket.missing_ack = true;
    let err = outgoing::send(&db, &state, &params, false, &socket)
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "WhatsApp did not acknowledge the message");
    assert_eq!(socket.sent.borrow().len(), 1);
    assert_eq!(db.lock().unwrap().conversations(false, 10)?, json!([]));
    Ok(())
}

// Feed the daemon test a real SQLCipher archive from an interrupted logout.
#[test]
#[ignore = "fixture for Docker tests/session-store.ts"]
fn pending_logout_fixture() -> Result<(), Failure> {
    let mut db = Archive::open_file("/tmp/pending.db", &"1".repeat(64))?;
    let chat = "33611111111@s.whatsapp.net";
    db.add(
        chat,
        json!({"id":"saved","at":10,"fromMe":false,"sender":chat}),
        &wa::Message::text("cached"),
        true,
    )?;
    db.unlink()
}

// Exercise the actual worker protocol and separate process lifetimes. No
// network connection is made, including when a saved phone number is present.
#[tokio::test]
#[ignore = "Docker with the release worker"]
async fn worker_restart() -> Result<(), Failure> {
    use std::process::{Command, Stdio};
    let home = tempfile::tempdir()?;
    let key = "ef".repeat(32);
    let device = home.path().join("device.db");
    let archive = home.path().join("messages.db");
    let chat = "33611111111@s.whatsapp.net";
    let open = || Archive::open_file(archive.to_str().unwrap(), &key);
    open()?.add(
        chat,
        json!({"id":"saved","at":10,"fromMe":false,"sender":chat}),
        &wa::Message::text("[image] cached"),
        true,
    )?;
    open()?.add(
        chat,
        json!({"id":"arrival","at":0,"fromMe":false,"sender":chat}),
        &wa::Message::text("arrived without a timestamp"),
        true,
    )?;
    let mut batch = wa::HistorySync::default();
    let mut contact = wa::Conversation::default();
    contact.id = chat.into();
    contact.account_lid = Some("9876@lid".into());
    contact.display_name = Some("History contact".into());
    batch.conversations.push(contact);
    // Same user as the linked account above, but on a different server.
    let hosted = "9876@hosted.lid";
    let mut shop = wa::Conversation::default();
    shop.id = hosted.into();
    shop.display_name = Some("Hosted shop".into());
    batch.conversations.push(shop);
    let bot = "9876@bot";
    let mut assistant = wa::Conversation::default();
    assistant.id = bot.into();
    assistant.display_name = Some("Booking assistant".into());
    batch.conversations.push(assistant);
    history(&mut open()?, &batch, "me")?;
    open()?.add(
        bot,
        json!({"id":"schedule","at":21,"fromMe":false,"sender":bot}),
        &wa::Message::text("schedule updated"),
        true,
    )?;
    open()?.add(
        hosted,
        json!({"id":"invoice","at":20,"fromMe":false,"sender":hosted}),
        &wa::Message::text("order received"),
        true,
    )?;
    open()?.add(
        "9900@lid",
        json!({"id":"linked","at":30,"fromMe":false,"sender":"9900@lid"}),
        &wa::Message::text("linked after restart"),
        true,
    )?;
    let arrival = open()?.read_summary(chat)?["lastMessageAt"].clone();
    assert!(arrival.as_i64().unwrap() > 10);
    {
        let config = SqliteDatabaseConfig::default()
            .with_connection_init(|c| archive::init(c, &"ef".repeat(32)));
        let db = SqliteDatabase::open(device.to_str().unwrap(), config).await?;
        let bot = companion(Bot::builder().with_backend(db.store(1)), false)
            .build()
            .await?;
        let client = bot.client();
        let manager = client.persistence_manager();
        let pn: Jid = "33600000000:7@s.whatsapp.net".parse()?;
        manager.modify_device(|d| d.pn = Some(pn)).await;
        use whatsapp_rust::wacore::types::lid_pn::LearningSource;
        client
            .add_lid_pn_mappings(
                vec![
                    ("9900".into(), "33655555555".into()),
                    // This older device record must not replace the archive's explicit mapping.
                    ("9876".into(), "33644444444".into()),
                ],
                LearningSource::Other,
            )
            .await?;
        manager.flush().await?;
        assert!(client.shutdown().await.is_clean());
    }
    let worker = std::fs::canonicalize("target/release/agentio-session")?;
    let restart = |expected: Value| -> Result<(), Failure> {
        let mut child = Command::new("timeout")
            .arg("15")
            .arg(&worker)
            .current_dir(home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        for frame in [
            json!({"key":key,"offline":true,"resume":true}),
            json!({"op":"status"}),
            json!({"op":"read","params":{"chat":"9876@lid"},"readOnly":false}),
            json!({"op":"send","params":{"to":chat,"text":"offline"},"readOnly":false}),
            json!({"op":"media","params":{"chat":"9876@lid","id":"saved"},"readOnly":true}),
            json!({"op":"media","params":{"chat":chat,"id":"arrival"}}),
            json!({"op":"media","params":{"chat":chat,"id":"missing"}}),
            json!({"op":"read","params":{"chat":"+33655555555"},"readOnly":true}),
            json!({"op":"read","params":{"chat":"Hosted shop"},"readOnly":true}),
            json!({"op":"read","params":{"chat":hosted},"readOnly":true}),
            json!({"op":"read","params":{"chat":"Booking assistant"},"readOnly":true}),
        ] {
            writeln!(input, "{frame}")?;
        }
        drop(input);
        let output = child.wait_with_output()?;
        assert!(
            output.status.success(),
            "worker startup for {expected}: {output:?}"
        );
        let frames = std::str::from_utf8(&output.stdout)?
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(frames.len(), 10);
        let assistant = &frames[9]["result"];
        assert_eq!(assistant["chat"]["id"], bot);
        assert_eq!(assistant["messages"][0]["id"], "schedule");
        assert_eq!(assistant["messages"][0]["sender"], bot);
        let shop = &frames[7]["result"];
        assert_eq!(shop["chat"]["id"], hosted);
        assert!(shop["chat"].get("phone").is_none());
        assert_eq!(shop["chat"]["unread"], 1);
        assert_eq!(shop["messages"][0]["id"], "invoice");
        assert_eq!(shop["messages"][0]["sender"], hosted);
        assert_eq!(frames[8]["code"], "INVALID_PARAMS");
        let linked = &frames[6]["result"];
        assert_eq!(linked["chat"]["unread"], 1);
        assert_eq!(linked["messages"][0]["id"], "linked");
        assert_eq!(linked["messages"][0]["sender"], "33655555555@s.whatsapp.net");
        assert_eq!(frames[0]["result"], expected);
        let read = &frames[1]["result"];
        assert_eq!(read["chat"]["id"], chat);
        assert_eq!(read["chat"]["name"], "History contact");
        assert_eq!(read["messages"][0]["id"], "saved");
        assert_eq!(read["messages"][1]["id"], "arrival");
        assert_eq!(read["messages"][1]["at"], arrival);
        assert_eq!(read["chat"]["lastMessageAt"], arrival);
        assert_eq!(read["chat"]["unread"], 2);
        assert_eq!(read["receiptsSent"], 0);
        let code = if expected["state"] == "connecting" {
            "API_ERROR"
        } else {
            "AUTH_EXPIRED"
        };
        assert_eq!(frames[2]["code"], code);
        assert_eq!(read["messages"][0]["media"], json!({"type":"image"}));
        assert_eq!(frames[3], frames[2]);
        assert_eq!(frames[4]["code"], "INVALID_PARAMS");
        assert_eq!(frames[5]["code"], "NOT_FOUND");
        Ok(())
    };
    let linked = json!({"state":"connecting","account":"+33600000000"});
    restart(linked.clone())?;
    restart(linked)?;
    let missing = json!({"state":"needs_pairing","detail":"no linked account in the store"});
    open()?.unlink()?;
    restart(missing.clone())?;
    assert!(!open()?.unlinked()?);
    restart(missing.clone())?;
    // A surviving archive may carry the reset marker without a device file.
    open()?.unlink()?;
    for file in ["device.db", "device.db-wal", "device.db-shm"] {
        let path = home.path().join(file);
        if path.try_exists()? {
            std::fs::remove_file(path)?;
        }
    }
    restart(missing)?;
    assert!(!open()?.unlinked()?);
    Ok(())
}
