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
fn json_arg(v: &str, flag: &str) -> Result<Value> {
    let s = if let Some(path) = v.strip_prefix('@') {
        std::fs::read_to_string(path)?
    } else {
        v.into()
    };
    serde_json::from_str(&s).map_err(|_| invalid(format!("Invalid JSON for --{flag}")))
}
fn label(v: &Value) -> String {
    v.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| v.to_string())
}
fn scalar(v: &str, schema: &Value, flag: &str) -> Result<Value> {
    let err = |what: &str| invalid(format!("--{flag} must be {what}"));
    let out = match ty(schema) {
        kind @ ("integer" | "number") => {
            let integer = kind == "integer";
            let n = if v.trim().is_empty() {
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
        "object" | "json" => return json_arg(v, flag),
        _ => v.into(),
    };
    if let Some(choices) = schema["enum"].as_array()
        && !choices.iter().any(|c| {
            if out.is_number() {
                c.as_f64() == out.as_f64()
            } else {
                label(c) == v
            }
        })
    {
        return Err(err(&format!(
            "one of {}",
            choices.iter().map(label).collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(out)
}
pub struct Binding<'a> {
    flag: String,
    name: &'a str,
    property: &'a Value,
    required: bool,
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
            required: items(schema, "required").iter().any(|v| v == name),
        })
    }
    result
}
pub fn parse(cmd: &str, bindings: &[Binding], raw: &[&str]) -> Result<(Args, Value)> {
    let mut opt = vec![
        json!({"long":"--json"}),
        json!({"long":"--profile","flags":"--profile <name>","takesValue":"required"}),
    ];
    match raw[1] {
        "tools" => (),
        "refresh" => opt.push(json!({"long":"--accept-changes"})),
        _ => opt.extend([
            json!({"long":"--raw"}),
            json!({"long":"--input-json","flags":"--input-json <json>","takesValue":"required"}),
        ]),
    }
    for binding in bindings {
        let kind = ty(binding.property);
        opt.push(json!({"long":format!("--{}",binding.flag),"flags":binding.syntax(),"takesValue":if kind=="boolean"{"optional"}else{"required"},"variadic":kind=="array"}));
    }
    let path = format!("agentio {cmd} {}", raw[1]);
    let cat = json!({"docs":{"commands":[{"command":path,"options":opt}]},"syntax":{(path):if raw[1]=="call"{json!([{"name":"tool","required":true}])}else{json!([])}}});
    let a = Args::parse(&cat, raw)?;
    let mut args = json!({});
    use std::io::IsTerminal;
    if !matches!(raw[1], "tools" | "refresh") && !std::io::stdin().is_terminal() {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        if !s.trim().is_empty() {
            match serde_json::from_str::<Value>(&s).map_err(|e| {
                invalid(format!(
                    "Invalid JSON on stdin: JSON Parse error: {}",
                    json_error(&s, &e)
                ))
            })? {
                v @ Value::Object(_) => args = v,
                Value::Array(values) => {
                    for (i, v) in values.into_iter().enumerate() {
                        args[i.to_string()] = v
                    }
                }
                _ => (),
            }
        }
    }
    Ok((a, args))
}
pub fn arguments(a: &Args, bindings: &[Binding], mut args: Value) -> Result<Value> {
    if let Some(value) = a.get("input-json") {
        let Value::Object(v) = json_arg(value, "input-json")? else {
            return Err(invalid("--input-json must be a JSON object"));
        };
        args.as_object_mut().unwrap().extend(v);
    }
    let mut missing = vec![];
    for Binding {
        flag,
        name,
        property,
        required,
    } in bindings
    {
        if let Some(v) = a.get(flag) {
            let values = &a.flags[flag];
            args[*name] = if ty(property) == "array" {
                if values.len() == 1 && v.trim_start().starts_with('[') {
                    json_arg(v, flag)?
                } else {
                    let default = json!({"type":"string"});
                    let item = property.get("items").unwrap_or(&default);
                    Value::Array(
                        values
                            .iter()
                            .map(|s| scalar(s, item, flag))
                            .collect::<Result<_>>()?,
                    )
                }
            } else {
                scalar(v, property, flag)?
            };
        }
        if *required && args.get(*name).is_none() {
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
        if let Some(line) = text(self.property, "description").lines().next() {
            parts.push(line.trim().to_owned())
        }
        if let Some(values) = self.property["enum"].as_array() {
            parts.push(format!(
                "one of: {}",
                values.iter().map(label).collect::<Vec<_>>().join(", ")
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
        if parts.is_empty() {
            self.name.into()
        } else {
            parts.join(" - ")
        }
    }
}
