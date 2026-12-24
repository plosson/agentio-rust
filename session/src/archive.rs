use super::*;
use diesel::{
    Connection,
    prelude::*,
    sql_query,
    sql_types::{BigInt, Binary, Integer, Text},
};
use std::collections::BTreeMap;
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
pub struct Archive {
    db: SqliteConnection,
}
impl Archive {
    pub fn open(key: &str) -> Result<Self, Failure> {
        Self::open_file("messages.db", key)
    }
    fn open_file(path: &str, key: &str) -> Result<Self, Failure> {
        let mut db = SqliteConnection::establish(path)?;
        init(&mut db, key)?;
        sql_query("CREATE TABLE IF NOT EXISTS messages(chat TEXT,id TEXT,at INTEGER,unread INTEGER,data TEXT,raw BLOB,PRIMARY KEY(chat,id))").execute(&mut db)?;
        sql_query("CREATE INDEX IF NOT EXISTS by_chat ON messages(chat,at DESC)")
            .execute(&mut db)?;
        db.transaction::<_,Failure,_>(|db|{
            sql_query("CREATE TABLE IF NOT EXISTS aliases(lid TEXT PRIMARY KEY,pn TEXT NOT NULL)").execute(db)?;
            sql_query("CREATE TABLE IF NOT EXISTS labels(jid TEXT,source TEXT,name TEXT NOT NULL,PRIMARY KEY(jid,source))").execute(db)?;
            // Older archives retained only the last name seen for each recipient.
            if sql_query("SELECT name AS data FROM sqlite_master WHERE type='table' AND name='names'").get_result::<Row>(db).optional()?.is_some(){
                sql_query("INSERT OR IGNORE INTO labels SELECT jid,CASE json_extract(data,'$.source') WHEN 'push' THEN 'self' WHEN 'chat' THEN CASE WHEN jid LIKE '%@g.us' THEN 'group' ELSE 'chat' END ELSE json_extract(data,'$.source') END,json_extract(data,'$.name') FROM names").execute(db)?;
                sql_query("DROP TABLE names").execute(db)?;
            }
            Ok(())
        })?;
        Ok(Self { db })
    }
    pub fn canonical(&mut self, raw: &str) -> Result<String, Failure> {
        let id = identity::normalize(raw).unwrap_or_else(|| raw.to_owned());
        if !id.ends_with("@lid") {
            return Ok(id);
        }
        Ok(sql_query("SELECT pn AS data FROM aliases WHERE lid=?")
            .bind::<Text, _>(&id)
            .get_result::<Row>(&mut self.db)
            .optional()?
            .map(|r| r.data)
            .unwrap_or(id))
    }
    pub fn associate(&mut self, a: &str, b: &str) -> Result<(), Failure> {
        let (Some(mut lid), Some(mut pn)) = (identity::normalize(a), identity::normalize(b)) else {
            return Ok(());
        };
        if pn.ends_with("@lid") {
            std::mem::swap(&mut lid, &mut pn);
        }
        if !lid.ends_with("@lid") || !pn.ends_with("@s.whatsapp.net") || self.canonical(&lid)? == pn
        {
            return Ok(());
        }
        self.db.transaction::<_,Failure,_>(|db|{
            sql_query("INSERT OR REPLACE INTO aliases VALUES (?,?)").bind::<Text,_>(&lid).bind::<Text,_>(&pn).execute(db)?;
            sql_query("INSERT OR IGNORE INTO labels SELECT ?,source,name FROM labels WHERE jid=?").bind::<Text,_>(&pn).bind::<Text,_>(&lid).execute(db)?;
            sql_query("DELETE FROM labels WHERE jid=?").bind::<Text,_>(&lid).execute(db)?;
            // Keep the original participant for group receipts. A duplicate sync must
            // not resurrect a message that was already marked as read.
            sql_query("UPDATE OR IGNORE messages SET chat=? WHERE chat=?").bind::<Text,_>(&pn).bind::<Text,_>(&lid).execute(db)?;
            sql_query("DELETE FROM messages WHERE chat=?").bind::<Text,_>(&lid).execute(db)?;
            sql_query("UPDATE messages SET data=json_set(data,'$.sender',?) WHERE chat=? AND json_extract(data,'$.sender')=?").bind::<Text,_>(&pn).bind::<Text,_>(&pn).bind::<Text,_>(&lid).execute(db)?;
            Ok(())
        })
    }
    pub fn name(&mut self, jid: &str, name: &str, source: &str) -> Result<(), Failure> {
        if name.trim().is_empty() || identity::normalize(jid).is_none() {
            return Ok(());
        }
        let id = self.canonical(jid)?;
        sql_query("INSERT OR REPLACE INTO labels VALUES (?,?,?)")
            .bind::<Text, _>(id)
            .bind::<Text, _>(source)
            .bind::<Text, _>(name)
            .execute(&mut self.db)?;
        Ok(())
    }
    pub fn remove_contact(&mut self, jid: &str) -> Result<(), Failure> {
        let id = self.canonical(jid)?;
        sql_query("DELETE FROM labels WHERE jid=? AND source='contact'")
            .bind::<Text, _>(id)
            .execute(&mut self.db)?;
        Ok(())
    }
    pub fn add(
        &mut self,
        chat: &str,
        mut info: Value,
        msg: &wa::Message,
        unread: bool,
    ) -> Result<(), Failure> {
        let chat = self.canonical(chat)?;
        if !valid_jid(&chat) || s(&info, "id").is_empty() {
            return Ok(());
        }
        let sender = s(&info, "sender");
        if chat.ends_with("@g.us") && info["fromMe"] != true {
            info["participant"] = json!(sender);
        }
        info["sender"] = json!(self.canonical(s(&info, "sender"))?);
        if info["fromMe"] == true || s(&info, "senderName").is_empty() {
            info.as_object_mut().unwrap().remove("senderName");
        }
        let media = media_info(msg);
        if !media.is_null() {
            info["media"] = media
        }
        let text = msg.text_content().unwrap_or_default();
        if text.is_empty() && info["media"].is_null() {
            return Ok(());
        }
        info["text"] = json!(if text.is_empty() {
            format!("[{}]", s(&info["media"], "type"))
        } else {
            text.to_string()
        });
        let raw = if info["media"].is_null() {
            vec![]
        } else {
            protobuf_codec::message_to_vec(msg)
        };
        sql_query("INSERT OR IGNORE INTO messages VALUES (?,?,?,?,?,?)")
            .bind::<Text, _>(chat)
            .bind::<Text, _>(s(&info, "id"))
            .bind::<BigInt, _>(info["at"].as_i64().unwrap_or_default())
            .bind::<Integer, _>(i32::from(unread))
            .bind::<Text, _>(info.to_string())
            .bind::<Binary, _>(raw)
            .execute(&mut self.db)?;
        Ok(())
    }
    pub fn contacts(&mut self) -> Result<Vec<Value>, Failure> {
        let mut rows = vec![];
        for row in sql_query("SELECT json_object('jid',jid,'name',name,'source',source) AS data FROM labels WHERE source!='chat' ORDER BY jid,CASE source WHEN 'contact' THEN 1 WHEN 'self' THEN 2 ELSE 3 END").load::<Row>(&mut self.db)?{
            let mut item:Value=serde_json::from_str(&row.data)?;
            if let Some(number)=phone(s(&item,"jid")){item["phone"]=json!(number)}
            rows.push(item);
        }
        Ok(identity::contacts(rows, ""))
    }
    pub fn summary(&mut self, chat: &str) -> Result<Value, Failure> {
        let mut d = json!({"id":chat,"isGroup":chat.ends_with("@g.us")});
        if let Some(num) = phone(chat) {
            d["phone"] = json!(num)
        }
        if let Some(row)=sql_query("SELECT name AS data FROM labels WHERE jid=? ORDER BY CASE source WHEN 'contact' THEN 1 WHEN 'group' THEN 2 WHEN 'chat' THEN 3 ELSE 4 END LIMIT 1").bind::<Text,_>(chat).get_result::<Row>(&mut self.db).optional()?{
            d["name"]=json!(row.data);
        }
        Ok(d)
    }
    pub fn read_summary(&mut self, chat: &str) -> Result<Value, Failure> {
        let mut item = self.summary(chat)?;
        let row=sql_query("SELECT json_object('unread',coalesce(sum(unread),0),'at',max(at),'text',json_extract(data,'$.text')) AS data FROM messages WHERE chat=?").bind::<Text,_>(chat).get_result::<Row>(&mut self.db)?;
        let v: Value = serde_json::from_str(&row.data)?;
        fill_summary(&mut item, &v);
        Ok(item)
    }
    pub fn conversations(&mut self, unread: bool, limit: usize) -> Result<Value, Failure> {
        let rows=sql_query("SELECT json_object('chat',chat,'unread',sum(unread),'at',max(at),'text',json_extract(data,'$.text')) AS data FROM messages GROUP BY chat ORDER BY max(at) DESC,chat").load::<Row>(&mut self.db)?;
        let mut out = vec![];
        for row in rows {
            let v: Value = serde_json::from_str(&row.data)?;
            if unread && v["unread"] == 0 {
                continue;
            }
            let mut item = self.summary(s(&v, "chat"))?;
            fill_summary(&mut item, &v);
            out.push(item);
            if out.len() >= limit {
                break;
            }
        }
        Ok(json!(out))
    }
    pub fn messages(
        &mut self,
        chat: &str,
        last: usize,
    ) -> Result<(Vec<Value>, BTreeMap<String, Vec<String>>), Failure> {
        let rows=sql_query("SELECT json_set(data,'$.unread',unread) as data FROM messages WHERE chat=? ORDER BY at DESC,rowid DESC LIMIT ?").bind::<Text,_>(chat).bind::<Integer,_>(last as i32).load::<Row>(&mut self.db)?;
        let mut msgs = vec![];
        let mut pending = BTreeMap::<String, Vec<String>>::new();
        for row in rows.into_iter().rev() {
            let mut v: Value = serde_json::from_str(&row.data)?;
            if v["unread"] == 1 {
                pending
                    .entry(
                        v["participant"]
                            .as_str()
                            .unwrap_or(s(&v, "sender"))
                            .to_string(),
                    )
                    .or_default()
                    .push(s(&v, "id").to_string())
            }
            v.as_object_mut().unwrap().remove("unread");
            v.as_object_mut().unwrap().remove("participant");
            v["sender"] = json!(self.canonical(s(&v, "sender"))?);
            msgs.push(v)
        }
        Ok((msgs, pending))
    }
    pub fn read(&mut self, chat: &str, ids: &[String]) -> Result<(), Failure> {
        for id in ids {
            sql_query("UPDATE messages SET unread=0 WHERE chat=? AND id=?")
                .bind::<Text, _>(chat)
                .bind::<Text, _>(id)
                .execute(&mut self.db)?;
        }
        Ok(())
    }
    pub fn media(&mut self, chat: &str, id: &str) -> Result<(wa::Message, Value), Failure> {
        let raw = sql_query("SELECT raw FROM messages WHERE chat=? AND id=?")
            .bind::<Text, _>(chat)
            .bind::<Text, _>(id)
            .get_result::<Blob>(&mut self.db)?;
        let data = sql_query("SELECT data FROM messages WHERE chat=? AND id=?")
            .bind::<Text, _>(chat)
            .bind::<Text, _>(id)
            .get_result::<Row>(&mut self.db)?;
        Ok((
            protobuf_codec::message_decode(&raw.raw)?,
            serde_json::from_str(&data.data)?,
        ))
    }
}

