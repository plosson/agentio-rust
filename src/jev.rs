use crate::{
    ask::{optional, stdin},
    cli::*,
    plugins::Context,
    profiles, services,
};
use serde_json::{Value, json};

pub fn setup(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let key = match a.get("api-key") {
        Some(key) => key.trim().to_owned(),
        None => {
            eprintln!("console.typesafe.ai → Settings → Keys");
            prompt("? API key", true)?
        }
    };
    if key.is_empty() {
        return Err(invalid("API key is required"));
    }
    let model = match a.get("model") {
        Some(m) => m.trim().to_owned(),
        None => {
            eprintln!("Blank for jev-latest");
            eprint!("? Default model: ");
            let mut line = String::new();
            if std::io::stdin().read_line(&mut line)? == 0 {
                eprintln!()
            }
            line.trim().to_owned()
        }
    };
    let mut c = json!({"apiKey":key});
    if !model.is_empty() {
        c["model"] = model.into()
    }
    validate("jev", &c)?;
    let info = c["model"]
        .as_str()
        .map(|m| format!("Connected to Jev ({m})"))
        .unwrap_or_else(|| "Connected to Jev".into());
    profiles::add(store, a, "jev", "default", c, Some(&info))?;
    Ok(())
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    jev(
        c,
        None,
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
    .map(str::trim)
    .find(|s| !s.is_empty())
    .map(|s| s.replace(key, "[api key]"));
    match status{
        401|403=>Error("AUTH_FAILED","Jev refused the API key\nSuggestion: Create a key at console.typesafe.ai → Settings → Keys, then run: agentio jev profile add".into()),
        400|422=>invalid(format!("Jev refused the question: {}",detail.as_deref().unwrap_or("invalid request"))),
        429=>Error("RATE_LIMITED","Jev's rate limit is reached\nSuggestion: Wait a few seconds and retry".into()),
        _=>Error("API_ERROR",match detail{Some(msg)=>format!("Jev error ({status}): {msg}"),None=>format!("Jev answered {status}")})
    }
}
fn jev(c: &Value, model: Option<&str>, state: Value, q: Value) -> Result<Value> {
    let model = model.or(c["model"].as_str()).unwrap_or("jev-latest");
    let payload = json!({"model":model,"state":state,"questions":{"answer":q}});
    let url = "https://api.typesafe.ai/v1/systemone";
    #[cfg(test)]
    let fixture = std::env::var("JEV_FIXTURE").ok();
    #[cfg(test)]
    let url = fixture
        .as_deref()
        .filter(|s| s.starts_with("http://127.0.0.1:"))
        .unwrap_or(url);
    let key = c["apiKey"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| config("Missing API key"))?;
    let mut res = services::request_raw("POST", url, Some(key), payload).map_err(|_| {
        Error(
            "NETWORK_ERROR",
            "Cannot reach Jev at api.typesafe.ai\nSuggestion: Check your network and retry".into(),
        )
    })?;
    let reply: Value = res
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_json()
        .unwrap_or_default();
    if !res.status().is_success() {
        return Err(api_error(res.status().as_u16(), &reply, key));
    }
    let mut answer = reply["answers"]["answer"].clone();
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
    answer["model"] = reply["model"].as_str().unwrap_or(model).into();
    answer["usage"] = reply["usage"].clone();
    Ok(answer)
}
fn question(a: &Args, op: &str) -> Result<(Value, f64)> {
    let question = a.arg(0)?.trim();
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
            for raw in opts {
                let (key, desc) = raw
                    .split_once('=')
                    .map(|(k, v)| (k.trim(), v.trim()))
                    .filter(|(k, v)| !k.is_empty() && !v.is_empty())
                    .ok_or_else(|| {
                        invalid(format!("--option must be key=description, not \"{raw}\""))
                    })?;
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
            if levels.iter().any(|l| l.trim().is_empty()) {
                return Err(invalid("A --level cannot be blank"));
            }
            q["criteria"] = json!(levels.iter().map(|s| s.trim()).collect::<Vec<_>>())
        }
        "yesno" => {
            q["type"] = "noul".into();
            let raw = a.get("threshold").unwrap_or("0.5").trim();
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
    let piped = stdin()?;
    if !piped.is_empty() && a.has("state") {
        return Err(invalid(
            "Input given both on stdin and with --state\nSuggestion: Use one of them",
        ));
    }
    let raw = a.get("state").unwrap_or(&piped).trim();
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
    let state = serde_json::from_str::<Value>(raw)
        .ok()
        .filter(|v| v.is_array() || v.is_object())
        .unwrap_or_else(|| raw.into());
    let v = jev(ctx.credentials, optional(a, "model")?, state, q)?;
    let n = v["noul"].as_f64().unwrap_or_default();
    if a.has("json") {
        println!("{v}")
    } else {
        let confidence = fixed_two(v["confidence"].as_f64().unwrap_or_default());
        match op.as_str() {
            "choice" => println!("{} {confidence}", v["choice"].as_str().unwrap()),
            "score" => println!("{} (confidence {confidence})", v["score"].as_f64().unwrap()),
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
