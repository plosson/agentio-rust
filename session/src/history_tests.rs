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
                    &wa::Message::text(s(&msg["message"],"conversation").to_owned()),payload["type"]=="notify")?;
            }
            continue;
        }
        let params = &step["params"];
        let mut receipts = vec![];
        let actual = match s(step, "operation") {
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
    assert_eq!(checks, 11);
    Ok(())
}
