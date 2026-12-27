use super::*;
use std::time::Duration;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::{ErrorChainExt, protobuf::MessageField};

pub fn placeholder(text: &str) -> Option<&'static str> {
    let label = text
        .strip_prefix('[')?
        .split_once(']')?
        .0
        .split(':')
        .next()?;
    match label {
        "image" => Some("image"),
        "gif" | "video" => Some("video"),
        "audio" | "voice message" => Some("audio"),
        "document" => Some("document"),
        "sticker" => Some("sticker"),
        _ => None,
    }
}

fn caption(label: &str, body: Option<&str>) -> String {
    match body.filter(|s| !s.is_empty()) {
        Some(body) => format!("[{label}] {body}"),
        None => format!("[{label}]"),
    }
}

// Match the archive's wrapper list. The SDK's get_base_message also peels
// bot, status and other envelopes whose contents Bun does not display.
fn content(mut m: &wa::Message) -> &wa::Message {
    while let Some(inner) = [
        &m.ephemeral_message,
        &m.view_once_message,
        &m.view_once_message_v2,
        &m.view_once_message_v2_extension,
        &m.document_with_caption_message,
        &m.edited_message,
    ]
    .into_iter()
    .find_map(|field| field.as_option()?.message.as_option())
    {
        m = inner;
    }
    m
}

pub fn text(msg: &wa::Message) -> Option<String> {
    let m = content(msg);
    if let Some(text) = m
        .conversation
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            m.extended_text_message
                .as_option()?
                .text
                .as_deref()
                .filter(|s| !s.is_empty())
        })
    {
        return Some(text.to_owned());
    }
    if let Some(x) = m.image_message.as_option() {
        return Some(caption("image", x.caption.as_deref()));
    }
    if let Some(x) = m.video_message.as_option() {
        return Some(caption(
            if x.gif_playback == Some(true) {
                "gif"
            } else {
                "video"
            },
            x.caption.as_deref(),
        ));
    }
    if let Some(x) = m.audio_message.as_option() {
        return Some(
            if x.ptt == Some(true) {
                "[voice message]"
            } else {
                "[audio]"
            }
            .into(),
        );
    }
    if let Some(x) = m.document_message.as_option() {
        let label = x
            .file_name
            .as_deref()
            .filter(|n| !n.is_empty())
            .map(|n| format!("document: {n}"))
            .unwrap_or_else(|| "document".into());
        return Some(caption(&label, x.caption.as_deref()));
    }
    if m.sticker_message.as_option().is_some() {
        return Some("[sticker]".into());
    }
    if m.contact_message.as_option().is_some() || m.contacts_array_message.as_option().is_some() {
        return Some("[contact]".into());
    }
    if m.location_message.as_option().is_some() || m.live_location_message.as_option().is_some() {
        return Some("[location]".into());
    }
    if let Some(poll) = m
        .poll_creation_message
        .as_option()
        .or(m.poll_creation_message_v2.as_option())
        .or(m.poll_creation_message_v3.as_option())
    {
        return Some(caption("poll", poll.name.as_deref()));
    }
    // Keep an entry for unrendered messages, including invitations and
    // interactive replies. Protocol-only events must not increase unread counts.
    let mut visible = m.clone();
    visible.protocol_message = Default::default();
    visible.reaction_message = Default::default();
    visible.sender_key_distribution_message = Default::default();
    visible.message_context_info = Default::default();
    visible.keep_in_chat_message = Default::default();
    visible.poll_update_message = Default::default();
    // An explicitly present empty submessage compares equal to an unset
    // MessageField, but still has a wire tag and counts as a message.
    use whatsapp_rust::protobuf::Message as _;
    (visible.encoded_len() > 0).then(|| "[message]".into())
}

