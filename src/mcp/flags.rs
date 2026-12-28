use super::*;
pub fn kebab(s: &str) -> String {
    let mut out = String::new();
    let mut was_lower = false;
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            if (dash || was_lower && c.is_ascii_uppercase()) && !out.is_empty() {
                out.push('-')
            }
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else {
            dash = true
        }
        was_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
    }
    if out.is_empty() { "tool".into() } else { out }
}
fn ty(v: &Value) -> &str {
    v["type"]
        .as_str()
        .or_else(|| {
            items(v, "type")
                .iter()
                .filter_map(Value::as_str)
                .find(|s| *s != "null")
        })
        .unwrap_or(if v["enum"][0].is_number() {
            "number"
        } else if v["enum"].is_array() {
            "string"
        } else {
            "json"
        })
}
fn json_arg(doc: &mut JsonDocument, v: &str, flag: &str) -> Result<Value> {
    let s = if let Some(path) = v.strip_prefix('@') {
        paths::input_file(path)?
    } else {
        v.into()
    };
    // Every source reserves literal NULs before merging. A later option
    // can introduce an isolated unit even if earlier sources had none.
    JsonDocument::project(&s, json_for_output)
        .map(|part| doc.take_projected(part))
        .map_err(|_| invalid(format!("Invalid JSON for --{flag}")))
}
fn convert(doc: &mut JsonDocument, values: &[String], schema: &Value, flag: &str) -> Result<Value> {
    let v = values.last().expect("supplied CLI option");
    if ty(schema) == "array" {
        if values.len() == 1 && v.trim_start_matches(js_space).starts_with('[') {
            return json_arg(doc, v, flag);
        }
        let item = &schema["items"];
        if item.is_null() {
            return Ok(json!(values));
        }
        return values
            .iter()
            .map(|s| convert(doc, std::slice::from_ref(s), item, flag))
            .collect::<Result<Vec<_>>>()
            .map(Value::Array);
    }
    let v = v.as_str();
    let err = |what: &str| invalid(format!("--{flag} must be {what}"));
    let out = match ty(schema) {
        kind @ ("integer" | "number") => {
            let integer = kind == "integer";
            let n = if v.trim_matches(js_space).is_empty() {
                Some(0.0)
            } else {
                numeric_option(v)
            }
            .filter(|n| n.is_finite() && (!integer || n.fract() == 0.0))
            .ok_or_else(|| err(if integer { "an integer" } else { "a number" }))?;
            if n.fract() == 0.0 && n.abs() < i64::MAX as f64 {
                json!(n as i64)
            } else {
                json!(n)
            }
        }
        "boolean" => {
            return match v {
                "true" | "1" => Ok(true.into()),
                "false" | "0" => Ok(false.into()),
                _ => Err(err("true or false")),
            };
        }
        "object" | "json" => return json_arg(doc, v, flag),
        _ => v.into(),
    };
    if let Some(choices) = schema["enum"].as_array()
        && !choices.iter().any(|c| {
            if out.is_number() {
                c.as_f64() == out.as_f64()
            } else {
                js_label(c) == v
            }
        })
    {
        return Err(err(&format!("one of {}", js_join(choices, ", "))));
    }
    Ok(out)
}
pub struct Binding<'a> {
    flag: String,
    name: &'a str,
    property: &'a Value,
    required: bool,
}
// Only enforce the parts of a JSON schema needed to construct the CLI.
// Set accepts arrays and strings. Enum choices need an array for the help text.
pub(super) fn check_schema(schema: &Value) -> Result<()> {
    if schema.is_null()
        || !matches!(
            schema["required"],
            Value::Null | Value::Array(_) | Value::String(_)
        )
    {
        return Err(invalid("Type error"));
    }
    let properties = &schema["properties"];
    let broken_enum =
        |property: &Value| js_truthy(&property["enum"]) && !property["enum"].is_array();
    if properties
        .as_object()
        .is_some_and(|p| p.values().any(broken_enum))
        || properties
            .as_array()
            .is_some_and(|p| p.iter().any(broken_enum))
    {
        return Err(invalid(
            "s.enum.map is not a function. (In 's.enum.map(String)', 's.enum.map' is undefined)",
        ));
    }
    Ok(())
}

pub(super) fn invalid_option(tool: &Value) -> Option<String> {
    // Only the first occurrence of a digit-leading flag matters. Reserved
    // names and collisions receive an alphabetic prefix during binding.
    let properties = &tool["inputSchema"]["properties"];
    // Object.entries on an array or string starts at index zero.
    if properties.as_array().is_some_and(|a| !a.is_empty())
        || properties.as_str().is_some_and(|s| !s.is_empty())
    {
        return Some(
            Binding {
                flag: "0".into(),
                name: "0",
                property: &properties[0],
                required: false,
            }
            .syntax(),
        );
    }
    for (name, property) in properties.as_object()? {
        let flag = kebab(name);
        if !crate::plugins::identifier(&flag) {
            return Some(
                Binding {
                    flag,
                    name,
                    property,
                    required: false,
                }
                .syntax(),
            );
        }
    }
    None
}

