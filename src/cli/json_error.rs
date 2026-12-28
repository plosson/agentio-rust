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

// serde_json counts bytes, while JavaScript reads four UTF-16 units after
// \u. Walk the string's escapes in pairs so a literal \\u is never decoded.
fn string_error(token: &str) -> Option<String> {
    let mut chars = token.strip_prefix('"')?.chars();
    while let Some(c) = chars.next() {
        match c {
            '\u{0}'..='\u{1f}' => break,
            '"' => return None,
            '\\' => match chars.next()? {
                '"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't' => (),
                'u' => {
                    let mut units = chars.as_str().encode_utf16();
                    let mut digits = [0; 4];
                    for digit in &mut digits {
                        let Some(unit) = units.next() else {
                            return Some(r"\u must be followed by 4 hex digits".into());
                        };
                        *digit = unit;
                    }
                    if !digits
                        .iter()
                        .all(|&d| d < 128 && (d as u8).is_ascii_hexdigit())
                    {
                        let text = String::from_utf16_lossy(&digits);
                        return Some(format!(r#""\u{text}" is not a valid unicode escape"#));
                    }
                    chars.nth(3);
                }
                other => return Some(format!("Invalid escape character {}", first_unit(other))),
            },
            _ => (),
        }
    }
    Some("Unterminated string".into())
}

fn first_unit(c: char) -> char {
    if c.len_utf16() > 1 {
        char::REPLACEMENT_CHARACTER
    } else {
        c
    }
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
    if msg.starts_with("invalid escape")
        || msg.starts_with("EOF while parsing a string")
        || msg.starts_with("control character")
    {
        return string_error(token).unwrap_or_else(|| "Unterminated string".into());
    }
    // A malformed number is reported before the following delimiter.
    // Bun stops before an incomplete exponent or a second leading digit.
    if msg.starts_with("invalid number")
        || (e.is_eof()
            && token.starts_with(|c: char| c == '-' || c.is_ascii_digit())
            && msg.starts_with("EOF while parsing a value"))
    {
        let digits = token.strip_prefix('-').unwrap_or(token);
        let rest = digits.trim_start_matches(|c: char| c.is_ascii_digit());
        if rest.len() == digits.len() {
            return "Invalid number".into();
        }
        if let Some(fraction) = rest.strip_prefix('.')
            && !fraction.as_bytes().first().is_some_and(u8::is_ascii_digit)
        {
            return "Invalid digits after decimal point".into();
        }
        return match container {
            Some('[') => "Expected ']'",
            Some('{') => "Expected '}'",
            _ => invalid,
        }
        .into();
    }
    if ch == Some('\'') {
        return "Single quotes (') are not allowed in JSON".into();
    }
    if let Some(c) = ch {
        if c == '"'
            && let Some(reason) = string_error(&raw[pos..])
        {
            return reason;
        }
        if c == '-' && !raw.as_bytes().get(pos + 1).is_some_and(u8::is_ascii_digit) {
            return "Invalid number".into();
        }
        if (!c.is_ascii_alphanumeric() && !"$()[],.:;=_{}-\"".contains(c))
            && !msg.starts_with("expected ident")
        {
            return format!("Unrecognized token '{}'", first_unit(c));
        }
    }
    if msg.starts_with("trailing characters") {
        return invalid.into();
    }
    if msg.starts_with("expected `:`") {
        return missing_colon.into();
    }
    // RawValue skips collection contents when decoding acknowledgements.
    // It reports the closing bracket as an unexpected value after a comma.
    if msg.starts_with("trailing comma")
        || (container == Some('[') && last == ',' && token.starts_with(']') && ch == Some(']'))
    {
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
    match ch {
        None => "Unexpected EOF".into(),
        Some(c @ (']' | '}' | ',' | ':' | '(' | ')' | '.' | ';' | '=')) => {
            format!("Unexpected token '{c}'")
        }
        Some(c) => format!("Unrecognized token '{}'", first_unit(c)),
    }
}

#[test]
#[ignore = "Docker with the pinned Bun runtime"]
fn compare_bun_json_errors() {
    assert!(std::path::Path::new("/.dockerenv").exists());
    let inputs = [
        // Provider replies with invalid, truncated or escaped Unicode.
        r#"{"id":"\u12"}"#,
        r#"{"id":"\u12G4"}"#,
        r#"{"id":"\u123"#,
        r#""\u""#,
        r#""\uzzzz""#,
        r#""\u\n""#,
        r#""\0""#,
        r#"[{"id":"\uD800\u00XX"}]"#,
        r#""\u🔥X""#,
        r#""\u😂""#,
        r#""\u12💬""#,
        r#""\uGG\u""#,
        r#""\\uGGGG\x""#,
        r#""\u1234\y""#,
        r#"{"\u012X":1}"#,
        "[\"\\u12\nx\"]",
        // Incomplete numbers and literals inside a collection.
        r#"{"id":1e}"#,
        r#"{"id":1e+}"#,
        r#"{"id":1.}"#,
        r#"{"id":01}"#,
        r#"{"id":-}"#,
        r#"{"id":tr"#,
        r#"{"id":fals"#,
        r#"{"id":nul"#,
        "[1.,2]",
        "[1e",
        "[1e+",
        "[01]",
        "[1eX]",
        "[1e- ]",
        "[-x]",
        "[1.2e]",
        "[1e?]",
        "[1e-?]",
        "[1e--1]",
        "[01.]",
        "[1e.]",
        // An invalid token after a complete value still has its own diagnostic.
        "true?",
        "true!",
        "true+2",
        "true '",
        "true \"",
        "{}<!--",
        "{} /",
        "{} -",
        "{} 💬",
        "{} \\",
        "true.b",
        "true_",
        "true [",
        "true 1",
        "(",
        ")",
        ".",
        ";",
        "=",
        "1.a",
        "[1?",
        "[1e10~]",
        "{\"id\":3 /",
        "Bad Gateway",
        "502 Bad Gateway",
        "Too Many Requests",
        "\u{a0}<test>",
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
        "{\"id\":\"saved\",\"extra\":[1, \n ]}",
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
        for error in [
            serde_json::from_str::<serde_json::Value>(raw).unwrap_err(),
            crate::services::fields::Shape::Acknowledgement
                .read(raw)
                .unwrap_err(),
        ] {
            let actual = format!("JSON Parse error: {}", json_error(raw, &error));
            if actual != want {
                mismatches.push((raw, actual, want.clone(), error.to_string()));
            }
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:#?}");
    println!(
        "Matched {} JSON parser diagnostics against Bun",
        inputs.len()
    );
}
