// serde_json reports a byte column, sometimes partway through a literal.
// Find the containing array/object and start of the current token so nested
// values and UTF-8 before the error get the same diagnostic as JSON.parse.
fn context(prefix: &str) -> (Option<char>, char, usize) {
    let mut stack = Vec::new();
    let mut last = '\0';
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in prefix.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
            continue;
        }
        match c {
            '"' => {
                quoted = true;
                continue;
            }
            '[' | '{' => stack.push(c),
            ']' | '}' => {
                stack.pop();
            }
            ':' | ',' => (),
            _ => continue,
        }
        last = c;
        start = i + 1;
    }
    (stack.pop(), last, start)
}

pub fn json_error(raw: &str, e: &serde_json::Error) -> String {
    let line = raw
        .split_inclusive('\n')
        .take(e.line().saturating_sub(1))
        .map(str::len)
        .sum::<usize>();
    let pos = if e.is_eof() {
        raw.len()
    } else {
        raw.floor_char_boundary((line + e.column().saturating_sub(1)).min(raw.len()))
    };
    let msg = e.to_string();
    let ch = raw[pos..].chars().next();
    let (container, last, start) = context(&raw[..pos]);
    let token = raw[start..].trim_start_matches([' ', '\n', '\r', '\t']);
    let missing_colon = "Expected ':' before value in object property definition";
    let property = "Property name must be a string literal";
    let invalid = "Unable to parse JSON string";
    if msg.starts_with("trailing characters") {
        return invalid.into();
    }
    if msg.starts_with("EOF while parsing a string") || msg.starts_with("control character") {
        return "Unterminated string".into();
    }
    if msg.starts_with("invalid escape") {
        return format!("Invalid escape character {}", ch.unwrap_or_default());
    }
    if ch == Some('\'') {
        return "Single quotes (') are not allowed in JSON".into();
    }
    if msg.starts_with("expected `:`") {
        return missing_colon.into();
    }
    if msg.starts_with("trailing comma") {
        return if ch == Some(']') {
            "Unexpected comma at the end of array expression"
        } else {
            property
        }
        .into();
    }
    if msg.starts_with("key must be a string")
        || msg.starts_with("EOF while parsing an object")
        || msg.starts_with("expected `,` or `}`")
    {
        if last == ',' && (token.is_empty() || msg.starts_with("key must be a string")) {
            return property.into();
        }
        if matches!(last, '{' | ',') && token.starts_with('"') {
            return missing_colon.into();
        }
        return "Expected '}'".into();
    }
    if msg.starts_with("expected `,` or `]`")
        || (msg.starts_with("EOF while parsing a list")
            && (!token.is_empty() || matches!(last, ']' | '}')))
    {
        return "Expected ']'".into();
    }
    if e.is_eof() && last == ',' && container == Some('{') && token.is_empty() {
        return property.into();
    }
    if token.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '_' | '$')) {
        let word = token
            .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '$'))
            .next()
            .unwrap_or_default();
        return format!("Unexpected identifier \"{word}\"");
    }
    if msg.starts_with("invalid number") || (e.is_eof() && !token.is_empty()) {
        if token.trim_end().ends_with('.') {
            return "Invalid digits after decimal point".into();
        }
        if token.starts_with('-') && !token.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
            return "Invalid number".into();
        }
        return invalid.into();
    }
    match ch {
        None => "Unexpected EOF".into(),
        Some(c @ (']' | '}' | ',' | ':')) => format!("Unexpected token '{c}'"),
        Some(c) => format!(
            "Unrecognized token '{}'",
            if c.len_utf16() > 1 { '\u{fffd}' } else { c }
        ),
    }
}

#[test]
#[ignore = "Docker with the pinned Bun runtime"]
fn compare_bun_json_errors() {
    assert!(std::path::Path::new("/.dockerenv").exists());
    let inputs = [
        "",
        " ",
        "{",
        "{foo:1}",
        "{bad",
        "{\"x\":}",
        "{\"x\":",
        "{\"x\"",
        "{\"x\" 1}",
        "{\"x\":1",
        "{\"x\":1,",
        "{\"x\":true,}",
        "[1,",
        "[1",
        "[",
        "[1 2]",
        "[[1,]]",
        "truex",
        "nul",
        "null null",
        "{}[]",
        "not-json",
        "01",
        "1e",
        "-",
        "00.1",
        "1.",
        "\"abc",
        "\"\\x\"",
        "\"line\nnext\"",
        "<html>",
        "\u{feff}{}",
        "💬",
        "[foo]",
        "{\"x\":not}",
        "{\"x\":\"☃\", \"y\":}",
        "//comment\n{}",
        "NaN",
        "undefined",
        "{\"t\":1,,\"v\":3}",
        "[truex]",
        "1e+",
        "-a",
        "--",
        "0.",
        "+1",
        "}",
        "[}",
        ",",
        "[,,]",
        ":",
        "{]",
        "{{",
        "{\"a\":1 b}",
        "{\"a\":1, b}",
        "{\"a\":\"x\"",
        "{\"a\":\"x\", \"k\"",
        "\"a\\",
        "nul1",
        "_prop",
        "@",
        "$a",
        "foo-bar",
        "é",
        "[null,]",
        "[1,}",
        "[1, bad]",
        "-Infinity",
        "nullx",
        "[truef]",
        "{'x':1}",
        "\\",
        "{\n  \"☃\": [1, nope]\n}",
        "[[]",
        "[{}",
        "[{\"x\": [1,2],}]",
        "{\"k\\\"\":1,\"b\":    }",
    ];
    let output = std::process::Command::new("bun")
        .args([
            "-e",
            r#"
       console.log(JSON.stringify(JSON.parse(process.env.INVALID_JSON_CASES).map(raw=>{
         try { JSON.parse(raw); } catch (e) { return Buffer.from(e.message).toString(); }
       })));
    "#,
        ])
        .env(
            "INVALID_JSON_CASES",
            serde_json::to_string(&inputs[..]).unwrap(),
        )
        .output()
        .unwrap();
    assert!(output.status.success());
    let expected: Vec<String> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(expected.len(), inputs.len());
    let mut mismatches = Vec::new();
    for (raw, want) in inputs.into_iter().zip(expected) {
        let error = serde_json::from_str::<serde_json::Value>(raw).unwrap_err();
        let actual = format!("JSON Parse error: {}", json_error(raw, &error));
        if actual != want {
            mismatches.push((raw, actual, want, error.to_string()));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:#?}");
    println!(
        "Matched {} JSON parser diagnostics against Bun",
        inputs.len()
    );
}
