use super::decimal_string;
use serde_json::Value;
use std::fmt::Write;

/// JavaScript Map and Set keys from parsed provider data. JSON has only
/// finite numbers here. Numeric spellings share one JS Number, absent
/// properties are undefined, and containers compare by reference.
#[derive(Clone, Copy, Debug)]
pub(crate) struct JsKey<'a>(pub Option<&'a Value>);

impl PartialEq for JsKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self.0, other.0) {
            (Some(Value::Number(a)), Some(Value::Number(b))) => a.as_f64() == b.as_f64(),
            (Some(a @ (Value::Array(_) | Value::Object(_))), Some(b)) => std::ptr::eq(a, b),
            _ => self.0 == other.0,
        }
    }
}

impl Eq for JsKey<'_> {}

impl std::hash::Hash for JsKey<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.map(std::mem::discriminant).hash(state);
        match self.0 {
            Some(Value::Number(n)) => {
                let x = n.as_f64().unwrap();
                (if x == 0.0 { 0 } else { x.to_bits() }).hash(state);
            }
            Some(v @ (Value::Array(_) | Value::Object(_))) => std::ptr::hash(v, state),
            v => v.hash(state),
        }
    }
}

#[test]
fn javascript_map_keys() {
    let v: Vec<Value> =
        serde_json::from_str(r#"[1,1.0,1e0,"1",0,-0.0,false,null,[],[],{},{}]"#).unwrap();
    let mut keys = std::collections::HashSet::new();
    for (i, value) in v.iter().enumerate() {
        assert_eq!(keys.insert(JsKey(Some(value))), !matches!(i, 1 | 2 | 5));
        assert!(keys.contains(&JsKey(Some(value))));
    }
    assert!(keys.insert(JsKey(None)));
}

/// API and database JSON can exceed serde_json's default depth of 127. Only retry
/// the deeper decoder after checking a bound for parsing, rendering and Drop.
/// RawValue validates the entire document without recursively building it.
pub(crate) fn parse_bounded(bytes: &[u8]) -> serde_json::Result<Value> {
    let error = match serde_json::from_slice(bytes) {
        Err(e) if e.to_string().starts_with("recursion limit exceeded") => e,
        other => return other,
    };
    let raw: &serde_json::value::RawValue = serde_json::from_slice(bytes)?;
    if !json_depth_ok(raw.get().as_bytes()) {
        return Err(error);
    }
    let mut decoder = serde_json::Deserializer::from_str(raw.get());
    decoder.disable_recursion_limit();
    decoder.into_iter::<Value>().next().ok_or(error)?
}

/// Input must already be valid JSON, either validated by RawValue or serialized
/// by serde_json. Check the final document after wrapping credentials, too.
pub(crate) fn json_depth_ok(bytes: &[u8]) -> bool {
    let mut depth = 0usize;
    let mut string = false;
    let mut chars = bytes.iter().copied();
    while let Some(c) = chars.next() {
        match c {
            b'\\' if string => {
                chars.next();
            }
            b'"' => string = !string,
            b'[' | b'{' if !string => {
                depth += 1;
                if depth > 512 {
                    return false;
                }
            }
            b']' | b'}' if !string => depth -= 1,
            _ => {}
        }
    }
    true
}

/// For JSON that will be serialized again: JSON.parse accepts overflowing
/// number literals as infinities, which JSON.stringify then writes as null.
/// Do not use this for numbers that will participate in calculations.
pub(crate) fn json_for_output(raw: &str) -> serde_json::Result<Value> {
    json_with_overflow(raw, false)
}

// String(cell) prints infinities, whereas JSON.stringify replaces them with null.
pub(super) fn json_for_display(raw: &str) -> serde_json::Result<Value> {
    json_with_overflow(raw, true)
}

fn json_with_overflow(raw: &str, display: bool) -> serde_json::Result<Value> {
    let error = match parse_bounded(raw.as_bytes()) {
        Err(e) if e.to_string().starts_with("number out of range") => e,
        result => return result,
    };

    // Only retry on overflow. Ask serde for each complete string or number
    // token so digits in keys, escaped strings and malformed numbers are safe.
    let mut normalized = String::new();
    let mut copied = 0;
    let mut offset = 0;
    while let Some(next) = raw[offset..].find(|c: char| matches!(c, '"' | '-' | '0'..='9')) {
        let start = offset + next;
        let mut tokens = serde_json::Deserializer::from_str(&raw[start..])
            .into_iter::<&serde_json::value::RawValue>();
        let Some(Ok(token)) = tokens.next() else {
            break;
        };
        let token = token.get();
        offset = start + token.len();
        if !token.starts_with('"') && token.parse::<f64>().is_ok_and(f64::is_infinite) {
            normalized.push_str(&raw[copied..start]);
            copied = offset;
            if display {
                normalized.push_str(if token.starts_with('-') {
                    r#""-Infinity""#
                } else {
                    r#""Infinity""#
                });
            } else {
                // Keep columns stable for any later syntax error.
                normalized.push_str("null");
                normalized.extend(std::iter::repeat_n(' ', token.len() - 4));
            }
        }
    }
    if copied == 0 {
        return Err(error);
    }
    normalized.push_str(&raw[copied..]);
    parse_bounded(normalized.as_bytes())
}

/// Enumerable fields copied by JavaScript object spread. Arrays and
/// strings have indexed properties. Other primitives contribute no fields.
pub(crate) fn js_object_fields(value: &Value) -> std::borrow::Cow<'_, Value> {
    use std::borrow::Cow;
    let fields = match value {
        Value::Object(_) => return Cow::Borrowed(value),
        Value::Array(values) => values
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        // Index by UTF-16 code unit so a non-BMP character cannot shift
        // subsequent indices. JSON strings in Rust require Unicode.
        Value::String(s) => s
            .encode_utf16()
            .enumerate()
            .map(|(i, unit)| {
                let ch = char::from_u32(u32::from(unit)).unwrap_or(char::REPLACEMENT_CHARACTER);
                (i.to_string(), Value::String(ch.to_string()))
            })
            .collect(),
        _ => Default::default(),
    };
    Cow::Owned(Value::Object(fields))
}

