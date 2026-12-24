use super::*;
use diesel::{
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
        let mut db = SqliteConnection::establish("messages.db")?;
        init(&mut db, key)?;
        sql_query("CREATE TABLE IF NOT EXISTS messages(chat TEXT,id TEXT,at INTEGER,unread INTEGER,data TEXT,raw BLOB,PRIMARY KEY(chat,id))").execute(&mut db)?;
        sql_query("CREATE INDEX IF NOT EXISTS by_chat ON messages(chat,at DESC)")
            .execute(&mut db)?;
        sql_query("CREATE TABLE IF NOT EXISTS names(jid TEXT PRIMARY KEY,data TEXT)")
            .execute(&mut db)?;
        Ok(Self { db })
    }
    pub fn name(&mut self, jid: &str, name: &str, source: &str) -> Result<(), Failure> {
        if name.is_empty() || jid.is_empty() {
            return Ok(());
        }
        let row = json!({"name":name,"jid":jid,"source":source,"phone":phone(jid)});
        sql_query("INSERT OR REPLACE INTO names VALUES (?,?)")
            .bind::<Text, _>(jid)
            .bind::<Text, _>(row.to_string())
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
        if !valid_jid(chat) || s(&info, "id").is_empty() {
            return Ok(());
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
        sql_query("SELECT data FROM names ORDER BY json_extract(data,'$.name') COLLATE NOCASE")
            .load::<Row>(&mut self.db)?
            .into_iter()
            .map(|r| Ok(serde_json::from_str(&r.data)?))
            .collect()
    }
    pub fn summary(&mut self, chat: &str) -> Result<Value, Failure> {
        let mut d = json!({"id":chat,"phone":phone(chat),"isGroup":chat.ends_with("@g.us")});
        if let Some(row) = sql_query("SELECT data FROM names WHERE jid=?")
            .bind::<Text, _>(chat)
            .get_result::<Row>(&mut self.db)
            .optional()?
        {
            d["name"] = serde_json::from_str::<Value>(&row.data)?["name"].clone()
        }
        Ok(d)
    }
    pub fn conversations(&mut self, unread: bool, limit: usize) -> Result<Value, Failure> {
        let rows=sql_query("SELECT json_object('chat',chat,'unread',sum(unread),'at',max(at),'text',json_extract(data,'$.text')) AS data FROM messages GROUP BY chat ORDER BY max(at) DESC").load::<Row>(&mut self.db)?;
        let mut out = vec![];
        for row in rows {
            let v: Value = serde_json::from_str(&row.data)?;
            if unread && v["unread"] == 0 {
                continue;
            }
            let mut item = self.summary(s(&v, "chat"))?;
            item["unread"] = v["unread"].clone();
            item["lastMessageAt"] = v["at"].clone();
            item["lastMessage"] = v["text"].clone();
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
                    .entry(s(&v, "sender").to_string())
                    .or_default()
                    .push(s(&v, "id").to_string())
            }
            v.as_object_mut().unwrap().remove("unread");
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
