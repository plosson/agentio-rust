use super::*;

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
        db.lock().unwrap().sync_chat(id, Some(12), None)
    })
    .await?;
    assert_eq!(synced["chat"]["unread"], 12);
    Ok(())
}

#[tokio::test]
#[ignore = "check.sh supplies a recording from the upstream fake socket"]
async fn compare_bun_history() -> Result<(), Failure> {
    let recording: Value = serde_json::from_slice(&std::fs::read("/tmp/history.json")?)?;
    let db = session()?;
    let mut checks = 0;
    for step in recording["steps"].as_array().unwrap() {
        let payload = &step["payload"];
        let event = s(step, "event");
        if !event.is_empty() {
            let mut archive = db.lock().unwrap();
            match event {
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
                "contacts.upsert" => {
                    for row in payload.as_array().unwrap() {
                        archive.name(s(row, "id"), s(row, "name"), "contact")?;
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
            let chats = if event == "chats.update" {
                payload
            } else {
                &payload["chats"]
            };
            let mut sync = wa::HistorySync::default();
            for chat in chats.as_array().into_iter().flatten() {
                let mut c = wa::Conversation::default();
                c.id = s(chat, "id").into();
                c.name = chat["name"].as_str().map(String::from);
                c.unread_count = chat["unreadCount"].as_u64().map(|n| n as u32);
                c.conversation_timestamp = chat["conversationTimestamp"].as_u64();
                c.last_msg_timestamp = chat["lastMessageRecvTimestamp"].as_u64();
                sync.conversations.push(c);
            }
            history(&mut archive, &sync, s(&recording, "me"))?;
            for msg in payload["messages"].as_array().into_iter().flatten() {
                let key = &msg["key"];
                let chat = s(key, "remoteJid");
                let sender = if key["fromMe"] == true {
                    s(&recording, "me")
                } else {
                    key["participant"].as_str().unwrap_or(chat)
                };
                archive.add(chat,json!({"sender":sender,"fromMe":key["fromMe"],"at":msg["messageTimestamp"],"id":key["id"]}),
                    &fixture_message(&msg["message"]),payload["type"]=="notify")?;
            }
            continue;
        }
        let params = &step["params"];
        let mut receipts = vec![];
        let actual = match s(step, "operation") {
            "contacts" => json!(identity::contacts(
                db.lock().unwrap().contacts()?,
                s(params, "query")
            )),
            "resolve" => match target(s(params, "input"), &db.lock().unwrap().contacts()?) {
                Ok(recipient) => json!({"jid":recipient.jid,"name":recipient.name}),
                Err(RecipientError(code, error)) => json!({"code":code,"error":error}),
            },
            "conversations" => db.lock().unwrap().conversations(
                params["unreadOnly"] == true,
                params["limit"].as_u64().unwrap_or(20) as usize,
            )?,
            "read" => {
                let chat = s(params, "chat");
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
        checks += 1;
        assert_eq!(actual, step["expected"], "result {checks}");
        assert_eq!(json!(receipts), step["receipts"], "receipts {checks}");
    }
    assert_eq!(checks, 26);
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
    } else {
        return wa::Message::text(s(value, "conversation"));
    }
    m
}
