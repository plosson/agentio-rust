// Only used when an otherwise valid SDK object exceeds the normal decoder's
// range. Read the fields used by each operation, preserving nulls, invalid
// list shapes, header order and duplicates for the normal Gmail validators.
use super::*;
use response::RawObject;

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
    Labels,
    Filters,
    Filter,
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
            result["headers"] =
                SdkFields::Gmail(self).rows(headers, |h| self.select(h, &["name", "value"]))?;
        }
        if !matches!(self, Self::Full | Self::Raw | Self::Attachments) {
            return Ok(result);
        }
        if let Some(raw) = part.get("body").filter(|v| v.get().starts_with('{')) {
            result["body"] = SdkFields::Gmail(self).object(raw, |body| {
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
            result["parts"] =
                SdkFields::Gmail(self).rows(parts, |child| self.part(child, depth + 1))?;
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
            Self::Attachment | Self::Labels | Self::Filter | Self::Filters => unreachable!(),
        };
        let mut message = self.select(object, keys)?;
        if let Some(payload) = object.get("payload") {
            message["payload"] =
                SdkFields::Gmail(self).object(payload, |part| self.part(part, 0))?;
        }
        Ok(message)
    }

    fn filter(self, object: &RawObject<'_>) -> Result<Value> {
        let mut result = self.select(object, &["id"])?;
        for (name, keys) in [
            (
                "criteria",
                &[
                    "from",
                    "to",
                    "subject",
                    "query",
                    "negatedQuery",
                    "hasAttachment",
                    "excludeChats",
                    "size",
                    "sizeComparison",
                ][..],
            ),
            ("action", &["addLabelIds", "removeLabelIds", "forward"][..]),
        ] {
            if let Some(raw) = object.get(name) {
                result[name] = SdkFields::Gmail(self).object(raw, |row| self.select(row, keys))?;
            }
        }
        Ok(result)
    }

    pub(in crate::google) fn recover(self, object: &RawObject<'_>) -> Result<Value> {
        let mut result = json!({});
        match self {
            Self::Search | Self::Reply | Self::ThreadLabels | Self::ThreadIds => {
                if matches!(self, Self::Search) {
                    result = self.select(object, &["resultSizeEstimate", "nextPageToken"])?;
                }
                if let Some(rows) = object.get("messages") {
                    result["messages"] = SdkFields::Gmail(self).rows(rows, |m| self.message(m))?;
                }
            }
            Self::Draft | Self::DraftReceipt => {
                if matches!(self, Self::DraftReceipt) {
                    result = self.select(object, &["id"])?;
                }
                if let Some(message) = object.get("message") {
                    result["message"] =
                        SdkFields::Gmail(self).object(message, |m| self.message(m))?;
                }
            }
            Self::Labels => {
                if let Some(labels) = object.get("labels") {
                    result["labels"] = SdkFields::Gmail(self)
                        .rows(labels, |row| self.select(row, &["id", "name", "type"]))?;
                }
            }
            Self::Filters => {
                if let Some(filters) = object.get("filter") {
                    result["filter"] =
                        SdkFields::Gmail(self).rows(filters, |row| self.filter(row))?;
                }
            }
            Self::Filter => return self.filter(object),
            Self::Attachment => return self.select(object, &["data"]),
            _ => return self.message(object),
        }
        Ok(result)
    }
}
