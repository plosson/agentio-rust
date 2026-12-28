use super::*;
use tokio::sync::watch;
use diesel::{
    Connection,
    prelude::*,
    sql_query,
    sql_types::{BigInt, Binary, Integer, Nullable, Text},
};
// Adjacent messages for the same participant share a receipt. Preserve
// message order when the conversation alternates between participants.
#[derive(Debug, PartialEq)]
pub struct Receipts {
    pub participant: Option<String>,
    pub ids: Vec<String>,
}

#[derive(QueryableByName)]
struct Row {
    #[diesel(sql_type=Text)]
    data: String,
}
#[derive(QueryableByName)]
struct Cipher {
    #[diesel(sql_type=Text)]
    cipher_version: String,
}
#[derive(QueryableByName)]
struct Blob {
    #[diesel(sql_type=Text)]
    data: String,
    #[diesel(sql_type=Binary)]
    raw: Vec<u8>,
}
pub type Failure = Box<dyn std::error::Error + Send + Sync>;
pub fn init(conn: &mut SqliteConnection, key: &str) -> Result<(), Failure> {
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid key".into());
    }
    if sql_query("PRAGMA cipher_version")
        .get_result::<Cipher>(conn)?
        .cipher_version
        .is_empty()
    {
        return Err("SQLCipher unavailable".into());
    }
    sql_query(format!("PRAGMA key = \"x'{key}'\"")).execute(conn)?;
    sql_query("SELECT count(*) FROM sqlite_master").execute(conn)?;
    Ok(())
}
/// Check the existing device before creating an archive or starting the
/// connection pool. Its retry logic cannot fix a mismatched encryption key.
pub fn verify_device(key: &str) -> Result<(), Failure> {
    if std::path::Path::new("device.db").try_exists()? {
        let mut conn = SqliteConnection::establish("device.db")?;
        init(&mut conn, key)?;
    }
    Ok(())
}
// A resume without a device may only recreate it to finish a recorded
// logout. Inspect the encrypted archive without creating or migrating it.
pub fn pending_logout(key: &str) -> Result<bool, Failure> {
    if !std::path::Path::new("messages.db").try_exists()? {
        return Ok(false);
    }
    let mut db = SqliteConnection::establish("file:messages.db?mode=ro")?;
    init(&mut db, key)?;
    if sql_query(
        "SELECT name AS data FROM sqlite_master WHERE type='table' AND name='pending_reset'",
    )
    .get_result::<Row>(&mut db)
    .optional()?
    .is_none()
    {
        return Ok(false);
    }
    Archive::new(db).unlinked()
}
// Keep the newest 100, with insertion order breaking ties as in Bun.
fn trim_history(db: &mut SqliteConnection, chat: &str) -> Result<(), Failure> {
    sql_query(
        "DELETE FROM messages WHERE rowid IN
        (SELECT rowid FROM messages WHERE chat=? ORDER BY at DESC,rowid DESC LIMIT -1 OFFSET 100)",
    )
    .bind::<Text, _>(chat)
    .execute(db)?;
    Ok(())
}

#[derive(QueryableByName, Default)]
pub struct ReadSnapshot {
    #[diesel(sql_type=BigInt)]
    unread: i64,
    #[diesel(sql_type=BigInt)]
    epoch: i64,
}

pub struct Archive<C = SqliteConnection> {
    db: C,
    media_updates: watch::Sender<()>,
}
impl Archive {
    fn new(db: SqliteConnection) -> Self {
        Self {
            db,
            media_updates: watch::Sender::new(()),
        }
    }

    pub fn media_updates(&self) -> watch::Receiver<()> {
        self.media_updates.subscribe()
    }