// JSON.stringify enumerates canonical array indices before other keys.
// Non-index properties retain insertion order, including "4294967295".
pub(crate) fn index(key: &str) -> u32 {
    key.parse::<u32>()
        .ok()
        .filter(|n| n.to_string() == key)
        .unwrap_or(u32::MAX)
}

/// Serialize a JSON value with the reference CLI's object order and Number
/// precision. SQL prints indented results, while API payloads use compact JSON.
pub(crate) fn js_json(value: &Value, pretty: bool) -> String {
    serialize::<false>(value, pretty, 0)
}

/// Format one field within a streamed pretty-printed JSON document.
pub(crate) fn js_json_at(value: &Value, depth: usize) -> String {
    serialize::<false>(value, true, depth)
}

/// Use the same key ordering and equivalent number spellings for vault
/// comparisons and writes. Exact integer IDs must survive unrelated edits,
/// including IDs outside the range of consecutive JavaScript integers.
pub(crate) fn vault_json(value: &Value) -> zeroize::Zeroizing<String> {
    zeroize::Zeroizing::new(serialize::<true>(value, false, 0))
}

fn serialize<const EXACT_INTEGERS: bool>(value: &Value, pretty: bool, depth: usize) -> String {
    fn render<const EXACT_INTEGERS: bool>(
        value: &Value,
        out: &mut String,
        pretty: bool,
        depth: usize,
    ) {
        let (open, close) = match value {
            Value::Object(_) => ('{', '}'),
            Value::Array(_) => ('[', ']'),
            Value::Number(n) if !EXACT_INTEGERS || n.is_f64() => {
                out.push_str(&decimal_string(n.as_f64().unwrap()));
                return;
            }
            _ => {
                write!(out, "{value}").unwrap();
                return;
            }
        };
        out.push(open);
        let mut first = true;
        let mut item = |key: Option<&String>, child: &Value| {
            if !first {
                out.push(',');
            }
            first = false;
            if pretty {
                write!(out, "\n{:width$}", "", width = 2 * depth + 2).unwrap();
            }
            if let Some(key) = key {
                out.push_str(&serde_json::to_string(key).unwrap());
                out.push(':');
                if pretty {
                    out.push(' ');
                }
            }
            render::<EXACT_INTEGERS>(child, out, pretty, depth + 1);
        };
        match value {
            Value::Object(map) if !map.keys().map(|k| index(k)).is_sorted() => {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_by_key(|(k, _)| index(k));
                entries.into_iter().for_each(|(k, v)| item(Some(k), v));
            }
            Value::Object(map) => map.iter().for_each(|(k, v)| item(Some(k), v)),
            Value::Array(items) => items.iter().for_each(|v| item(None, v)),
            _ => unreachable!(),
        }
        if pretty && !first {
            write!(out, "\n{:width$}", "", width = 2 * depth).unwrap();
        }
        out.push(close);
    }
    let mut out = String::new();
    render::<EXACT_INTEGERS>(value, &mut out, pretty, depth);
    out
}

