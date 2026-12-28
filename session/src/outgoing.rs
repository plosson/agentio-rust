use super::*;

pub(super) struct Sent {
    pub id: String,
    pub at: i64,
    pub sender: String,
    pub message: Arc<wa::Message>,
}

pub(super) trait Socket {
    fn live(&self) -> bool;
    async fn reconcile(&self, db: &Db, target: &str) -> Result<(), Failure>;
    async fn lookup(&self, number: &Jid) -> Result<Option<(bool, Jid)>, Failure>;
    async fn submit(&self, jid: Jid, text: &str) -> Result<Sent, Failure>;
}

impl Socket for Arc<Client> {
    fn live(&self) -> bool {
        self.is_logged_in() && self.is_socket_connected()
    }

    async fn reconcile(&self, db: &Db, target: &str) -> Result<(), Failure> {
        identity::reconcile(self, db, Some(target)).await
    }

    async fn lookup(&self, number: &Jid) -> Result<Option<(bool, Jid)>, Failure> {
        let found = self
            .contacts()
            .is_on_whatsapp(std::slice::from_ref(number))
            .await?;
        Ok(found.first().map(|r| (r.is_registered, r.jid.clone())))
    }

    async fn submit(&self, jid: Jid, text: &str) -> Result<Sent, Failure> {
        let sent = self
            .send_message(jid, wa::Message::text(text.to_owned()))
            .await?;
        Ok(Sent {
            id: sent.message_id.to_string(),
            at: whatsapp_rust::time::now_secs() as i64,
            sender: self
                .pn()
                .map(|j| j.to_non_ad_string())
                .unwrap_or_else(|| "me".into()),
            message: sent.message,
        })
    }
}

pub(super) async fn send(
    db: &Db,
    state: &State,
    params: &Value,
    read_only: bool,
    socket: &impl Socket,
) -> Result<Value, Failure> {
    if read_only {
        return Err(RecipientError(
            "PERMISSION_DENIED",
            "Cannot send: this WhatsApp profile is read-only".into(),
        )
        .into());
    }
    for key in ["to", "text"] {
        if s(params, key).trim_matches(js_space).is_empty() {
            return Err(RecipientError(
                "INVALID_PARAMS",
                format!("{key} must be a non-empty string"),
            )
            .into());
        }
    }
    let body = s(params, "text");
    if body.encode_utf16().count() > 65536 {
        return Err(RecipientError(
            "INVALID_PARAMS",
            "A message is at most 65536 characters".into(),
        )
        .into());
    }
    state.lock().unwrap().require_open(socket.live())?;
    // A denied, malformed or offline send must not merge local history.
    // If device storage is unavailable, do not send using a stale address.
    let target = s(params, "to");
    socket.reconcile(db, target).await?;
    let recipient = identity::resolve(db, target)?;
    let id = db.lock().unwrap().canonical(&recipient.jid)?;
    let jid = id.parse::<Jid>().map_err(|_| "Invalid JID")?;
    let (id, jid) = if recipient.number {
        state.lock().unwrap().require_open(socket.live())?;
        let found = socket.lookup(&jid).await?;
        identity::registered(
            &id,
            found.as_ref().map(|(registered, jid)| (*registered, jid)),
        )?
    } else {
        (id, jid)
    };
    // A number lookup can outlive the connection. Never retry a submission
    // automatically, as the first attempt may already have reached the phone.
    state.lock().unwrap().require_open(socket.live())?;
    let sent = socket.submit(jid, body).await?;
    if sent.id.is_empty() {
        return Err(RecipientError(
            "API_ERROR",
            "WhatsApp did not acknowledge the message".into(),
        )
        .into());
    }
    let mut archive = db.lock().unwrap();
    let info = json!({"id":sent.id,"at":sent.at,"fromMe":true,"sender":sent.sender});
    if archive.add(&id, info, &sent.message, true).is_err() {
        eprintln!("WhatsApp sent message could not be saved");
    }
    // A name can arrive during delivery. A failed local lookup must never
    // turn an acknowledged send into a failed operation.
    let mut result = json!({"id":sent.id,"to":id,"timestamp":sent.at});
    if let Some(name) = recipient
        .name
        .or_else(|| archive.recipient_name(&id).ok().flatten())
    {
        result["toName"] = json!(name);
    }
    Ok(result)
}