    pub fn unlink(&mut self) -> Result<(), Failure> {
        sql_query("INSERT OR IGNORE INTO pending_reset(device) VALUES (1)")
            .execute(&mut self.db)?;
        Ok(())
    }
    pub fn unlinked(&mut self) -> Result<bool, Failure> {
        Ok(
            sql_query("SELECT 'pending' AS data FROM pending_reset WHERE device=1")
                .get_result::<Row>(&mut self.db)
                .optional()?
                .is_some(),
        )
    }
    pub fn reset_complete(&mut self) -> Result<(), Failure> {
        sql_query("DELETE FROM pending_reset WHERE device=1").execute(&mut self.db)?;
        Ok(())
    }
    pub fn open(key: &str) -> Result<Self, Failure> {
        Self::open_file("messages.db", key)
    }
    pub(super) fn open_file(path: &str, key: &str) -> Result<Self, Failure> {
        let mut db = SqliteConnection::establish(path)?;
        init(&mut db, key)?;
        // Diesel passes the right operand first for SQLite collations.
        db.register_collation("agentio_name", |right, left| identity::compare(left, right))?;
        sql_query("CREATE TABLE IF NOT EXISTS messages(chat TEXT,id TEXT,at INTEGER,unread INTEGER,data TEXT,raw BLOB,PRIMARY KEY(chat,id))").execute(&mut db)?;
        sql_query("CREATE INDEX IF NOT EXISTS by_chat ON messages(chat,at DESC)")
            .execute(&mut db)?;
        db.transaction::<_,Failure,_>(|db|{
            sql_query("CREATE TABLE IF NOT EXISTS pending_reset(device INTEGER PRIMARY KEY)").execute(db)?;
            sql_query("CREATE TABLE IF NOT EXISTS aliases(lid TEXT PRIMARY KEY,pn TEXT NOT NULL)").execute(db)?;
            sql_query("CREATE TABLE IF NOT EXISTS labels(jid TEXT,source TEXT,name TEXT NOT NULL,PRIMARY KEY(jid,source))").execute(db)?;
            if sql_query("SELECT name AS data FROM sqlite_master WHERE type='table' AND name='chats'")
                .get_result::<Row>(db).optional()?.is_none(){
                sql_query("CREATE TABLE chats(chat TEXT PRIMARY KEY, unread INTEGER NOT NULL DEFAULT 0,
                    at INTEGER, preview TEXT, epoch INTEGER NOT NULL DEFAULT 0)").execute(db)?;
                // Capture all legacy unread flags before applying the message limit.
                sql_query("INSERT INTO chats(chat,unread,at,preview)
                    SELECT chat,sum(unread),max(at),
                    (SELECT substr(json_extract(m.data,'$.text'),1,101) FROM messages m
                     WHERE m.chat=old.chat ORDER BY at DESC,rowid DESC LIMIT 1)
                    FROM messages old GROUP BY chat").execute(db)?;
                sql_query("INSERT OR IGNORE INTO chats(chat) SELECT jid FROM labels WHERE source='group'").execute(db)?;
                sql_query("DELETE FROM messages WHERE rowid IN
                    (SELECT rowid FROM (SELECT rowid,row_number() OVER
                    (PARTITION BY chat ORDER BY at DESC,rowid DESC) AS position FROM messages)
                    WHERE position>100)").execute(db)?;
            }
            // Older archives retained only the last name seen for each recipient.
            if sql_query("SELECT name AS data FROM sqlite_master WHERE type='table' AND name='names'").get_result::<Row>(db).optional()?.is_some(){
                sql_query("INSERT OR IGNORE INTO labels SELECT jid,CASE json_extract(data,'$.source') WHEN 'push' THEN 'self' WHEN 'chat' THEN CASE WHEN jid LIKE '%@g.us' THEN 'group' ELSE 'chat' END ELSE json_extract(data,'$.source') END,json_extract(data,'$.name') FROM names").execute(db)?;
                sql_query("DROP TABLE names").execute(db)?;
            }
            Ok(())
        })?;
        Ok(Self::new(db))
    }

    // Use the same archive operations on a borrowed transaction connection.
    // Existing inner transactions become savepoints, never separate commits.
    pub fn transaction<T>(
        &mut self,
        f: impl FnOnce(&mut Archive<&mut SqliteConnection>) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let media_updates = self.media_updates.clone();
        self.db.transaction(|db| f(&mut Archive { db, media_updates }))
    }
}

impl<C: std::borrow::BorrowMut<SqliteConnection>> Archive<C> {
    pub fn canonical(&mut self, raw: &str) -> Result<String, Failure> {
        let id = identity::normalize(raw).unwrap_or_else(|| raw.to_owned());
        if !id.ends_with("@lid") {
            return Ok(id);
        }
        Ok(sql_query("SELECT pn AS data FROM aliases WHERE lid=?")
            .bind::<Text, _>(&id)
            .get_result::<Row>(self.db.borrow_mut())
            .optional()?
            .map(|r| r.data)
            .unwrap_or(id))
    }
    pub fn link_contact(
        &mut self,
        jid: &str,
        lid: Option<&str>,
        pn: Option<&str>,
    ) -> Result<String, Failure> {
        let id = identity::normalize(jid).unwrap_or_else(|| jid.to_owned());
        let phone = pn.and_then(identity::normalize);
        let linked = lid.and_then(identity::normalize);
        let pn = phone
            .as_deref()
            .or_else(|| id.ends_with("@s.whatsapp.net").then_some(id.as_str()));
        let lid = linked
            .as_deref()
            .or_else(|| id.ends_with("@lid").then_some(id.as_str()));
        if let (Some(lid), Some(pn)) = (lid, pn) {
            self.associate(lid, pn)?;
        }
        Ok(pn.or(lid).unwrap_or(&id).to_owned())
    }
    // Message keys carry a primary address and an alternate in either
    // order. Sync records instead designate the role of each field.
    pub fn associate_alternate(&mut self, primary: &str, alternate: &str) -> Result<(), Failure> {
        if primary.ends_with("@lid") {
            self.associate(primary, alternate)
        } else {
            self.associate(alternate, primary)
        }
    }

    pub fn associate(&mut self, lid: &str, pn: &str) -> Result<(), Failure> {
        let (Some(lid), Some(pn)) = (identity::normalize(lid), identity::normalize(pn)) else {
            return Ok(());
        };
        if !lid.ends_with("@lid") || !pn.ends_with("@s.whatsapp.net") || self.canonical(&lid)? == pn
        {
            return Ok(());
        }
        self.db.borrow_mut().transaction::<_,Failure,_>(|db|{
            sql_query("INSERT OR REPLACE INTO aliases VALUES (?,?)").bind::<Text,_>(&lid).bind::<Text,_>(&pn).execute(db)?;
            sql_query("INSERT INTO labels SELECT ?,source,name FROM labels WHERE jid=?
                ON CONFLICT(jid,source) DO UPDATE SET name=excluded.name WHERE excluded.source IN ('contact','self')").bind::<Text,_>(&pn).bind::<Text,_>(&lid).execute(db)?;
            sql_query("DELETE FROM labels WHERE jid=?").bind::<Text,_>(&lid).execute(db)?;
            sql_query("INSERT INTO chats(chat,unread,at,preview)
                SELECT ?,unread,at,preview FROM chats WHERE chat=?
                ON CONFLICT(chat) DO UPDATE SET unread=chats.unread+excluded.unread,
                    epoch=chats.epoch+1,
                    preview=CASE WHEN coalesce(excluded.at,0)>=coalesce(chats.at,0)
                        THEN coalesce(excluded.preview,chats.preview) ELSE chats.preview END,
                    at=CASE WHEN coalesce(excluded.at,0)>=coalesce(chats.at,0)
                        THEN coalesce(excluded.at,chats.at) ELSE chats.at END")
                .bind::<Text,_>(&pn).bind::<Text,_>(&lid).execute(db)?;
            sql_query("DELETE FROM chats WHERE chat=?").bind::<Text,_>(&lid).execute(db)?;
            // Replay the hidden chat in history order. A copy under its old
            // ID supersedes the same message in the phone chat, including media.
            sql_query("INSERT OR REPLACE INTO messages(chat,id,at,unread,data,raw)
                SELECT ?,id,at,unread,data,raw FROM messages WHERE chat=? ORDER BY at,rowid").bind::<Text,_>(&pn).bind::<Text,_>(&lid).execute(db)?;
            sql_query("DELETE FROM messages WHERE chat=?").bind::<Text,_>(&lid).execute(db)?;
            trim_history(db,&pn)?;
            sql_query("UPDATE messages SET data=json_set(data,'$.sender',?) WHERE chat=? AND json_extract(data,'$.sender')=?").bind::<Text,_>(&pn).bind::<Text,_>(&pn).bind::<Text,_>(&lid).execute(db)?;
            Ok(())
        })?;
        // A phone number mapping can move a previously stored attachment
        // into the chat that a pending download is watching.
        let _ = self.media_updates.send(());
        Ok(())
    }
    pub fn name(&mut self, jid: &str, name: &str, source: &str) -> Result<(), Failure> {
        if name.trim_matches(js_space).is_empty() || identity::normalize(jid).is_none() {
            return Ok(());
        }
        let id = self.canonical(jid)?;
        sql_query("INSERT OR REPLACE INTO labels VALUES (?,?,?)")
            .bind::<Text, _>(id)
            .bind::<Text, _>(source)
            .bind::<Text, _>(name)
            .execute(self.db.borrow_mut())?;
        Ok(())
    }
    pub fn remove_contact(&mut self, jid: &str) -> Result<(), Failure> {
        let id = self.canonical(jid)?;
        sql_query("DELETE FROM labels WHERE jid=? AND source='contact'")
            .bind::<Text, _>(id)
            .execute(self.db.borrow_mut())?;
        Ok(())
    }
    pub fn add(
        &mut self,
        chat: &str,
        mut info: Value,
        msg: &wa::Message,
        live: bool,
    ) -> Result<(), Failure> {
        let chat = self.canonical(chat)?;
        if !archive_jid(&chat) {
            return Ok(());
        }
        let mine = info["fromMe"] == true;
        // A group receipt must use the participant from the message key,
        // even when we already know the phone number behind a hidden ID.
        let sender = if mine {
            self.canonical(s(&info, "sender"))?
        } else if chat.ends_with("@g.us") {
            let participant = identity::normalize(s(&info, "sender")).filter(|id| id != &chat);
            if let Some(id) = participant {
                info["participant"] = json!(id);
                self.canonical(&id)?
            } else {
                chat.clone()
            }
        } else {
            chat.clone()
        };
        if mine || s(&info, "senderName").is_empty() {
            info.as_object_mut().unwrap().remove("senderName");
        } else {
            self.name(&sender, s(&info, "senderName"), "self")?;
        }
        if s(&info, "id").is_empty() {
            return Ok(());
        }
        info["sender"] = json!(sender);
        let Some(text) = media::text(msg) else {
            return Ok(());
        };
        info["text"] = json!(text);
        let raw = if let Some((view, reference)) = media::reference(msg) {
            info["media"] = view;
            protobuf_codec::message_to_vec(&reference)
        } else {
            vec![]
        };
        // The phone can send zero for a missing timestamp. Treat it as
        // arrival time before sorting, trimming history or updating previews.
        let at = info["at"]
            .as_i64()
            .filter(|at| *at > 0)
            .unwrap_or_else(|| whatsapp_rust::time::now_secs() as i64);
        info["at"] = json!(at);
        let has_media = !raw.is_empty();
        let outgoing = live && info["fromMe"] == true;
        let incoming = live && !outgoing;
        self.db.borrow_mut().transaction::<_,Failure,_>(|db|{
            sql_query("INSERT OR REPLACE INTO messages(chat,id,at,unread,data,raw) VALUES (?,?,?,0,?,?)")
                .bind::<Text,_>(&chat).bind::<Text,_>(s(&info,"id"))
                .bind::<BigInt,_>(at).bind::<Text,_>(info.to_string()).bind::<Binary,_>(raw).execute(db)?;
            trim_history(db,&chat)?;
            sql_query("INSERT INTO chats(chat,unread,at,preview) VALUES (?,?,?,?)
                ON CONFLICT(chat) DO UPDATE SET
                unread=CASE WHEN ?5 THEN 0 ELSE chats.unread+excluded.unread END,
                epoch=chats.epoch+?5,
                at=max(coalesce(chats.at,0),excluded.at),
                preview=CASE WHEN excluded.at>=coalesce(chats.at,0) THEN excluded.preview ELSE chats.preview END")
                .bind::<Text,_>(&chat).bind::<Integer,_>(i32::from(incoming))
                .bind::<BigInt,_>(at).bind::<Text,_>(s(&info,"text").chars().take(101).collect::<String>())
                .bind::<Integer,_>(i32::from(outgoing)).execute(db)?;
            Ok(())
        })?;
        if has_media {
            let _ = self.media_updates.send(());
        }
        Ok(())
    }
    // History can include an unread count and timestamp without a message body.
    // A missing count leaves the previous value alone, including on group sync.
    pub fn sync_chat(
        &mut self,
        raw: &str,
        name: Option<&str>,
        unread: Option<u32>,
        at: Option<u64>,
    ) -> Result<(), Failure> {
        // The phone reports chat state by source ID. A linked ID may have
        // its own title and unread count even after messages resolve to a PN.
        let Some(chat) = identity::normalize(raw) else {
            return Ok(());
        };
        let at = at.and_then(|n| i64::try_from(n).ok()).filter(|n| *n > 0);
        // A missing chat starts with unread=0. An empty update must not
        // create a conversation, but an explicit zero still clears an
        // existing one and supersedes any pending receipt snapshot.
        if name.is_none() && at.is_none() && unread.unwrap_or_default() == 0 {
            if unread.is_some() {
                sql_query("UPDATE chats SET unread=0,epoch=epoch+1 WHERE chat=?")
                    .bind::<Text, _>(&chat)
                    .execute(self.db.borrow_mut())?;
            }
            return Ok(());
        }
        self.db.borrow_mut().transaction::<_, Failure, _>(|db| {
            if let Some(name) = name {
                // A chat title is distinct from a saved or self-reported
                // contact name. Even an explicit empty title overrides the
                // self-reported name, but it never becomes a contact.
                sql_query("INSERT OR REPLACE INTO labels VALUES (?,'chat',?)")
                    .bind::<Text, _>(&chat)
                    .bind::<Text, _>(name)
                    .execute(db)?;
                if chat.ends_with("@g.us") && !name.trim_matches(js_space).is_empty() {
                    sql_query("INSERT OR REPLACE INTO labels VALUES (?,'group',?)")
                        .bind::<Text, _>(&chat)
                        .bind::<Text, _>(name)
                        .execute(db)?;
                }
            }
            sql_query(
                "INSERT INTO chats(chat,unread,at) VALUES (?1,coalesce(?2,0),?3)
                ON CONFLICT(chat) DO UPDATE SET
                    unread=coalesce(?2,chats.unread),
                    epoch=chats.epoch+(?2 IS NOT NULL),
                    at=CASE WHEN ?3>coalesce(chats.at,0) THEN ?3 ELSE chats.at END",
            )
            .bind::<Text, _>(chat)
            .bind::<Nullable<BigInt>, _>(unread.map(i64::from))
            .bind::<Nullable<BigInt>, _>(at)
            .execute(db)?;
            Ok(())
        })
    }
}

impl Archive {
    pub fn unlinked_ids(&mut self) -> Result<std::collections::HashSet<String>, Failure> {
        let rows = sql_query(
            "SELECT chat AS data FROM chats WHERE chat LIKE '%@lid'
             UNION SELECT jid FROM labels WHERE jid LIKE '%@lid'
             EXCEPT SELECT lid FROM aliases",
        )
        .load::<Row>(&mut self.db)?;
        Ok(rows.into_iter().map(|row| row.data).collect())
    }

    pub fn contacts(&mut self) -> Result<Vec<Value>, Failure> {
        let mut rows = vec![];
        for row in sql_query("SELECT json_object('jid',jid,'name',name,'source',source) AS data FROM labels WHERE source!='chat' ORDER BY name COLLATE agentio_name,jid COLLATE agentio_name,CASE source WHEN 'contact' THEN 1 WHEN 'self' THEN 2 ELSE 3 END").load::<Row>(&mut self.db)?{
            let mut item:Value=serde_json::from_str(&row.data)?;
            if let Some(number)=phone(s(&item,"jid")){item["phone"]=json!(number)}
            rows.push(item);
        }
        Ok(rows)
    }
    pub fn group(&mut self, id: &str, subject: &str) -> Result<(), Failure> {
        if id.ends_with("@g.us") && !subject.is_empty() {
            self.sync_chat(id, Some(subject), None, None)?;
        }
        Ok(())
    }
    pub fn recipient_name(&mut self, id: &str) -> Result<Option<String>, Failure> {
        Ok(sql_query(
            "SELECT name AS data FROM labels WHERE jid=? AND source!='chat'
            ORDER BY CASE source WHEN 'contact' THEN 1 WHEN 'group' THEN 2 ELSE 3 END LIMIT 1",
        )
        .bind::<Text, _>(id)
        .get_result::<Row>(&mut self.db)
        .optional()?
        .map(|r| r.data))
    }
    pub fn summary(&mut self, chat: &str) -> Result<Value, Failure> {
        let mut d = json!({"id":chat,"isGroup":chat.ends_with("@g.us")});
        if let Some(num) = phone(&self.canonical(chat)?) {
            d["phone"] = json!(num)
        }
        if let Some(row)=sql_query("SELECT name AS data FROM labels WHERE jid=? ORDER BY CASE source WHEN 'contact' THEN 1 WHEN 'group' THEN 2 WHEN 'chat' THEN 3 ELSE 4 END LIMIT 1").bind::<Text,_>(chat).get_result::<Row>(&mut self.db).optional()?{
            if !row.data.is_empty() { d["name"]=json!(row.data); }
        }
        Ok(d)
    }
    pub fn read_summary(&mut self, chat: &str) -> Result<Value, Failure> {
        let mut item = self.summary(chat)?;
        item["unread"] = json!(0);
        if let Some(row)=sql_query("SELECT json_object('unread',unread,'at',at,'text',preview) AS data FROM chats WHERE chat=?")
            .bind::<Text,_>(chat).get_result::<Row>(&mut self.db).optional()?{
            fill_summary(&mut item,&serde_json::from_str(&row.data)?);
        }
        Ok(item)
    }
    pub fn conversations(&mut self, unread: bool, limit: usize) -> Result<Value, Failure> {
        let rows = sql_query(
            "SELECT json_object('chat',chat,'unread',unread,'at',at,'text',preview) AS data
            FROM chats WHERE (?=0 OR unread>0) ORDER BY coalesce(at,0) DESC,chat COLLATE agentio_name LIMIT ?",
        )
        .bind::<Integer, _>(i32::from(unread))
        .bind::<Integer, _>(limit as i32)
        .load::<Row>(&mut self.db)?;
        let mut out = vec![];
        for row in rows {
            let v: Value = serde_json::from_str(&row.data)?;
            let mut item = self.summary(s(&v, "chat"))?;
            fill_summary(&mut item, &v);
            out.push(item);
        }
        Ok(json!(out))
    }
    pub fn messages(
        &mut self,
        chat: &str,
        last: usize,
    ) -> Result<(Vec<Value>, Vec<Receipts>), Failure> {
        let rows =
            sql_query("SELECT data FROM messages WHERE chat=? ORDER BY at DESC,rowid DESC LIMIT ?")
                .bind::<Text, _>(chat)
                .bind::<Integer, _>(last as i32)
                .load::<Row>(&mut self.db)?;
        let mut msgs = vec![];
        let mut pending = Vec::<Receipts>::new();
        for row in rows.into_iter().rev() {
            let mut v: Value = serde_json::from_str(&row.data)?;
            if v["fromMe"] != true {
                let participant = if chat.ends_with("@g.us") {
                    let raw = v["participant"].as_str().unwrap_or(s(&v, "sender"));
                    identity::normalize(raw).filter(|id| id != chat)
                } else {
                    None
                };
                let id = s(&v, "id").to_owned();
                if let Some(batch) = pending
                    .last_mut()
                    .filter(|batch| batch.participant == participant)
                {
                    batch.ids.push(id);
                } else {
                    pending.push(Receipts {
                        participant,
                        ids: vec![id],
                    });
                }
            }
            // Direct-chat alias merges rewrite the stored sender. Group
            // messages retain the identity known at the time of delivery.
            v.as_object_mut().unwrap().remove("participant");
            if v["media"].is_null()
                && let Some(kind) = media::placeholder(s(&v, "text"))
            {
                v["media"] = json!({"type":kind});
            }
            msgs.push(v)
        }
        Ok((msgs, pending))
    }
    pub fn snapshot(&mut self, chat: &str) -> Result<ReadSnapshot, Failure> {
        Ok(sql_query("SELECT unread,epoch FROM chats WHERE chat=?")
            .bind::<Text, _>(chat)
            .get_result::<ReadSnapshot>(&mut self.db)
            .optional()?
            .unwrap_or_default())
    }
    pub fn read(&mut self, chat: &str, snapshot: ReadSnapshot) -> Result<(), Failure> {
        // Receipts run without holding the archive mutex. Keep newer notifications
        // and any intervening absolute count supplied by a linked device.
        sql_query("UPDATE chats SET unread=max(0,unread-?),epoch=epoch+1 WHERE chat=? AND epoch=?")
            .bind::<BigInt, _>(snapshot.unread)
            .bind::<Text, _>(chat)
            .bind::<BigInt, _>(snapshot.epoch)
            .execute(&mut self.db)?;
        Ok(())
    }
    pub fn media(
        &mut self,
        chat: &str,
        id: &str,
    ) -> Result<Option<(Option<wa::Message>, Value)>, Failure> {
        let Some(row) = sql_query("SELECT raw,data FROM messages WHERE chat=? AND id=?")
            .bind::<Text, _>(chat)
            .bind::<Text, _>(id)
            .get_result::<Blob>(&mut self.db)
            .optional()?
        else {
            return Ok(None);
        };
        let msg = if row.raw.is_empty() {
            None
        } else {
            let decoded = protobuf_codec::message_decode(&row.raw)?;
            media::reference(&decoded).map(|(_, m)| m)
        };
        Ok(Some((msg, serde_json::from_str(&row.data)?)))
    }
    pub fn next_message(&mut self, chat: &str, id: &str) -> Result<Option<Value>, Failure> {
        let row = sql_query(
            "SELECT n.data AS data FROM messages m JOIN messages n
            ON n.chat=m.chat AND (n.at,n.rowid)>(m.at,m.rowid)
            WHERE m.chat=? AND m.id=? ORDER BY n.at,n.rowid LIMIT 1",
        )
        .bind::<Text, _>(chat)
        .bind::<Text, _>(id)
        .get_result::<Row>(&mut self.db)
        .optional()?;
        Ok(row.map(|r| serde_json::from_str(&r.data)).transpose()?)
    }
}

fn fill_summary(item: &mut Value, v: &Value) {
    item["unread"] = v["unread"].clone();
    if !v["at"].is_null() {
        item["lastMessageAt"] = v["at"].clone();
    }
    if let Some(text) = v["text"].as_str() {
        item["lastMessage"] = if text.encode_utf16().count() > 100 {
            let units = text.encode_utf16().take(99).collect::<Vec<_>>();
            json!(format!("{}…", String::from_utf16_lossy(&units)))
        } else {
            json!(text)
        };
    }
}
#[test]
fn encrypted_identity_merge() -> Result<(), Failure> {
    let fixture = history_tests::FixtureDb::new("mapping");
    let path = fixture.path();
    let key = "cd".repeat(32);
    let pn = "32400111222@s.whatsapp.net";
    let lid = "700@lid";
    let group = "998@g.us";
    let mut legacy = SqliteConnection::establish(path)?;
    init(&mut legacy, &key)?;
    sql_query("CREATE TABLE names(jid TEXT PRIMARY KEY,data TEXT)").execute(&mut legacy)?;
    sql_query("INSERT INTO names VALUES (?,?)")
        .bind::<Text, _>(lid)
        .bind::<Text, _>(json!({"jid":lid,"name":"Émilie  Rose","source":"push"}).to_string())
        .execute(&mut legacy)?;
    drop(legacy);
    let mut db = Archive::open_file(path, &key)?;
    db.name(pn, "Saved", "contact")?;
    db.name(group, "Family", "group")?;
    for (chat, id, at, unread) in [
        (lid, "a", 1, true),
        (pn, "b", 2, false),
        (lid, "b", 2, true),
        (group, "c", 3, true),
    ] {
        db.add(
            chat,
            json!({"sender":lid,"fromMe":false,"id":id,"at":at}),
            &wa::Message::text("content"),
            unread,
        )?;
    }
    db.associate(lid, group)?;
    db.associate(pn, lid)?;
    assert_eq!(db.canonical(lid)?, lid);
    let mut sync = wa::HistorySync::default();
    let mut mapping = wa::PhoneNumberToLIDMapping::default();
    mapping.lid_jid = Some("700:3@lid".into());
    mapping.pn_jid = Some("32400111222@c.us".into());
    sync.phone_number_to_lid_mappings.push(mapping);
    history(&mut db, &sync, "me")?;
    db.associate_alternate(pn, lid)?;
    drop(db);
    let mut db = Archive::open_file(path, &key)?;
    assert_eq!(db.canonical("700:9@lid")?, pn);
    assert_eq!(db.summary(pn)?["name"], "Saved");
    let other = "22222222@s.whatsapp.net";
    db.name(other, "chat title", "chat")?;
    assert_eq!(db.summary(other)?["name"], "chat title");
    assert_eq!(db.recipient_name(other)?, None);
    assert_eq!(db.recipient_name(pn)?.as_deref(), Some("Saved"));
    let rows = db.contacts()?;
    assert_eq!(rows.len(), 3);
    assert_eq!(identity::resolve_name("EMILIE ROSE", &rows)?.jid, pn);
    assert_eq!(
        identity::contacts(rows.clone(), "Émi")[0]["phone"],
        "+32400111222"
    );
    assert!(matches!(
        identity::resolve_name("Émi", &rows),
        Err(RecipientError("NOT_FOUND", _))
    ));
    assert!(db.messages(lid, 10)?.0.is_empty());
    let (messages, refs) = db.messages(pn, 10)?;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["sender"], pn);
    assert_eq!(refs[0].ids, ["a", "b"]);
    assert_eq!(refs[0].participant, None);
    assert_eq!(db.read_summary(pn)?["unread"], 2);
    let (messages, refs) = db.messages(group, 10)?;
    assert_eq!(messages[0]["sender"], lid);
    assert!(messages[0].get("participant").is_none());
    assert_eq!(refs[0].participant.as_deref(), Some(lid));
    assert_eq!(refs[0].ids, ["c"]);
    db.name(lid, "Saved", "self")?;
    assert_eq!(identity::resolve_name("saved", &db.contacts()?)?.jid, pn);
    db.name("999@lid", "Saved", "contact")?;
    assert!(matches!(
        identity::resolve_name("saved", &db.contacts()?),
        Err(RecipientError("INVALID_PARAMS", _))
    ));
    db.remove_contact(lid)?;
    assert_eq!(db.contacts()?.len(), 3);
    Ok(())
}

#[test]
fn legacy_unread_survives_retention() -> Result<(), Failure> {
    let fixture = history_tests::FixtureDb::new("legacy");
    let file = fixture.path();
    let key = "ef".repeat(32);
    let chat = "12345678@s.whatsapp.net";
    let mut legacy = SqliteConnection::establish(file)?;
    init(&mut legacy, &key)?;
    sql_query("CREATE TABLE messages(chat TEXT,id TEXT,at INTEGER,unread INTEGER,data TEXT,raw BLOB,PRIMARY KEY(chat,id))").execute(&mut legacy)?;
    sql_query("WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<135)
        INSERT INTO messages SELECT ?1,i,i,1,json_object('at',i,'id',cast(i as text),'sender',?1,'text','body '||i),X'' FROM seq")
        .bind::<Text,_>(chat).execute(&mut legacy)?;
    drop(legacy);
    let mut archive = Archive::open_file(file, &key)?;
    let summary = archive.read_summary(chat)?;
    assert_eq!(summary["unread"], 135);
    assert_eq!(summary["lastMessage"], "body 135");
    let (items, _) = archive.messages(chat, 500)?;
    assert_eq!(items.len(), 100);
    assert_eq!(items[0]["id"], "36");
    for i in 136..=145 {
        archive.add(
            "111@lid",
            json!({"id":i.to_string(),"at":i,"sender":"111@lid","fromMe":false}),
            &wa::Message::text("linked"),
            true,
        )?;
    }
    archive.associate("111@lid", chat)?;
    drop(archive);
    let mut archive = Archive::open_file(file, &key)?;
    let (items, _) = archive.messages(chat, 500)?;
    assert_eq!(items.len(), 100);
    assert_eq!(items[0]["id"], "46");
    let summary = archive.read_summary(chat)?;
    assert_eq!(summary["unread"], 145);
    assert_eq!(summary["lastMessage"], "linked");
    let snapshot = archive.snapshot(chat)?;
    archive.read(chat, snapshot)?;
    drop(archive);
    let mut archive = Archive::open_file(file, &key)?;
    assert_eq!(archive.read_summary(chat)?["unread"], 0);
    Ok(())
}

#[cfg(test)]
fn imported_chat(count: usize) -> wa::HistorySync {
    use whatsapp_rust::protobuf::MessageField;
    let mut batch = wa::HistorySync::default();
    let mut c = wa::Conversation::default();
    c.id = "32400111222@s.whatsapp.net".into();
    c.name = Some("Imported".into());
    c.unread_count = Some(42);
    for n in 1..=count {
        let mut key = wa::MessageKey::default();
        key.remote_jid = Some(c.id.clone());
        key.id = Some(n.to_string());
        key.from_me = Some(false);
        let mut web = wa::WebMessageInfo::default();
        web.message_timestamp = Some(n as u64);
        web.key = MessageField::some(key);
        web.message = MessageField::some(wa::Message::text(format!("body {n}")));
        web.push_name = Some("Sender".into());
        c.messages.push(Default::default());
        c.messages.last_mut().unwrap().message = MessageField::some(web);
    }
    batch.conversations.push(c);
    batch
}

#[test]
fn interrupted_history_import() -> Result<(), Failure> {
    let file = history_tests::FixtureDb::new("interrupted-history");
    let key = "ef".repeat(32);
    let mut archive = Archive::open_file(file.path(), &key)?;
    let mut batch = imported_chat(3);
    let chat = &batch.conversations[0].id;
    let lid = "772@lid";
    let mut mapping = wa::PhoneNumberToLIDMapping::default();
    mapping.lid_jid = Some(lid.into());
    mapping.pn_jid = Some(chat.clone());
    batch.phone_number_to_lid_mappings.push(mapping);
    archive.sync_chat(chat, Some("Before"), Some(5), Some(1))?;
    let before = archive.read_summary(chat)?;
    sql_query("CREATE TEMP TRIGGER fail_import BEFORE INSERT ON messages WHEN NEW.id='3' BEGIN SELECT RAISE(ABORT,'interrupted'); END").execute(&mut archive.db)?;
    assert!(history(&mut archive, &batch, "me").is_err());
    drop(archive);
    let mut archive = Archive::open_file(file.path(), &key)?;
    assert_eq!(archive.read_summary(chat)?, before);
    assert_eq!(archive.canonical(lid)?, lid);
    assert!(archive.contacts()?.is_empty());
    assert!(archive.messages(chat, 100)?.0.is_empty());
    history(&mut archive, &batch, "me")?;
    assert_eq!(archive.canonical(lid)?, *chat);
    assert_eq!(archive.read_summary(chat)?["unread"], 42);
    assert_eq!(archive.messages(chat, 100)?.0.len(), 3);
    Ok(())
}

#[test]
fn arrival_time_survives_retention_and_restart() -> Result<(), Failure> {
    let file = history_tests::FixtureDb::new("arrival-time");
    let key = "ef".repeat(32);
    let mut archive = Archive::open_file(file.path(), &key)?;
    let batch = imported_chat(100);
    let chat = &batch.conversations[0].id;
    history(&mut archive, &batch, "me")?;
    let before = whatsapp_rust::time::now_secs() as i64;
    for (id, at) in [("zero", 0), ("negative", -1)] {
        archive.add(
            chat,
            json!({"id":id,"at":at,"fromMe":false,"sender":chat}),
            &wa::Message::text(id),
            true,
        )?;
    }
    let after = whatsapp_rust::time::now_secs() as i64;
    drop(archive);
    let mut archive = Archive::open_file(file.path(), &key)?;
    let rows = archive.messages(chat, 500)?.0;
    assert_eq!(rows.len(), 100);
    assert_eq!(rows[0]["at"], 3);
    assert_eq!(rows[98]["id"], "zero");
    assert_eq!(rows[99]["id"], "negative");
    for row in &rows[98..] {
        assert!((before..=after).contains(&row["at"].as_i64().unwrap()));
    }
    let summary = archive.read_summary(chat)?;
    assert_eq!(summary["unread"], 44);
    assert_eq!(summary["lastMessage"], "negative");
    assert_eq!(summary["lastMessageAt"], rows[99]["at"]);
    Ok(())
}

#[test]
fn large_history_import() -> Result<(), Failure> {
    let file = history_tests::FixtureDb::new("large-history");
    let key = "ef".repeat(32);
    let mut archive = Archive::open_file(file.path(), &key)?;
    let batch = imported_chat(2000);
    let chat = &batch.conversations[0].id;
    let start = std::time::Instant::now();
    history(&mut archive, &batch, "me")?;
    eprintln!("2000 history messages: {:?}", start.elapsed());
    drop(archive);
    let mut archive = Archive::open_file(file.path(), &key)?;
    let rows = archive.messages(chat, 500)?.0;
    assert_eq!(rows.len(), 100);
    assert_eq!(rows[0]["id"], "1901");
    assert_eq!(rows[99]["id"], "2000");
    assert_eq!(archive.read_summary(chat)?["lastMessage"], "body 2000");
    Ok(())
}