pub fn bindings(tool: &Value) -> Vec<Binding<'_>> {
    let schema = &tool["inputSchema"];
    let mut seen = std::collections::HashSet::new();
    let mut result = vec![];
    for (name, property) in schema["properties"].as_object().into_iter().flatten() {
        let mut flag = kebab(name);
        while flag.starts_with("no-")
            || matches!(
                flag.as_str(),
                "profile" | "json" | "input-json" | "raw" | "help" | "version" | "timeout"
            )
            || !seen.insert(flag.clone())
        {
            flag = format!("arg-{flag}")
        }
        result.push(Binding {
            flag,
            name,
            property,
            required: items(schema, "required").iter().any(|v| v == name)
                || schema["required"]
                    .as_str()
                    .is_some_and(|s| name.chars().count() == 1 && s.contains(name)),
        })
    }
    result
}
pub fn parse(
    metadata: Value,
    raw: &[&str],
    hub: Option<&crate::remote::Hub>,
) -> Result<(Args, JsonDocument)> {
    let path = text(&metadata, "command");
    let cat = json!({"docs":{"commands":[metadata]},"syntax":{(path):metadata["argumentDetails"]}});
    // Commander stores values under the camel-cased option key. Bind before
    // accumulating variadic values so aliases like x1 and x-1 keep input order.
    let a = if matches!(raw[1], "tools" | "refresh" | "call") {
        Args::parse(&cat, raw)?
    } else {
        Args::parse_with_keys(&cat, raw, |flag| match flag {
            "input-json" => flag.to_owned(),
            _ => option_key(flag),
        })?
    };
    crate::update::maybe(&a.path);
    crate::remote::check_command(&a.path, Ok(hub))?;
    let mut args = JsonDocument::from(json!({}));
    if !matches!(raw[1], "tools" | "refresh")
        && let Some(s) = read_stdin()?
    {
        let input = JsonDocument::project(&s, json_for_output).map_err(|e| {
            // Escaping units can change column offsets in a syntax error.
            let e = JsonDocument::parse(&s, true).err().unwrap_or(e);
            invalid(format!(
                "Invalid JSON on stdin: JSON Parse error: {}",
                json_error(&s, &e)
            ))
        })?;
        match args.take_projected(input) {
            v @ Value::Object(_) => args.value = v,
            Value::Array(values) => {
                for (i, v) in values.into_iter().enumerate() {
                    args.value[i.to_string()] = v
                }
            }
            _ => (),
        }
    }
    Ok((a, args))
}
pub fn arguments(a: &Args, bindings: &[Binding], mut args: JsonDocument) -> Result<JsonDocument> {
    if let Some(value) = a.get("input-json") {
        let Value::Object(v) = json_arg(&mut args, value, "input-json")? else {
            return Err(invalid("--input-json must be a JSON object"));
        };
        args.value.as_object_mut().unwrap().extend(v);
    }
    let mut missing = vec![];
    for Binding {
        flag,
        name,
        property,
        required,
    } in bindings
    {
        let key = args.input_key((*name).to_owned());
        if let Some(values) = a.flags.get(&option_key(flag)) {
            args.value[&key] = convert(&mut args, values, property, flag)?;
        }
        if *required && args.value.get(&key).is_none() {
            missing.push(format!("--{flag}"))
        }
    }
    if !missing.is_empty() {
        return Err(invalid(format!("Missing required {}", missing.join(", "))));
    }
    Ok(args)
}
impl Binding<'_> {
    pub fn syntax(&self) -> String {
        let suffix = match ty(self.property) {
            "boolean" => "[bool]",
            "array" => "<value...>",
            _ => "<value>",
        };
        format!("--{} {suffix}", self.flag)
    }
    pub fn example(&self) -> Option<String> {
        self.required
            .then(|| format!(" --{} <{}>", self.flag, self.name))
    }
    pub fn description(&self) -> String {
        let mut parts = vec![];
        if js_truthy(&self.property["description"]) {
            let description = js_label(&self.property["description"]);
            parts.push(
                description
                    .split('\n')
                    .next()
                    .unwrap_or_default()
                    .trim_matches(js_space)
                    .to_owned(),
            );
        }
        if let Some(values) = self.property["enum"].as_array() {
            parts.push(format!(
                "one of: {}",
                values.iter().map(js_label).collect::<Vec<_>>().join(", ")
            ))
        } else {
            match ty(self.property) {
                "array" => parts.push("repeatable, or a JSON array".into()),
                "object" | "json" => parts.push("JSON or @file".into()),
                _ => (),
            }
        }
        if self.required {
            parts.push("required".into())
        }
        let description = parts.join(" - ");
        if description.is_empty() {
            self.name.into()
        } else {
            description
        }
    }
}
