//! JS strings can contain isolated UTF-16 units. Keep these out of Rust
//! strings and restore their escapes only when writing a JSON document.
use super::*;

pub(crate) struct Document {
    pub value: Value,
    encoded: bool,
}

impl From<Value> for Document {
    fn from(value: Value) -> Self {
        Self {
            value,
            encoded: false,
        }
    }
}

impl Document {
    /// Decode selected fields without materializing the rest of the tree.
    /// Encode the source before selection so even escaped object keys work.
    pub fn project(
        raw: &str,
        select: impl FnOnce(&str) -> serde_json::Result<Value>,
    ) -> serde_json::Result<Self> {
        let safe = encode(raw, false);
        Ok(Self {
            value: select(safe.as_deref().unwrap_or(raw))?,
            encoded: safe.is_some(),
        })
    }

    pub fn parse(raw: &str, as_text: bool) -> serde_json::Result<Self> {
        match json_for_output(raw) {
            Ok(value) => Ok(value.into()),
            Err(error) => {
                let Some(safe) = encode(raw, as_text) else {
                    return Err(error);
                };
                let value = json_for_output(&safe).map_err(|e| {
                    // Mask each isolated unit with an equal-width escape to
                    // locate any real syntax error in the original document.
                    if as_text {
                        return e;
                    }
                    encode(raw, true)
                        .and_then(|masked| json_for_output(&masked).err())
                        .unwrap_or(error)
                })?;
                Ok(Self {
                    value,
                    encoded: !as_text,
                })
            }
        }
    }

    /// Collect fields from multiple projected pages. Every projected page
    /// escapes literal NULs, even those without isolated UTF-16 units.
    pub fn take_projected(&mut self, page: Self) -> Value {
        self.encoded |= page.encoded;
        page.value
    }

    /// Stdin can contain NULs even before any response requires escaping.
    /// Reserve them now so a later page cannot change an earlier input.
    pub fn input_string(&mut self, value: String) -> Value {
        Value::String(self.input_key(value))
    }

    pub fn input_key(&mut self, value: String) -> String {
        if value.contains('\0') {
            self.encoded = true;
            value.replace('\0', "\0!")
        } else {
            value
        }
    }

    /// Keep stored fields distinct from markers in a provider response.
    pub fn literal(&self, value: &Value) -> Value {
        if !self.encoded {
            return value.clone();
        }
        match value {
            Value::String(s) => s.replace('\0', "\0!").into(),
            Value::Array(items) => Value::Array(items.iter().map(|v| self.literal(v)).collect()),
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(k, v)| (k.replace('\0', "\0!"), self.literal(v)))
                    .collect(),
            ),
            _ => value.clone(),
        }
    }

    /// Keep the string encoding when embedding the input in a request.
    pub fn map(mut self, build: impl FnOnce(Value) -> Value) -> Self {
        self.value = build(self.value);
        self
    }

    pub fn wrap(self, field: &str) -> Self {
        self.map(|value| {
            let mut object = serde_json::json!({});
            object[field] = value;
            object
        })
    }

    /// The caller prints these fields as plain text, never sends them back.
    pub fn for_display(raw: &str) -> serde_json::Result<Value> {
        let clean = encode(raw, true);
        super::js_json::json_for_display(clean.as_deref().unwrap_or(raw))
    }

    /// Convert a field name used in a plain-text summary, including NUL.
    pub fn display(&self, text: &str) -> String {
        self.display_with_loss(text).0
    }

    /// The flag distinguishes a substituted unit from a literal U+FFFD.
    /// JavaScript's encodeURIComponent rejects the former.
    pub fn display_with_loss(&self, text: &str) -> (String, bool) {
        self.decode_units(text, char::REPLACEMENT_CHARACTER)
    }

    /// A command-line query cannot contain NUL. Use it as a boundary so
    /// neither U+FFFD nor the hex digits of an isolated unit can match.
    pub fn for_matching(&self, text: String) -> String {
        if !self.encoded {
            return text;
        }
        self.decode_units(&text, '\0').0
    }

    fn decode_units(&self, text: &str, replacement: char) -> (String, bool) {
        let mut lossy = false;
        if !self.encoded {
            return (text.to_owned(), false);
        }
        let mut parts = text.split('\0');
        let mut out = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            if let Some(tail) = part.strip_prefix('!') {
                out.push('\0');
                out.push_str(tail);
            } else if matches!(hex_unit(part), Some(0xd800..=0xdfff)) {
                lossy = true;
                out.push(replacement);
                out.push_str(&part[4..]);
            } else {
                out.push('\0');
                out.push_str(part);
            }
        }
        (out, lossy)
    }

    pub fn preview(&mut self, text: &str, limit: usize, structured: bool) -> String {
        let mut units = text.encode_utf16().peekable();
        let mut out = Vec::new();
        for _ in 0..limit {
            let Some(unit) = units.next() else { break };
            out.push(unit);
            if self.encoded && unit == 0 {
                // Both NUL + "!" and NUL + four hex digits represent one unit.
                let extra = if units.peek() == Some(&u16::from(b'!')) {
                    1
                } else {
                    4
                };
                out.extend(units.by_ref().take(extra));
            }
        }
        // A 300-unit slice can itself split an otherwise intact emoji.
        if structured && let Some(&high @ 0xd800..=0xdbff) = out.last() {
            out.pop();
            let mut prefix = String::from_utf16_lossy(&out);
            if !self.encoded {
                prefix = prefix.replace('\0', "\0!");
                self.encoded = true;
            }
            return format!("{prefix}\0{high:04x}");
        }
        String::from_utf16_lossy(&out)
    }

    pub fn report(self, error: Error) -> Error {
        if !self.encoded {
            return error;
        }
        // Only structured error output needs restoration before printing.
        let code = error.public_code();
        let event = Self {
            value: Error::event(code, &error.1),
            encoded: true,
        };
        println!("{}", event.render(false));
        Error("REPORTED_ERROR", code.into())
    }

    pub fn render(&self, pretty: bool) -> String {
        self.render_part(&self.value, pretty)
    }

    /// Restore escapes only in fields originating from this document.
    pub fn render_part(&self, value: &Value, pretty: bool) -> String {
        self.restore(js_json(value, pretty))
    }

    pub(crate) fn render_at(&self, depth: usize) -> String {
        self.restore(js_json_at(&self.value, depth))
    }

    fn restore(&self, json: String) -> String {
        if !self.encoded {
            return json;
        }
        let mut out = String::with_capacity(json.len());
        let mut start = 0;
        for i in escapes(&json) {
            if !json[i..].starts_with(r"\u0000") {
                continue;
            }
            out.push_str(&json[start..i]);
            start = i + 6;
            if json[start..].starts_with('!') {
                out.push_str(r"\u0000");
                start += 1;
            } else if matches!(hex_unit(&json[start..]), Some(0xd800..=0xdfff)) {
                out.push_str(r"\u");
            } else {
                // Redaction can replace part of the marker. Never produce
                // an incomplete JSON escape in the diagnostic.
                out.push_str(r"\u0000");
            }
        }
        out.push_str(&json[start..]);
        out
    }
}

