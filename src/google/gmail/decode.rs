// Only used when an otherwise valid SDK object exceeds the normal decoder's
// range. Read the fields used by each operation, preserving nulls, invalid
// list shapes, header order and duplicates for the normal Gmail validators.
use super::*;
use response::RawObject;
use serde_json::value::RawValue;

#[derive(Clone, Copy)]
pub(in crate::google) enum View {
    Search,
    Metadata,
    Full,
    Raw,
    Attachments,
    Attachment,
    Draft,
    DraftReceipt,
    Reply,
    ThreadLabels,
    ThreadIds,
}

impl View {
    pub(in crate::google) fn includes_content(self) -> bool {
        matches!(
            self,
            Self::Full | Self::Raw | Self::Reply | Self::Attachments | Self::Attachment
        )
    }

    pub(super) fn get(self, client: &Client, path: &str) -> Result<Value> {
        client
            .request_decoded("GET", path, Value::Null, SdkFields::Gmail(self))
            .map_err(|(_, _, e)| e)
    }

    fn invalid(self) -> Error {
        SdkFields::Gmail(self).decode_error()
    }

    fn select(self, object: &RawObject<'_>, keys: &[&str]) -> Result<Value> {
        SdkFields::Gmail(self).select(object, keys)
    }

    fn object(
        self,
        raw: &RawValue,
        project: impl FnOnce(&RawObject<'_>) -> Result<Value>,
    ) -> Result<Value> {
        if !raw.get().starts_with('{') {
            return parse_bounded(raw.get().as_bytes()).map_err(|_| self.invalid());
        }
        let fields = serde_json::from_str(raw.get()).map_err(|_| self.invalid())?;
        project(&fields)
    }

    fn rows(
        self,
        raw: &RawValue,
        project: impl Fn(&RawObject<'_>) -> Result<Value>,
    ) -> Result<Value> {
        if !raw.get().starts_with('[') {
            return parse_bounded(raw.get().as_bytes()).map_err(|_| self.invalid());
        }
        let rows: Vec<&RawValue> = serde_json::from_str(raw.get()).map_err(|_| self.invalid())?;
        rows.into_iter()
            .map(|row| self.object(row, &project))
            .collect::<Result<Vec<_>>>()
            .map(Value::Array)
    }

    fn part(self, part: &RawObject<'_>, depth: usize) -> Result<Value> {
        // Each MIME level adds a parts array and an object.
        if depth >= 256 {
            return Err(self.invalid());
        }
        let mut result = match self {
            Self::Full => self.select(part, &["filename", "mimeType"])?,
            Self::Raw | Self::Attachments => self.select(part, &["filename"])?,
            _ => json!({}),
        };
        if depth == 0
            && !matches!(self, Self::Attachments)
            && let Some(headers) = part.get("headers")
        {
            result["headers"] = self.rows(headers, |h| self.select(h, &["name", "value"]))?;
        }
        if !matches!(self, Self::Full | Self::Raw | Self::Attachments) {
            return Ok(result);
        }
        if let Some(raw) = part.get("body").filter(|v| v.get().starts_with('{')) {
            result["body"] = self.object(raw, |body| {
                let mut selected = self.select(body, &["attachmentId"])?;
                if !matches!(self, Self::Attachments)
                    && js_truthy(&selected["attachmentId"])
                    && let Some(size) = body.get("size")
                {
                    selected["size"] =
                        parse_bounded(size.get().as_bytes()).map_err(|_| self.invalid())?;
                }
                if matches!(self, Self::Full)
                    && matches!(
                        result["mimeType"].as_str(),
                        Some("text/plain" | "text/html")
                    )
                    && let Some(data) = body.get("data")
                {
                    selected["data"] =
                        parse_bounded(data.get().as_bytes()).map_err(|_| self.invalid())?;
                }
                Ok(selected)
            })?;
        }
        if let Some(parts) = part.get("parts") {
            result["parts"] = self.rows(parts, |child| self.part(child, depth + 1))?;
        }
        Ok(result)
    }

    fn message(self, object: &RawObject<'_>) -> Result<Value> {
        let keys: &[&str] = match self {
            Self::Attachments => &[],
            Self::Draft => &["threadId"],
            Self::Reply => &["labelIds"],
            Self::ThreadLabels => return self.select(object, &["labelIds"]),
            Self::ThreadIds => return self.select(object, &["id"]),
            Self::Search | Self::DraftReceipt => return self.select(object, &["id", "threadId"]),
            Self::Metadata => &["id", "threadId", "labelIds", "snippet"],
            Self::Raw => &["id", "threadId", "labelIds", "raw"],
            Self::Full => &["id", "threadId", "labelIds"],
            Self::Attachment => unreachable!(),
        };
        let mut message = self.select(object, keys)?;
        if let Some(payload) = object.get("payload") {
            message["payload"] = self.object(payload, |part| self.part(part, 0))?;
        }
        Ok(message)
    }

    pub(in crate::google) fn recover(self, object: &RawObject<'_>) -> Result<Value> {
        let mut result = json!({});
        match self {
            Self::Search | Self::Reply | Self::ThreadLabels | Self::ThreadIds => {
                if matches!(self, Self::Search) {
                    result = self.select(object, &["resultSizeEstimate", "nextPageToken"])?;
                }
                if let Some(rows) = object.get("messages") {
                    result["messages"] = self.rows(rows, |m| self.message(m))?;
                }
            }
            Self::Draft | Self::DraftReceipt => {
                if matches!(self, Self::DraftReceipt) {
                    result = self.select(object, &["id"])?;
                }
                if let Some(message) = object.get("message") {
                    result["message"] = self.object(message, |m| self.message(m))?;
                }
            }
            Self::Attachment => return self.select(object, &["data"]),
            _ => return self.message(object),
        }
        Ok(result)
    }
}