fn fill_summary(item: &mut Value, v: &Value) {
    item["unread"] = v["unread"].clone();
    if let Some(text) = v["text"].as_str() {
        item["lastMessageAt"] = v["at"].clone();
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
    let path = "mapping-test.db";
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
    assert_eq!(db.canonical(lid)?, lid);
    let mut sync = wa::HistorySync::default();
    let mut mapping = wa::PhoneNumberToLIDMapping::default();
    mapping.lid_jid = Some("700:3@lid".into());
    mapping.pn_jid = Some("32400111222@c.us".into());
    sync.phone_number_to_lid_mappings.push(mapping);
    history(&mut db, &sync)?;
    db.associate(pn, lid)?;
    drop(db);
    let mut db = Archive::open_file(path, &key)?;
    assert_eq!(db.canonical("700:9@lid")?, pn);
    assert_eq!(db.summary(pn)?["name"], "Saved");
    let rows = db.contacts()?;
    assert_eq!(rows.len(), 3);
    assert_eq!(target("EMILIE ROSE", &rows)?.jid, pn);
    assert_eq!(
        identity::contacts(rows.clone(), "Émi")[0]["phone"],
        "+32400111222"
    );
    assert!(matches!(
        target("Émi", &rows),
        Err(RecipientError("NOT_FOUND", _))
    ));
    assert!(db.messages(lid, 10)?.0.is_empty());
    let (messages, refs) = db.messages(pn, 10)?;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["sender"], pn);
    assert_eq!(refs[pn], ["a"]);
    let (messages, refs) = db.messages(group, 10)?;
    assert_eq!(messages[0]["sender"], pn);
    assert!(messages[0].get("participant").is_none());
    assert_eq!(refs[lid], ["c"]);
    db.name(lid, "Saved", "self")?;
    assert_eq!(target("saved", &db.contacts()?)?.jid, pn);
    db.name("999@lid", "Saved", "contact")?;
    assert!(matches!(
        target("saved", &db.contacts()?),
        Err(RecipientError("INVALID_PARAMS", _))
    ));
    db.remove_contact(lid)?;
    assert_eq!(db.contacts()?.len(), 3);
    Ok(())
}
