use crate::{ask::optional, cli::*, plugins::Context, services};
use serde_json::{Value, json};
use std::time::Duration;

pub fn setup(a: &Args) -> Result<crate::profiles::SetupResult> {
    let mut questions = setup::Questions::default();
    let key = questions.answer_or_ask(
        &json!({"label":"API key","kind":"secret","help":"console.typesafe.ai → Settings → Keys"}),
        a.get("api-key"),
    )?;
    let model = questions.answer_or_ask(
        &json!({"label":"Default model","kind":"text","required":false,"help":"Blank for jev-latest"}),
        a.get("model"),
    )?;
    let mut c = json!({"apiKey":key});
    if !model.is_empty() {
        c["model"] = model.into()
    }
    validate("jev", &c)?;
    let info = c["model"]
        .as_str()
        .map(|m| format!("Connected to Jev ({m})"))
        .unwrap_or_else(|| "Connected to Jev".into());
    Ok(crate::profiles::SetupResult::new("default", c, Some(&info)))
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    jev(
        &js_field(c, "apiKey"),
        c["model"].clone(),
        json!("Hello there"),
        json!({"type":"noul","instructions":"Is this a greeting?"}),
    )?;
    Ok(String::new())
}

fn api_error(status: u16, data: &Value, key: &str) -> Error {
    let messages = data["detail"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["msg"].as_str())
        .collect::<Vec<_>>()
        .join("; ");
    let detail = [
        data["error"].as_str(),
        data["error"]["message"].as_str(),
        data["message"].as_str(),
        data["detail"].as_str(),
        Some(messages.as_str()),
    ]
    .into_iter()
    .flatten()
    .map(|s| s.trim_matches(js_space))
    .find(|s| !s.is_empty())
    .map(|s| crate::oauth::redact_with(s.to_owned(), [key], "[api key]"));
    match status{
        401|403=>Error("AUTH_FAILED","Jev refused the API key\nSuggestion: Create a key at console.typesafe.ai → Settings → Keys, then run: agentio jev profile add".into()),
        400|422=>invalid(format!("Jev refused the question: {}",detail.as_deref().unwrap_or("invalid request"))),
        429=>Error("RATE_LIMITED","Jev's rate limit is reached\nSuggestion: Wait a few seconds and retry".into()),
        _=>Error("API_ERROR",match detail{Some(msg)=>format!("Jev error ({status}): {msg}"),None=>format!("Jev answered {status}")})
    }
}
fn jev(key: &str, model: Value, state: Value, q: Value) -> Result<Value> {
    let model = if model.is_null() {
        Value::from("jev-latest")
    } else {
        model
    };
    let mut payload = json!({"model":model,"state":null,"questions":{"answer":q}});
    payload["state"] = state;
    let url = "https://api.typesafe.ai/v1/systemone";
    #[cfg(test)]
    let fixture = std::env::var("JEV_FIXTURE").ok();
    #[cfg(test)]
    let url = fixture
        .as_deref()
        .filter(|s| s.starts_with("http://127.0.0.1:"))
        .unwrap_or(url);
    let body = js_json(&payload, false);
    let timeout = Duration::from_secs(60);
    let agent = services::http_agent(timeout);
    let mut res = services::follow_redirects(
        "POST",
        url,
        timeout,
        services::FETCH_REDIRECT_LIMIT,
        |method, target, authorized, remaining| {
            macro_rules! headers {
                ($req:expr) => {{
                    let request = $req
                        .config()
                        .timeout_global(Some(remaining))
                        .build()
                        .header("Accept", "application/json");
                    if authorized {
                        request.header("Authorization", format!("Bearer {key}"))
                    } else {
                        request
                    }
                }};
            }
            if method == "POST" {
                headers!(agent.post(target))
                    .header("Content-Type", "application/json")
                    .send(body.as_str())
            } else {
                headers!(agent.get(target)).call()
            }
            .map_err(|_| Error("NETWORK_ERROR", "Jev request failed".into()))
        },
    )
    .map_err(|_| {
        Error(
            "NETWORK_ERROR",
            "Cannot reach Jev at api.typesafe.ai\nSuggestion: Check your network and retry".into(),
        )
    })?;
    // JSON.stringify prints overflowing numbers as null. This still fails
    // the numeric type checks below for required answer fields, while
    // keeping valid answers usable if optional metadata overflows.
    let mut reply = res
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_vec()
        .ok()
        .and_then(|bytes| nested_json_for_output(&services::fetch_text(&bytes)).ok())
        .unwrap_or_default();
    if !res.status().is_success() {
        return Err(api_error(res.status().as_u16(), &reply, key));
    }
    let mut answer = reply
        .get_mut("answers")
        .and_then(|v| v.get_mut("answer"))
        .map(Value::take)
        .unwrap_or_default();
    if answer["type"] != q["type"]
        || !match q["type"].as_str() {
            Some("noul") => answer["noul"].is_number(),
            Some("choice") => answer["choice"].is_string() && answer["confidence"].is_number(),
            Some("score") => answer["score"].is_number() && answer["confidence"].is_number(),
            _ => false,
        }
    {
        return Err(Error(
            "API_ERROR",
            "Jev answered without a usable answer".into(),
        ));
    }
    answer["model"] = reply["model"].as_str().map(Value::from).unwrap_or(model);
    answer["usage"] = reply.get_mut("usage").map(Value::take).unwrap_or_default();
    Ok(answer)
}
fn question(a: &Args, op: &str) -> Result<(Value, f64)> {
    let question = a.arg(0)?.trim_matches(js_space);
    if question.is_empty() {
        return Err(invalid("The question cannot be blank"));
    }
    let mut q = json!({"type":op,"instructions":question});
    let mut threshold = 0.5;
    match op {
        "choice" => {
            let opts = a
                .flags
                .get("option")
                .filter(|v| v.len()>=2)
                .ok_or_else(|| invalid("A choice needs at least two --option values\nSuggestion: Pass --option key=\"description\" for each option"))?;
            if opts.len() > 255 {
                return Err(invalid("A choice takes at most 255 options"));
            }
            q["criteria"] = json!({});
            for raw in opts {
                let (key, desc) = raw
                    .split_once('=')
                    .map(|(k, v)| (k.trim_matches(js_space), v.trim_matches(js_space)))
                    .filter(|(k, v)| !k.is_empty() && !v.is_empty())
                    .ok_or_else(|| {
                        invalid(format!("--option must be key=description, not \"{raw}\""))
                    })?;
                // Assignment to __proto__ on the reference plain object
                // with a string value does not create an own property.
                if key == "__proto__" {
                    continue;
                }
                if q["criteria"].get(key).is_some() {
                    return Err(invalid(format!("--option \"{key}\" is given twice")));
                }
                q["criteria"][key] = desc.into();
            }
        }
        "score" => {
            let levels = a
                .flags
                .get("level")
                .filter(|v| (2..=10).contains(&v.len()))
                .ok_or_else(|| invalid("A score needs 2 to 10 --level values, lowest first"))?;
            if levels.iter().any(|l| l.trim_matches(js_space).is_empty()) {
                return Err(invalid("A --level cannot be blank"));
            }
            q["criteria"] = json!(
                levels
                    .iter()
                    .map(|s| s.trim_matches(js_space))
                    .collect::<Vec<_>>()
            )
        }
        "yesno" => {
            q["type"] = "noul".into();
            let raw = a.get("threshold").unwrap_or("0.5").trim_matches(js_space);
            let valid = matches!(raw, "0" | "1")
                || raw.split_once('.').is_some_and(|(n, f)| {
                    matches!(n, "" | "0" | "1")
                        && !f.is_empty()
                        && f.bytes()
                            .all(|b| b.is_ascii_digit() && (n != "1" || b == b'0'))
                });
            if !valid {
                return Err(invalid(format!(
                    "--threshold must be a number from 0 to 1, not \"{}\"",
                    a.get("threshold").unwrap()
                )));
            }
            threshold = raw.parse().map_err(|_| invalid("Invalid threshold"))?
        }
        _ => return Err(invalid("Unknown question type")),
    }
    Ok((q, threshold))
}
pub fn prepare(a: &mut Args) -> Result<()> {
    if !matches!(
        a.path.get(1).map(String::as_str),
        Some("yesno" | "choice" | "score")
    ) {
        return Ok(());
    }
    question(a, &a.path[1])?;
    optional(a, "model")?;
    let piped = read_stdin()?.unwrap_or_default();
    if !piped.is_empty() && a.has("state") {
        return Err(invalid(
            "Input given both on stdin and with --state\nSuggestion: Use one of them",
        ));
    }
    let raw = a.get("state").unwrap_or(&piped).trim_matches(js_space);
    if raw.is_empty() {
        return Err(invalid(
            "No input to evaluate\nSuggestion: Pipe it on stdin, or pass --state <text>",
        ));
    }
    a.flags.insert("state".into(), vec![raw.to_owned()]);
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    let (q, threshold) = question(a, &op)?;
    let raw = a.get("state").unwrap_or_default();
    let state = if raw.starts_with(['{', '[']) {
        nested_json_for_output(raw).unwrap_or_else(|_| raw.into())
    } else {
        raw.into()
    };
    let model = optional(a, "model")?
        .map(Value::from)
        .unwrap_or_else(|| ctx.credentials["model"].clone());
    let key = ctx.credentials["apiKey"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| config("Missing API key"))?;
    let v = jev(key, model, state, q)?;
    let n = v["noul"].as_f64().unwrap_or_default();
    if a.has("json") {
        println!("{}", js_json(&v, false))
    } else {
        let confidence = fixed_two(v["confidence"].as_f64().unwrap_or_default());
        match op.as_str() {
            "choice" => println!("{} {confidence}", v["choice"].as_str().unwrap()),
            "score" => println!(
                "{} (confidence {confidence})",
                decimal_string(v["score"].as_f64().unwrap())
            ),
            _ => println!(
                "{} {}",
                if n >= threshold { "yes" } else { "no" },
                fixed_two(n)
            ),
        }
    }
    if op == "yesno" && n < threshold {
        std::process::exit(1)
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "subprocess entry point for tests/jev.ts"]
    fn fixture() {
        let args: Vec<String> = serde_json::from_str(&std::env::var("JEV_CASE").unwrap()).unwrap();
        assert_eq!(args[0], "jev");
        println!("BEGIN OUTPUT");
        crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
        std::process::exit(0)
    }
    #[test]
    #[ignore = "requires Docker and the Bun reference"]
    fn compare_bun_jev() {
        assert!(
            std::process::Command::new("bun")
                .arg("tests/jev.ts")
                .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
                .status()
                .unwrap()
                .success()
        )
    }
    #[test]
    fn typed_questions() {
        use super::*;
        let cat = crate::catalog::load();
        let a = Args::parse(
            &cat,
            &[
                "jev", "choice", "classify", "--option", "a=one", "--option", "b=two",
            ],
        )
        .unwrap();
        assert_eq!(
            question(&a, "choice").unwrap().0["criteria"],
            json!({"a":"one","b":"two"})
        );
        for n in ["-1", "1.01", "abc", "1e-1"] {
            let a = Args::parse(&cat, &["jev", "yesno", "ok?", "--threshold", n]).unwrap();
            assert!(question(&a, "yesno").is_err())
        }
    }
}