// Keep only the fields required by the SDK download and integrity checks.
// The public view never contains URLs, hashes or media keys.
pub fn reference(msg: &wa::Message) -> Option<(Value, wa::Message)> {
    let m = content(msg);
    macro_rules! field{
        ($field:ident,$ty:ident,$kind:literal)=>{
            if let Some(x)=m.$field.as_option(){
                x.direct_path.as_ref().filter(|s|!s.is_empty())?;
                x.media_key.as_ref().filter(|s|!s.is_empty())?;
                let mut view=json!({"type":$kind});
                if let Some(mime)=x.mimetype.as_deref().filter(|s|!s.is_empty()){view["mimetype"]=json!(mime)}
                if let Some(n)=x.file_length.filter(|n|*n>0){view["size"]=json!(n)}
                if $kind=="document" && let Some(n)=m.document_message.as_option().and_then(|d|d.file_name.as_deref()).filter(|s|!s.is_empty()){
                    view["fileName"]=json!(n);
                }
                let mut part=wa::message::$ty::default();
                part.mimetype=x.mimetype.clone();
                part.file_length=x.file_length;
                part.url=x.url.clone();
                part.direct_path=x.direct_path.clone();
                part.media_key=x.media_key.clone();
                part.file_sha256=x.file_sha256.clone();
                part.file_enc_sha256=x.file_enc_sha256.clone();
                let mut stored=wa::Message::default();
                stored.$field=MessageField::some(part);
                return Some((view,stored));
            }
        }
    }
    field!(image_message, ImageMessage, "image");
    field!(video_message, VideoMessage, "video");
    field!(audio_message, AudioMessage, "audio");
    field!(document_message, DocumentMessage, "document");
    field!(sticker_message, StickerMessage, "sticker");
    None
}

#[derive(Debug)]
pub enum Request {
    History {
        next: String,
        from_me: bool,
        at_ms: i64,
    },
    Resend {
        id: String,
        from_me: bool,
        sender: String,
    },
}
impl Request {
    async fn send(self, client: &Arc<Client>, jid: &Jid) -> Result<(), Failure> {
        match self {
            Self::History {
                next,
                from_me,
                at_ms,
            } => {
                client
                    .fetch_message_history(jid, &next, from_me, at_ms, 10)
                    .await?;
            }
            Self::Resend {
                id,
                from_me,
                sender,
            } => {
                let mut info = MessageInfo::default();
                info.id = id.as_str().into();
                info.source.chat = jid.clone();
                info.source.is_group = jid.is_group();
                info.source.is_from_me = from_me;
                info.source.sender = if from_me {
                    client.pn().ok_or("Missing account")?
                } else if jid.is_group() {
                    sender.parse()?
                } else {
                    jid.clone()
                };
                client
                    .retry_pdo_placeholder_resend_request(&Arc::new(info))
                    .await?;
            }
        }
        Ok(())
    }
}

fn unavailable(id: &str) -> RecipientError {
    RecipientError(
        "API_ERROR",
        format!(
            "The phone did not send the media details of message {id}\nSuggestion: This message predates media downloads, so its details come from the phone: make sure it is online, then try again"
        ),
    )
}

pub async fn resolve(
    db: &Db,
    chat: &str,
    raw: &str,
    id: &str,
    wait: Duration,
    request: impl AsyncFnOnce(Request) -> Result<(), Failure>,
) -> Result<(wa::Message, Value), Failure> {
    let (action, mut updates) = {
        let mut archive = db.lock().unwrap();
        let Some((msg, info)) = archive.media(chat, id)? else {
            return Err(RecipientError("NOT_FOUND",format!("No stored message has the ID {id} in this chat\nSuggestion: Run `agentio whatsapp read {raw}` to see the IDs; only the last 100 messages of a chat are kept")).into());
        };
        if let Some(msg) = msg {
            return Ok((msg, info));
        }
        if placeholder(s(&info, "text")).is_none() {
            return Err(RecipientError(
                "INVALID_PARAMS",
                format!("Message {id} has no media to download"),
            )
            .into());
        }
        let action = if let Some(next) = archive.next_message(chat, id)? {
            Request::History {
                next: s(&next, "id").into(),
                from_me: next["fromMe"] == true,
                at_ms: next["at"].as_i64().unwrap_or_default().saturating_mul(1000),
            }
        } else {
            Request::Resend {
                id: id.into(),
                from_me: info["fromMe"] == true,
                sender: info["participant"]
                    .as_str()
                    .unwrap_or(s(&info, "sender"))
                    .into(),
            }
        };
        // Subscribe under the same lock as the initial lookup. The phone
        // can reply before the request future itself has returned.
        (action, archive.media_updates())
    };
    let deadline = tokio::time::Instant::now() + wait;
    // Like Bun, time the arrival of media, not the acknowledgement.
    // The worker bounds the entire operation, including the phone request.
    request(action).await?;
    loop {
        let changed = tokio::time::timeout_at(deadline, updates.changed()).await;
        // The archive lock also covers the entire history transaction.
        // Recheck the requested message, even on a timeout racing a commit.
        let mut archive = db.lock().unwrap();
        let canonical = archive.canonical(chat)?;
        if let Some((Some(msg), info)) = archive.media(&canonical, id)? {
            return Ok((msg, info));
        }
        if !matches!(changed, Ok(Ok(()))) || tokio::time::Instant::now() >= deadline {
            return Err(unavailable(id).into());
        }
    }
}

