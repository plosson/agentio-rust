//! Operations shared by the Google Workspace editors and Drive.
use super::*;
use crate::services::fields::Shape::*;
use ureq::http::Response;

pub(super) use crate::cli::paths::input_file;

pub fn prepare(a: &mut Args) -> Result<()> {
    if a.path[0] == "gdrive" {
        return drive::prepare(a);
    }
    if a.path[0] == "gscript" {
        return script::prepare(a);
    }
    if a.path.get(1).is_some_and(|s| s == "batch") {
        let file = a.get("file").filter(|p| !p.is_empty());
        let source = match (a.get("requests-json").filter(|v| !v.is_empty()), file) {
            (None, None) => return Err(invalid("Provide --requests-json or --file")),
            (Some(_), Some(_)) => {
                return Err(invalid("--requests-json and --file are mutually exclusive"));
            }
            (Some(json), None) => json.to_owned(),
            (None, Some(path)) => match a.get("requests-json") {
                Some(raw) => raw.to_owned(),
                None => input_file(path)?,
            },
        };
        if !parse(&source)?.value.is_array() {
            return Err(invalid("Input must be a JSON array of Request objects"));
        }
        a.flags.insert("requests-json".into(), vec![source]);
    } else if a.path[0] == "gdocs" {
        docs::prepare(a)?;
    } else if a.path[0] == "gsheets" {
        sheets::validate(a)?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Document,
    Presentation,
    Spreadsheet,
    Script,
}

// A null SDK reply is distinct from an object with no optional fields.
// Report the operation that failed without retrying a possible write.
pub(super) fn check_data(data: &Value, action: &str, expression: &str) -> Result<()> {
    response::present(data, expression)
        .map_err(|Error(_, msg)| Error("API_ERROR", format!("Failed to {action}: {msg}")))
}

pub(super) fn required(value: &Value, label: &str, action: &str) -> Result<()> {
    require_field(value, label)
        .map_err(|Error(_, msg)| Error("API_ERROR", format!("Failed to {action}: {msg}")))
}

// Docs echoes replies as JSON. Decode just this field so other metadata
// cannot change the count or prevent rendering escaped UTF-16 units.
fn print_document_batch(file: &str, source: &str) -> Result<()> {
    let source = source.trim();
    if source == "null" {
        return check_data(
            &Value::Null,
            "execute batch update",
            "response.data.replies",
        );
    }
    let failure = || {
        let Error(code, reason) = SdkFields::Editor(&[]).decode_error();
        Error(code, format!("Failed to execute batch update: {reason}"))
    };
    let mut replies = JsonDocument::from(json!([]));
    if source.starts_with('{') {
        let fields: response::RawObject<'_> =
            serde_json::from_str(source).map_err(|_| failure())?;
        if let Some(raw) = fields.get("replies").filter(|v| v.get() != "null") {
            replies = JsonDocument::parse(raw.get(), false).map_err(|_| failure())?;
        }
    }
    let count = match &replies.value {
        Value::Array(rows) => rows.len().to_string(),
        Value::String(text) => replies.display(text).encode_utf16().count().to_string(),
        other => replies.display(&js_field(other, "length")),
    };
    eprintln!("Batch update applied to {file} ({count} replies)");
    let output = replies.map(|rows| {
        let mut output = json!({"documentId":file});
        output["replies"] = rows;
        output
    });
    println!("{}", output.render(true));
    Ok(())
}

type Reply = Response<ureq::Body>;
impl Kind {
    pub(super) fn check_response(
        self,
        reply: Reply,
        op: &str,
        token: &str,
        binary: bool,
    ) -> Result<Reply> {
        let status = reply.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(reply);
        }
        // The SDK exposes binary failures as status codes, even with a JSON body.
        let error = if binary {
            json!({"error":{"message":format!("Request failed with status code {status}")}})
        } else {
            read_api_error(reply, token)
        };
        Err(self.api_error(status, &error, op))
    }

    fn api_error(self, status: u16, error: &Value, op: &str) -> Error {
        if self == Kind::Document && op == "check write access to document" {
            let refusal = match error["error"]["errors"][0]["reason"].as_str() {
                Some("appNotAuthorizedToFile") => Some(concat!(
                    "agentio may not write this document: the profile was signed in with the older drive.file scope",
                    "\nSuggestion: Run: agentio profile reauth gdocs <profile>"
                )),
                Some("insufficientFilePermissions") => {
                    Some("You do not have edit access to this document")
                }
                _ => None,
            };
            if let Some(message) = refusal {
                return Error("PERMISSION_DENIED", message.into());
            }
        }
        let code = service_status(status, &error["error"]["code"]);
        let message = error["error"]["message"]
            .as_str()
            .unwrap_or("Google API error");
        self.operation_error(code, message, op)
    }

    pub(super) fn operation_error(self, status: u16, message: &str, op: &str) -> Error {
        let denied = if self == Self::Script {
            "Insufficient permissions for this script project".to_string()
        } else {
            format!("Insufficient permissions to access this {}", self.noun())
        };
        let missing = format!("{} not found", self.label());
        let (code, message) = match status {
            401 => ("AUTH_FAILED", "OAuth token expired or invalid"),
            403 => ("PERMISSION_DENIED", denied.as_str()),
            404 => ("NOT_FOUND", missing.as_str()),
            429 => (
                "RATE_LIMITED",
                "Rate limit exceeded, please try again later",
            ),
            _ => ("API_ERROR", message),
        };
        Error(code, format!("Failed to {op}: {message}"))
    }
    pub(super) fn request(
        self,
        client: &Client,
        method: &str,
        path: &str,
        payload: impl services::JsonBody,
        op: &str,
    ) -> Result<Value> {
        self.request_fields(client, method, path, payload, op, SdkFields::All)
    }

    pub(super) fn request_fields(
        self,
        client: &Client,
        method: &str,
        path: &str,
        payload: impl services::JsonBody,
        op: &str,
        fields: SdkFields<'_>,
    ) -> Result<Value> {
        let token = client
            .token()
            .map_err(|Error(code, msg)| Error(code, format!("Failed to {op}: {msg}")))?;
        let reply = client
            .send(method, path, token, payload, fields)
            .map_err(|Error(_, msg)| Error("API_ERROR", format!("Failed to {op}: {msg}")))?;
        if !reply.status().is_success() {
            return Err(self.api_error(reply.status().as_u16(), reply.body(), op));
        }
        Ok(reply.into_body())
    }

    // Each editor recognizes its own URL shape. Passing a link for a
    // different service must not select a writable file by accident.
    pub(super) fn editor_id(self, raw: &str) -> Result<&str> {
        let marker = match self {
            Self::Document => "/document/d/",
            Self::Spreadsheet => "/spreadsheets/d/",
            Self::Presentation => "/presentation/d/",
            Self::Script => unreachable!("Apps Script uses opaque project IDs"),
        };
        let extract = |marker: &str| link_id(raw, &[marker]);
        let file = extract(marker)
            .or_else(|| {
                if self == Self::Document {
                    None
                } else {
                    extract("id=")
                }
            })
            .unwrap_or(raw);
        checked_id(file)
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Presentation => "presentation",
            Self::Spreadsheet => "spreadsheet",
            Self::Script => "script project",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Document => "Document",
            Self::Presentation => "Presentation",
            Self::Spreadsheet => "Spreadsheet",
            Self::Script => "Script project",
        }
    }
    pub(super) fn url(self, id: &str) -> String {
        let path = if self == Self::Spreadsheet {
            "spreadsheets"
        } else {
            self.noun()
        };
        format!("https://docs.google.com/{path}/d/{id}")
    }
    pub(super) fn link(self, file: &Value) -> String {
        if js_truthy(&file["webViewLink"]) {
            js_label(&file["webViewLink"])
        } else {
            self.url(&js_label(&file["id"]))
        }
    }

    fn list_rows<'a>(self, data: &'a Value, action: &str) -> Result<&'a [Value]> {
        let rows = response::rows(
            data,
            "files",
            r#"(await this.drive.files.list({
        pageSize: Math.min(limit, 100),
        q,
        fields: "files(id,name,owners,createdTime,modifiedTime,webViewLink)",
        orderBy: "modifiedTime desc"
      })).data.files"#,
            &format!(
                r#"(file) => ({{
        id: required(file.id, "ID in Google response"),
        title: file.name || "Untitled",
        owner: file.owners?.[0]?.displayName || file.owners?.[0]?.emailAddress || void 0,
        createdTime: file.createdTime || void 0,
        modifiedTime: file.modifiedTime || void 0,
        webViewLink: file.webViewLink || `{}`
      }})"#,
                self.url("${file.id}")
            ),
        )
        .map_err(|Error(_, msg)| Error("API_ERROR", format!("Failed to {action}: {msg}")))?;
        for file in rows {
            check_data(file, action, "file.id")?;
            required(&file["id"], "ID", action)?;
        }
        Ok(rows)
    }
    pub(super) fn list(self, a: &Args, drive: &Client) -> Result<()> {
        let kind = self.noun();
        let mut q = format!("mimeType='application/vnd.google-apps.{kind}' and trashed=false");
        if let Some(filter) = a.get("query").filter(|s| !s.is_empty()) {
            q.push_str(&format!(" and {filter}"));
        }
        let path = query(
            "/files",
            &[
                ("q", q),
                ("pageSize", limit(a, 10, 100)),
                (
                    "fields",
                    "files(id,name,owners,createdTime,modifiedTime,webViewLink)".into(),
                ),
                ("orderBy", "modifiedTime desc".into()),
            ],
        );
        let action = format!("list {kind}s");
        let data = self.request_fields(
            drive,
            "GET",
            &path,
            Value::Null,
            &action,
            SdkFields::Editor(&[(
                "files",
                Rows(&[
                    ("id", Keep),
                    ("name", Keep),
                    ("webViewLink", Keep),
                    ("modifiedTime", Keep),
                    (
                        "owners",
                        Rows(&[("displayName", Keep), ("emailAddress", Keep)]),
                    ),
                ]),
            )]),
        )?;
        let docs = self.list_rows(&data, &action)?;
        if docs.is_empty() {
            println!("No {kind}s found");
            return Ok(());
        }
        println!("{}s ({})\n", self.label(), docs.len());
        for (i, f) in docs.iter().enumerate() {
            let name = file_label(f, "name", "Untitled");
            println!("[{}] {name}\n    ID: {}", i + 1, js_label(&f["id"]));
            let owner = &f["owners"][0];
            if let Some(value) = ["displayName", "emailAddress"]
                .iter()
                .map(|k| &owner[*k])
                .find(|v| js_truthy(v))
            {
                println!("    Owner: {}", js_label(value));
            }
            if js_truthy(&f["modifiedTime"]) {
                println!("    Modified: {}", js_label(&f["modifiedTime"]));
            }
            println!("    Link: {}\n", self.link(f));
        }
        Ok(())
    }

    pub(super) fn created(self, id: &Value, title: String, url: &Value) {
        let id = js_label(id);
        let url = if js_truthy(url) {
            js_label(url)
        } else {
            self.url(&id)
        };
        println!(
            "{} created\nID: {id}\nTitle: {title}\nURL: {url}",
            self.label()
        );
    }

    pub(super) fn copy(self, ctx: &Context, drive: &Client, file: &str) -> Result<()> {
        let a = ctx.args;
        ctx.writable(&format!("copy {}", self.noun()))?;
        let title = a.arg(1)?;
        let mut fields = json!({"name":title});
        if let Some(parent) = a.get("parent").filter(|s| !s.is_empty()) {
            fields["parents"] = json!([parent]);
        }
        let res = self.request_fields(
            drive,
            "POST",
            &format!("/files/{}/copy?fields=id,name,webViewLink", enc(file)),
            fields,
            &format!("copy {}", self.noun()),
            SdkFields::Object(&["id", "name", "webViewLink"]),
        )?;
        let action = format!("copy {}", self.noun());
        check_data(&res, &action, "response.data.id")?;
        required(&res["id"], "ID", &action)?;
        self.created(
            &res["id"],
            file_label(&res, "name", title),
            &res["webViewLink"],
        );
        Ok(())
    }

    pub(super) fn batch(self, ctx: &Context, api: &Client, file: &str) -> Result<()> {
        ctx.writable("execute batch update")?;
        let requests = parse(ctx.args.get("requests-json").unwrap_or_default())?;
        if requests.value.as_array().is_none_or(Vec::is_empty) {
            return Err(invalid("requests must be a non-empty array"));
        }
        let mut data = self.request_fields(
            api,
            "POST",
            &format!("/{}:batchUpdate", enc(file)),
            requests.wrap("requests"),
            "execute batch update",
            if self == Self::Document {
                SdkFields::JsonSource
            } else {
                SdkFields::Editor(&[("replies", Length)])
            },
        )?;
        if self == Self::Document {
            return print_document_batch(file, data.as_str().unwrap_or_default());
        }
        let expression = match self {
            Self::Spreadsheet => {
                "(await this.sheets.spreadsheets.batchUpdate({
          spreadsheetId,
          requestBody: { requests }
        })).data.replies"
            }
            Self::Presentation => {
                "(await this.slides.presentations.batchUpdate({
          presentationId,
          requestBody: { requests }
        })).data.replies"
            }
            Self::Document | Self::Script => unreachable!(),
        };
        check_data(&data, "execute batch update", expression)?;
        // Sheets and Slides only expose replies?.length ?? 0.
        let replies = data
            .get_mut("replies")
            .map(Value::take)
            .filter(|value| !value.is_null())
            .unwrap_or_else(|| json!([]));
        let count = match &replies {
            Value::Array(rows) => rows.len().to_string(),
            Value::String(text) => text.encode_utf16().count().to_string(),
            _ if replies["length"].is_null() => "0".into(),
            _ => js_label(&replies["length"]),
        };
        println!("Batch update applied to {file}\n  Replies: {count}");
        Ok(())
    }

    pub(super) fn export(self, a: &Args, drive: &Client, file: &str) -> Result<()> {
        let (default, allowed, hint) = match self {
            Self::Presentation => ("pptx", &["pptx", "pdf", "odp"][..], "Use pptx, pdf, or odp"),
            Self::Spreadsheet => (
                "xlsx",
                &["xlsx", "pdf", "csv", "ods", "tsv"][..],
                "Use xlsx, pdf, csv, ods, or tsv",
            ),
            Self::Document => return Err(invalid("Use gdocs get")),
            Self::Script => return Err(invalid("Use gscript pull")),
        };
        let fmt = a.get("format").unwrap_or(default).to_ascii_lowercase();
        if !allowed.contains(&fmt.as_str()) {
            return Err(invalid(format!(
                "Unknown format: {fmt}\nSuggestion: {hint}"
            )));
        }
        let output = a
            .get("output")
            .ok_or_else(|| invalid("Output file required"))?;
        let url = query(
            &format!("{}/files/{}/export", drive.base, enc(file)),
            &[("mimeType", mime(&fmt)?.into())],
        );
        let operation = format!("export {}", self.noun());
        let reply = drive.media(&url, &operation)?;
        let mut response = self.check_response(reply, &operation, drive.token()?, true)?;
        let size = save_download(&mut response.body_mut().as_reader(), output)?;
        println!("Exported to {output}\n  Format: {fmt}\n  Size: {size} bytes");
        Ok(())
    }
}