// A literal backslash is escaped itself. Count the preceding backslashes
// so a string containing the six characters "\ud800" stays literal.
fn escapes(raw: &str) -> impl Iterator<Item = usize> + '_ {
    raw.match_indices(r"\u").filter_map(|(i, _)| {
        let slashes = raw.as_bytes()[..i]
            .iter()
            .rev()
            .take_while(|&&b| b == b'\\')
            .count();
        slashes.is_multiple_of(2).then_some(i)
    })
}

fn hex_unit(raw: &str) -> Option<u16> {
    let digits = raw.get(..4)?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(digits, 16).ok()
}

fn encode(raw: &str, as_text: bool) -> Option<String> {
    use std::fmt::Write;
    let mut out = String::new();
    let mut start = 0;
    let mut paired = None;
    for i in escapes(raw) {
        if paired == Some(i) {
            continue;
        }
        let Some(n) = hex_unit(&raw[i + 2..]) else {
            continue;
        };
        if (0xd800..=0xdbff).contains(&n)
            && matches!(
                raw[i + 6..].strip_prefix(r"\u").and_then(hex_unit),
                Some(0xdc00..=0xdfff)
            )
        {
            paired = Some(i + 6);
            continue;
        }
        if !(0xd800..=0xdfff).contains(&n) && (n != 0 || as_text) {
            continue;
        }
        out.push_str(&raw[start..i]);
        if as_text {
            out.push_str(r"\ufffd");
        } else if n == 0 {
            // Reserve NUL as a marker. A real NUL can only arrive as an
            // escape in JSON and cannot occur in a command-line override.
            out.push_str(r"\u0000!");
        } else {
            write!(out, r"\u0000{n:04x}").unwrap();
        }
        start = i + 6;
    }
    if start == 0 {
        return None;
    }
    out.push_str(&raw[start..]);
    Some(out)
}

#[test]
fn isolated_units_round_trip_without_colliding_with_nul_or_backslashes() {
    // Separate units to keep any high and low halves from forming pairs.
    let units = (0xd800..=0xdfff)
        .map(|unit| format!(r"\u{unit:04x}"))
        .collect::<Vec<_>>()
        .join("-");
    let raw = format!(r#"["{units}","\u0000d800","\u0000!","\\u0000d800","\\\ud800"]"#);
    let doc = Document::parse(&raw, false).unwrap();
    assert_eq!(doc.render(false), raw);
    assert!(doc.display_with_loss(doc.value[0].as_str().unwrap()).1);
    assert_eq!(
        doc.display_with_loss(doc.value[1].as_str().unwrap()),
        ("\0d800".into(), false)
    );
    assert_eq!(doc.display_with_loss("�"), ("�".into(), false));
    let text = Document::parse(&raw, true).unwrap();
    assert_eq!(text.value[0].as_str().unwrap().matches('�').count(), 2048);
}

#[test]
fn surrogate_recovery_keeps_json_validation() {
    for invalid in [
        r#"{"a":"\uD800",}"#,
        r#"["\udfff"] extra"#,
        r#"["\ud800\u00x1"]"#,
    ] {
        assert!(Document::parse(invalid, false).is_err());
    }
    let raw = format!("{}{}{}", "[".repeat(513), r#""\ud800""#, "]".repeat(513));
    assert!(Document::parse(&raw, false).is_err());
}

#[test]
fn edited_diagnostics_stay_valid_json() {
    let mut doc = Document::parse(r#"{"reason":"\ud800"}"#, false).unwrap();
    doc.value["reason"] = "\0[api key]".into();
    assert_eq!(json_for_output(&doc.render(false)).unwrap(), doc.value);
}