fn failure(id: &str, status: Option<u16>) -> RecipientError {
    if matches!(status, Some(404 | 410)) {
        return RecipientError(
            "NOT_FOUND",
            format!(
                "WhatsApp's servers no longer hold the file of message {id}\nSuggestion: WhatsApp keeps media for a limited time; save it from the phone instead"
            ),
        );
    }
    let code = status.map(|n| format!(" (HTTP {n})")).unwrap_or_default();
    RecipientError(
        "API_ERROR",
        format!(
            "The file of message {id} could not be downloaded{code}\nSuggestion: Try again in a moment"
        ),
    )
}

pub async fn fetch(
    client: &Arc<Client>,
    state: &State,
    db: &Db,
    jid: &Jid,
    chat: &str,
    raw: &str,
    id: &str,
) -> Result<(Value, File), Failure> {
    if id.trim_matches(js_space).is_empty() {
        return Err(
            RecipientError("INVALID_PARAMS", "id must be a non-empty string".into()).into(),
        );
    }
    let (msg, info) = resolve(db, chat, raw, id, Duration::from_secs(20), async |action| {
        state
            .lock()
            .unwrap()
            .require_open(client.is_logged_in() && client.is_socket_connected())?;
        action
            .send(client, jid)
            .await
            .map_err(|_| Failure::from(unavailable(id)))
    })
    .await?;
    let content = download(client, &msg)
        .await
        .map_err(|e| failure(id, e.as_ref().http_status()))?;
    Ok((
        json!({"media":info["media"],"at":info["at"],"id":id}),
        content,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    const GROUP: &str = "123@g.us";
    const SENDER: &str = "12345678@s.whatsapp.net";
    fn add(db: &Db, id: &str, at: i64, msg: &wa::Message, live: bool) -> Result<(), Failure> {
        db.lock().unwrap().add(
            GROUP,
            json!({"id":id,"sender":SENDER,"at":at,"fromMe":false}),
            msg,
            live,
        )
    }
    fn photo() -> wa::Message {
        let mut part = wa::message::ImageMessage::default();
        part.media_key = Some(vec![9; 32]);
        part.direct_path = Some("/fixture".into());
        part.file_sha256 = Some(vec![4; 32]);
        part.file_length = Some(321);
        part.mimetype = Some("image/jpeg".into());
        part.caption = Some("trip".into());
        part.jpeg_thumbnail = Some(vec![1; 100]);
        let mut msg = wa::Message::default();
        msg.image_message = MessageField::some(part);
        msg
    }
    #[tokio::test]
    async fn recover_media() -> Result<(), Failure> {
        let db = Arc::new(Mutex::new(Archive::open_file(
            ":memory:",
            &"ab".repeat(32),
        )?));
        let placeholder = wa::Message::text("[image] trip");
        add(&db, "older", 1, &placeholder, true)?;
        add(&db, "new", 2, &placeholder, true)?;
        let wait = Duration::from_secs(2);
        let rows = db.lock().unwrap().messages(GROUP, 20)?.0;
        assert_eq!(rows[0]["media"], json!({"type":"image"}));
        let (stored, info) = resolve(&db, GROUP, GROUP, "older", wait, async |req| {
            assert!(matches!(req,Request::History{next,from_me:false,at_ms:2000} if next=="new"));
            add(&db, "older", 1, &photo(), false)
        })
        .await?;
        assert_eq!(info["text"], "[image] trip");
        assert_eq!(
            info["media"],
            json!({"type":"image","mimetype":"image/jpeg","size":321})
        );
        let image = stored.image_message.as_option().unwrap();
        assert_eq!(image.file_sha256, Some(vec![4; 32]));
        assert!(
            image.jpeg_thumbnail.is_none()
                && image.caption.is_none()
                && image.context_info.as_option().is_none()
        );
        // Match the upstream fake phone's 50 ms window. The reply arrives
        // after the request returns and before the next 100 ms polling tick.
        let (_, info) = resolve(
            &db,
            GROUP,
            GROUP,
            "new",
            Duration::from_millis(50),
            async |req| {
                assert!(matches!(req, Request::Resend { id, from_me: false, sender }
                    if id == "new" && sender == SENDER));
                let db = db.clone();
                tokio::spawn(async move {
                    tokio::task::yield_now().await;
                    add(&db, "new", 2, &photo(), false).unwrap();
                });
                Ok(())
            },
        )
        .await?;
        assert_eq!(info["media"]["type"], "image");
        resolve(&db, GROUP, GROUP, "new", wait, async |_| {
            panic!("cached media requested twice")
        })
        .await?;
        let mut db = db.lock().unwrap();
        assert_eq!(db.read_summary(GROUP)?["unread"], 2);
        let messages = db.messages(GROUP, 20)?.0;
        assert_eq!(messages.len(), 2);
        assert!(!messages[0].to_string().contains("fixture"));
        Ok(())
    }
    #[tokio::test]
    async fn recovered_media_follows_the_chat_across_history_commits() -> Result<(), Failure> {
        let db = Arc::new(Mutex::new(Archive::open_file(
            ":memory:",
            &"ab".repeat(32),
        )?));
        let hidden = "9876@lid";
        let info = json!({"id":"same","at":1,"sender":SENDER,"fromMe":false});
        db.lock().unwrap().add(SENDER, info.clone(), &wa::Message::text("[image]"), true)?;
        let pending = resolve(&db, SENDER, SENDER, "same", Duration::from_secs(20), async |_| {
            Ok(())
        });
        tokio::pin!(pending);
        // Poll once per change, without waiting for any wall-clock timer.
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(pending.as_mut().poll(&mut cx).is_pending());
        let rollback: Result<(), Failure> = db.lock().unwrap().transaction(|archive| {
            archive.add(SENDER, info.clone(), &photo(), false)?;
            Err("incomplete history".into())
        });
        assert!(rollback.is_err());
        assert!(pending.as_mut().poll(&mut cx).is_pending());
        // An identical message ID in a different chat cannot satisfy the wait.
        db.lock().unwrap().add(hidden, info, &photo(), false)?;
        assert!(pending.as_mut().poll(&mut cx).is_pending());
        db.lock().unwrap().transaction(|archive| archive.associate(hidden, SENDER))?;
        let std::task::Poll::Ready(result) = pending.as_mut().poll(&mut cx) else {
            panic!("committed media did not wake the download");
        };
        let (_, stored) = result?;
        assert_eq!(stored["media"]["mimetype"], "image/jpeg");
        assert_eq!(db.lock().unwrap().read_summary(SENDER)?["unread"], 1);
        Ok(())
    }

    #[tokio::test]
    async fn media_failures() -> Result<(), Failure> {
        let db = Arc::new(Mutex::new(Archive::open_file(
            ":memory:",
            &"ab".repeat(32),
        )?));
        add(&db, "t", 1, &wa::Message::text("plain"), true)?;
        add(&db, "p", 2, &wa::Message::text("[voice message]"), true)?;
        for (id, code) in [
            ("t", "INVALID_PARAMS"),
            ("unknown", "NOT_FOUND"),
            ("p", "API_ERROR"),
        ] {
            let error = resolve(
                &db,
                GROUP,
                GROUP,
                id,
                Duration::from_millis(10),
                async |_| {
                    assert_eq!(id, "p");
                    Ok(())
                },
            )
            .await
            .err()
            .unwrap();
            assert_eq!(error.downcast_ref::<RecipientError>().unwrap().0, code);
        }
        let error = resolve(&db, GROUP, GROUP, "p", Duration::ZERO, async |_| {
            tokio::time::sleep(Duration::from_millis(5)).await;
            Err("phone disconnected".into())
        })
        .await
        .err()
        .unwrap();
        assert_eq!(error.to_string(), "phone disconnected");
        for status in [404, 410] {
            assert_eq!(failure("id", Some(status)).0, "NOT_FOUND")
        }
        assert!(failure("id", Some(500)).1.contains("HTTP 500"));
        assert!(!failure("id", None).1.contains("HTTP"));
        Ok(())
    }
}
