//! One daemon-owned session. The first stdin frame supplies the encryption key.
//! Subsequent frames carry requests. Protocol state never travels back to the CLI.
mod archive;
use archive::{Archive, Failure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncBufReadExt;
use whatsapp_rust::{download::DownloadLimits, pair_code::PairCodeOptions, prelude::*};
use whatsapp_rust_sqlite_storage::{SqliteDatabase, SqliteDatabaseConfig};
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn valid_jid(j: &str) -> bool {
    j.split_once('@').is_some_and(|(user, server)| {
        !user.is_empty()
            && user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
            && matches!(server, "g.us" | "s.whatsapp.net" | "lid")
    })
}
fn phone(j: &str) -> Option<String> {
    j.strip_suffix("@s.whatsapp.net").map(|s| format!("+{s}"))
}
fn target(input: &str, contacts: &[Value]) -> Result<String, Failure> {
    let input = input.trim();
    if valid_jid(input) {
        return Ok(input.to_owned());
    }
    if input
        .trim_start_matches('+')
        .chars()
        .all(|c| c.is_ascii_digit() || " ().-".contains(c))
    {
        let digits = input
            .chars()
            .filter(char::is_ascii_digit)
            .collect::<String>();
        if digits.starts_with('0') || !(7..=15).contains(&digits.len()) {
            return Err("Invalid international phone number".into());
        }
        return Ok(format!("{digits}@s.whatsapp.net"));
    }
    if input.is_empty() || input.contains('@') {
        return Err("Invalid recipient".into());
    }
    let needle = input.to_lowercase();
    for exact in [true, false] {
        let mut hits = contacts.iter().filter(|v| {
            let n = s(v, "name").to_lowercase();
            if exact {
                n == needle
            } else {
                n.contains(&needle)
            }
        });
        if let Some(v) = hits.next() {
            if hits.next().is_some() {
                return Err("Ambiguous name. Use the chat ID".into());
            }
            return Ok(s(v, "jid").into());
        }
    }
    Err("Unknown recipient".into())
}
fn media_info(msg: &wa::Message) -> Value {
    let m = msg.get_base_message();
    macro_rules! check {($field:ident,$kind:expr)=>{if let Some(x)=m.$field.as_option(){return json!({"type":$kind,"mimetype":x.mimetype,"size":x.file_length,"fileName":m.document_message.as_option().and_then(|d|d.file_name.as_deref())})}}}
    check!(image_message, "image");
    check!(video_message, "video");
    check!(document_message, "document");
    check!(audio_message, "audio");
    check!(sticker_message, "sticker");
    Value::Null
}
async fn download(client: &Client, msg: &wa::Message) -> Result<Vec<u8>, Failure> {
    let m = msg.get_base_message();
    let limits = DownloadLimits::new(105000000, 104857600);
    macro_rules! fetch {
        ($field:ident) => {
            if let Some(x) = m.$field.as_option() {
                return Ok(client.download(x, limits).await?);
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
type State = Arc<Mutex<Value>>;
fn history(db: &mut Archive, h: &wa::HistorySync) -> Result<(), Failure> {
    for p in &h.pushnames {
        if let (Some(j), Some(n)) = (&p.id, &p.pushname) {
            db.name(j, n, "push")?
        }
    }
    for chat in &h.conversations {
        if !valid_jid(&chat.id) {
            continue;
        }
        if let Some(n) = &chat.name {
            db.name(&chat.id, n, "chat")?
        }
        let mut unread = chat.unread_count.unwrap_or_default();
        for item in &chat.messages {
            let Some(w) = item.message.as_option() else {
                continue;
            };
            let (Some(k), Some(msg)) = (w.key.as_option(), w.message.as_option()) else {
                continue;
            };
            let me = k.from_me.unwrap_or_default();
            let sender = k.participant.as_deref().unwrap_or(&chat.id);
            db.add(&chat.id,json!({"id":k.id,"at":w.message_timestamp,"fromMe":me,"sender":sender,"senderName":w.push_name}),msg,!me&&unread>0)?;
            if !me {
                unread = unread.saturating_sub(1)
            }
        }
    }
    Ok(())
}
async fn handle(client: &Arc<Client>, db: &Db, state: &State, r: &Value) -> Result<Value, Failure> {
    let op = s(r, "op");
    let p = &r["params"];
    let limit = |k: &str| p[k].as_u64().unwrap_or(20).clamp(1, 500) as usize;
    if op == "status" {
        let mut v = state.lock().unwrap().clone();
        if v["state"] == "connected" && !client.is_socket_connected() {
            v["state"] = json!("reconnecting")
        }
        return Ok(v);
    }
    if op == "conversations" {
        return db
            .lock()
            .unwrap()
            .conversations(p["unreadOnly"] == true, limit("limit"));
    }
    let contacts = db.lock().unwrap().contacts()?;
    if op == "contacts" {
        let q = s(p, "query").to_lowercase();
        return Ok(contacts
            .into_iter()
            .filter(|v| s(v, "name").to_lowercase().contains(&q) || s(v, "jid").contains(&q))
            .collect());
    }
    let raw = s(p, if op == "send" { "to" } else { "chat" });
    let id = target(raw, &contacts)?;
    let jid = id.parse::<Jid>().map_err(|_| "Invalid JID")?;
    let chat = db.lock().unwrap().summary(&id)?;
    match op {
        "send" => {
            let body = s(p, "text");
            if r["readOnly"] != false || body.trim().is_empty() {
                return Err("Cannot send".into());
            }
            if !client.is_logged_in() {
                return Err("Not connected".into());
            }
            if !raw.contains('@')
                && phone(&id).is_some()
                && !client
                    .contacts()
                    .is_on_whatsapp(std::slice::from_ref(&jid))
                    .await?
                    .iter()
                    .any(|v| v.is_registered)
            {
                return Err("Number not registered".into());
            }
            let msg = wa::Message::text(body.to_owned());
            let sent = client.send_message(jid, msg.clone()).await?;
            let at = whatsapp_rust::time::now_secs();
            let key = sent.message_id.to_string();
            let _ = db.lock().unwrap().add(
                &id,
                json!({"id":key,"at":at,"fromMe":true,"sender":"me"}),
                &msg,
                false,
            );
            Ok(json!({"id":key,"to":id,"toName":chat["name"],"timestamp":at}))
        }
        "read" => {
            let (msgs, pending) = db.lock().unwrap().messages(&id, limit("last"))?;
            let mut count = 0;
            if r["readOnly"] == false && p["receipts"] == true && client.is_logged_in() {
                for (sender, ids) in pending {
                    let sender = if id.ends_with("@g.us") {
                        Some(sender.parse::<Jid>().map_err(|_| "Invalid sender")?)
                    } else {
                        None
                    };
                    client
                        .mark_as_read(
                            &jid,
                            sender.as_ref(),
                            &ids.iter().map(String::as_str).collect::<Vec<_>>(),
                        )
                        .await?;
                    db.lock().unwrap().read(&id, &ids)?;
                    count += ids.len()
                }
            }
            Ok(json!({"chat":chat,"messages":msgs,"receiptsSent":count}))
        }
        "media" => {
            let (msg, info) = db.lock().unwrap().media(&id, s(p, "id"))?;
            let content = download(client, &msg).await?;
            Ok(
                json!({"bytes":STANDARD.encode(content),"media":info["media"],"at":info["at"],"id":info["id"]}),
            )
        }
        _ => Err("Unknown session operation".into()),
    }
}
#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), Failure> {
    let mut input = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    let init_frame: Value = serde_json::from_str(
        &input
            .next_line()
            .await?
            .ok_or("Missing initialization frame")?,
    )?;
    let key = s(&init_frame, "key").to_owned();
    let db = Arc::new(Mutex::new(Archive::open(&key)?));
    let config =
        SqliteDatabaseConfig::default().with_connection_init(move |c| archive::init(c, &key));
    let store = SqliteDatabase::open("device.db", config).await?.store(1);
    let state = Arc::new(Mutex::new(json!({"state":"connecting"})));
    let (qr, code, online, offline) = (state.clone(), state.clone(), state.clone(), state.clone());
    let (live, hist) = (db.clone(), db.clone());
    let mut builder=Bot::builder().with_backend(store)
.on_qr_code(move |value,_|{let state=qr.clone();async move{
let art=qrcode::QrCode::new(&value).ok().map(|q|q.render::<qrcode::render::unicode::Dense1x2>().build());
*state.lock().unwrap()=json!({"state":"pairing","qr":value,"art":art})}})
.on_pair_code(move |value,_|{let state=code.clone();async move{*state.lock().unwrap()=json!({"state":"pairing","code":value})}})
.on_connected(move |client|{let state=online.clone();let db=live.clone();async move{
*state.lock().unwrap()=json!({"state":"connected","account":client.pn().map(|j|format!("+{}",j.user))});
if let Ok(groups)=client.groups().list_participating().await{let mut db=db.lock().unwrap();for g in groups{if let Some(name)=g.subject{let _=db.name(&g.id.to_non_ad_string(),&name,"group");}}}
}})
.on_logged_out(move |_|{let state=offline.clone();async move{*state.lock().unwrap()=json!({"state":"logged_out"})}})
.on_event_for(&[EventKind::HistorySync],move |event,_|{let db=hist.clone();async move{if let Event::HistorySync(sync)=event.as_ref()&&let Some(h)=sync.get(){let _=history(&mut db.lock().unwrap(),h);}}});
    let incoming = db.clone();
    builder=builder.on_message(move|ctx|{let db=incoming.clone();async move{
let from=&ctx.info.source;let chat=from.chat.to_non_ad_string();let sender=from.sender.to_non_ad_string();let mut db=db.lock().unwrap();
if !from.is_from_me{let _=db.name(&sender,&ctx.info.push_name,"push");}
let _=db.add(&chat,json!({"id":ctx.info.id.to_string(),"at":ctx.info.timestamp.as_secs(),"fromMe":from.is_from_me,"sender":sender,"senderName":ctx.info.push_name.as_str()}),&ctx.message,!from.is_from_me);
}});
    if let Some(phone) = init_frame["phone"].as_str() {
        builder = builder.with_pair_code(PairCodeOptions {
            phone_number: phone.trim_start_matches('+').into(),
            ..Default::default()
        })
    }
    let bot = builder.build().await?;
    let client = bot.client();
    if init_frame["offline"] != true {
        tokio::spawn(bot.run());
    }
    while let Some(line) = input.next_line().await? {
        let request: Value = serde_json::from_str(&line)?;
        let result = match tokio::time::timeout(
            std::time::Duration::from_secs(if request["op"] == "media" { 250 } else { 45 }),
            handle(&client, &db, &state, &request),
        )
        .await
        {
            Ok(Ok(v)) => json!({"result":v}),
            Ok(Err(e)) => {
                json!({"error":match e.to_string().as_str(){"Unknown recipient"=>"Unknown recipient","Ambiguous name. Use the chat ID"=>"Ambiguous name. Use the chat ID","Not connected"=>"Not connected",_=>"WhatsApp session request failed"}})
            }
            Err(_) => json!({"error":"WhatsApp operation timed out"}),
        };
        println!("{result}")
    }
    let _ = client.shutdown().await;
    Ok(())
}
#[test]
fn encrypted_archive() {
    let key = "ab".repeat(32);
    let mut archive = Archive::open(&key).unwrap();
    let id = "12345678@s.whatsapp.net";
    archive.name(id, "Fixture", "push").unwrap();
    archive
        .name("22222222@s.whatsapp.net", "Fixture B", "chat")
        .unwrap();
    let names = archive.contacts().unwrap();
    assert_eq!(target("Fixture", &names).unwrap(), id);
    assert!(target("Fix", &names).is_err());
    assert_eq!(target("+12 345 678", &names).unwrap(), id);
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
    assert_eq!(archive.conversations(true, 2).unwrap()[0]["unread"], 2);
    drop(archive);
    let mut db = Archive::open(&key).unwrap();
    let (msgs, refs) = db.messages(id, 20).unwrap();
    assert_eq!(msgs[0]["id"], "one");
    db.read(id, &refs[id]).unwrap();
    assert_eq!(db.conversations(true, 2).unwrap(), json!([]));
}