#[test]
fn compact_and_indented_numbers_and_keys() {
    let v: Value = serde_json::from_str(
        r#"{"10":-0,"x":1.0,"2":9007199254740993,"01":[1e-7,1e-6,1e20,1e21],"empty":{}}"#,
    )
    .unwrap();
    let compact = r#"{"2":9007199254740992,"10":0,"x":1,"01":[1e-7,0.000001,100000000000000000000,1e+21],"empty":{}}"#;
    assert_eq!(js_json(&v, false), compact);
    assert_eq!(
        js_json(&v, true).split_whitespace().collect::<String>(),
        compact
    );
}

#[test]
fn vault_number_and_property_identity() {
    let source =
        r#"{"10":-0.0,"id":9007199254740993,"2":1e2,"ratio":1e-7,"min":-9223372036854775808}"#;
    let v = parse_bounded(source.as_bytes()).unwrap();
    let stored = vault_json(&v);
    assert_eq!(
        stored.as_str(),
        r#"{"2":100,"10":0,"id":9007199254740993,"ratio":1e-7,"min":-9223372036854775808}"#
    );
    assert_eq!(
        vault_json(&parse_bounded(stored.as_bytes()).unwrap()),
        stored
    );
}

#[test]
fn javascript_float_round_trips() {
    let numbers = "[-3.9976766516930117e-13,1000000000000000.2,-1000000000000000.2,0.000001,1e-7,100000000000000000000,1e+21,5e-324,1.7976931348623157e+308]";
    let v: Value = serde_json::from_str(numbers).unwrap();
    assert_eq!(js_json(&v, false), numbers);
    assert_eq!(decimal_string(-0.0), "0");
    assert_eq!(decimal_string(f64::NAN), "NaN");
    assert_eq!(decimal_string(f64::INFINITY), "Infinity");
    assert_eq!(decimal_string(f64::NEG_INFINITY), "-Infinity");
}

#[test]
fn overflow_only_changes_complete_unquoted_numbers() {
    let v = json_for_output(
        r#"{"1e309":"a\"-1e400\\","値":[1e309,-1E+400,1e-500,1.79e308,true,null,"1e309"]}"#,
    )
    .unwrap();
    assert_eq!(
        js_json(&v, false),
        r#"{"1e309":"a\"-1e400\\","値":[null,null,0,1.79e+308,true,null,"1e309"]}"#
    );
    assert_eq!(json_for_output("1e309").unwrap(), Value::Null);
    for invalid in [
        "[1e309,]",
        "[1e309,01e309]",
        "[1e309,1e+]",
        "[1e309false]",
        "[1e309 2]",
        "[1e309,NaN]",
        r#"{"x":1e309,"y":"unterminated}"#,
    ] {
        assert!(json_for_output(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn nested_output_limits_count_only_containers() {
    let literal = r#"{"x":"\"[}","n":1e400}"#;
    let wrap = |n| format!("{}{}{}", "[".repeat(n), literal, "]".repeat(n));
    let raw = wrap(511);
    let parsed = json_for_output(&raw).unwrap();
    assert_eq!(js_json(&parsed, false), raw.replace("1e400", "null"));
    assert!(json_for_output(&wrap(512)).is_err());
    assert!(json_for_output(&format!("{raw} true")).is_err());
    assert!(json_for_output(&raw[1..]).is_err());
}
