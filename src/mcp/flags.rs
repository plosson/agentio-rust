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
fn json_arg(v: &str) -> Result<Value> {
    let s = if let Some(path) = v.strip_prefix('@') {
        std::fs::read_to_string(path)?
    } else {
        v.into()
    };
    serde_json::from_str(&s).map_err(|_| invalid("Invalid JSON argument"))
}
fn scalar(v: &str, schema: &Value) -> Result<Value> {
    let err = || invalid(format!("Expected {}", ty(schema)));
    let out = match ty(schema) {
        "integer" => json!(v.parse::<i64>().map_err(|_| err())?),
        "number" => json!(
            v.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or_else(err)?
        ),
        "boolean" => match v {
            "true" | "1" => true.into(),
            "false" | "0" => false.into(),
            _ => return Err(err()),
        },
        "object" | "json" => json_arg(v)?,
        _ => v.into(),
    };
    if let Some(choices) = schema["enum"].as_array()
        && !choices.contains(&out)
    {
        return Err(invalid("Invalid argument choice"));
    }
    Ok(out)
}
pub fn parse(cmd: &str, tool: &Value, raw: &[&str]) -> Result<(Args, Value)> {
    let mut opt = vec![
        json!({"long":"--json"}),
        json!({"long":"--raw"}),
        json!({"long":"--accept-changes"}),
        json!({"long":"--input-json","takesValue":"required"}),
        json!({"long":"--profile","takesValue":"required"}),
    ];
    let mut bindings = vec![];
    let schema = &tool["inputSchema"];
    for (name, property) in schema["properties"].as_object().into_iter().flatten() {
        let mut flag = kebab(name);
        while flag.starts_with("no-")
            || matches!(flag.as_str(), "help" | "version" | "timeout")
            || opt.iter().any(|v| v["long"] == format!("--{flag}"))
        {
            flag = format!("arg-{flag}")
        }
        opt.push(json!({"long":format!("--{flag}"),"takesValue":if ty(property)=="boolean"{"optional"}else{"required"},"variadic":ty(property)=="array"}));
        bindings.push((flag, name, property))
    }
    let path = format!("agentio {cmd} {}", raw[1]);
    let cat = json!({"docs":{"commands":[{"command":path,"options":opt}]},"syntax":{(path):if raw[1]=="call"{json!([{"name":"tool","required":true}])}else{json!([])}}});
    let a = Args::parse(&cat, raw)?;
    let mut args = json!({});
    if !matches!(raw[1], "tools" | "refresh") {
        use std::io::IsTerminal;
        if !std::io::stdin().is_terminal() {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            if !s.trim().is_empty() {
                args = serde_json::from_str(&s).map_err(|_| invalid("Invalid stdin JSON"))?
            }
        }
        let object = args
            .as_object_mut()
            .ok_or_else(|| invalid("Expected JSON object"))?;
        if let Some(value) = a.get("input-json") {
            let v = json_arg(value)?;
            object.extend(
                v.as_object()
                    .ok_or_else(|| invalid("Expected JSON object"))?
                    .clone(),
            )
        }
        for (flag, name, property) in bindings {
            if let Some(v) = a.get(&flag) {
                let values = &a.flags[&flag];
                let value = if ty(property) == "array" {
                    if values.len() == 1 && v.trim_start().starts_with('[') {
                        json_arg(v)?
                    } else {
                        let default = json!({"type":"string"});
                        let item = property.get("items").unwrap_or(&default);
                        Value::Array(
                            values
                                .iter()
                                .map(|s| scalar(s, item))
                                .collect::<Result<_>>()?,
                        )
                    }
                } else {
                    scalar(v, property)?
                };
                object.insert(name.clone(), value);
            }
            if items(schema, "required").iter().any(|n| n == name) && !object.contains_key(name) {
                return Err(invalid(format!("Missing required --{flag}")));
            }
        }
    }
    Ok((a, args))
}
