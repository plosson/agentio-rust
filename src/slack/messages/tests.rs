use super::*;
use sha2::{Digest, Sha256};
use tiny_http::{Response, Server};

#[test]
#[ignore = "uses the pinned Bun source in the Docker comparison image"]
fn compare_bun() {
    let dir = tempfile::tempdir().unwrap();
    let team = crate::crypto::random_key();
    let root = dir.path().to_str().unwrap();
    let output = std::process::Command::new("bun")
        .args(["tests/slack-messages.ts", root, &team])
        .env("AGENTIO_HOME", dir.path().join("bun"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Value = serde_json::from_slice(&output.stdout).unwrap();
    let catalog = crate::catalog::load();
    for case in items(&expected, "cases") {
        let mut argv = vec![
            "slack",
            "messages",
            "--since",
            "2024-01-01",
            "--until",
            "2024-01-01",
            "--include-public",
        ];
        if case["raw"] == true {
            argv.push("--raw")
        }
        let args = Args::parse(&catalog, &argv).unwrap();
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let api = Api::new(&base, Auth::User("fixture".into()));
        let calls = items(case, "calls").to_vec();
        let worker = std::thread::spawn(move || {
            for step in calls {
                let mut req = server
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                assert_eq!(req.url(), format!("/{}", text(&step, "method")));
                let mut body = String::new();
                req.as_reader().read_to_string(&mut body).unwrap();
                let fields = url::form_urlencoded::parse(body.as_bytes())
                    .into_owned()
                    .collect::<HashMap<_, _>>();
                assert_eq!(json!(fields), step["params"], "{}", req.url());
                req.respond(Response::from_string(step["data"].to_string()))
                    .unwrap();
            }
        });
        let result = history::collect(&api, &args);
        worker.join().unwrap();
        let result = result.unwrap();
        let replies: Vec<_> = items(&result["conversations"][0], "messages")
            .iter()
            .filter(|m| m["parent"].is_object())
            .collect();
        assert_eq!(replies.len(), 3);
        assert!(replies[0]["parent"]["text"].is_string());
        assert!(
            replies[1..]
                .iter()
                .all(|m| m["parent"].get("files").is_none())
        );
        assert_eq!(render(&result), case["output"]);
        if case["raw"] == false {
            let args = Args::parse(
                &catalog,
                &[
                    "slack",
                    "attachments",
                    "--since",
                    "2024-01-01",
                    "--out",
                    root,
                    "--dry-run",
                ],
            )
            .unwrap();
            for name in ["manifest.csv", "manifest.json"] {
                std::fs::remove_file(dir.path().join(name)).unwrap()
            }
            assert!(!attachments::export(&api, &args, &result).unwrap());
            let read = |name| std::fs::read_to_string(dir.path().join(name)).unwrap();
            assert_eq!(read("manifest.json"), expected["json"]);
            assert_eq!(read("manifest.csv"), expected["csv"]);
        }
        assert_eq!(
            MessageJson(&result).to_string(),
            js_json(&case["result"], true)
        );
    }
    let scope = format!("{:x}", Sha256::digest(format!("{team}:U01")));
    let dir = crate::config_dir()
        .unwrap()
        .join("cache/slack")
        .join(&scope[..24]);
    let cache = std::fs::read_to_string(dir.join("directory.json")).unwrap();
    assert!(!cache.contains("private@example.invalid"));
    assert!(cache.contains("First Name"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn streamed_parents_are_scoped_to_thread_and_conversation() {
    let mut report = json!({"since":"start","until":"end","conversations":[]});
    assert_eq!(MessageJson(&report).to_string(), js_json(&report, true));
    for id in ["C01", "C02"] {
        let messages = json!([
            {"ts":"10","text":"root","replies":[{"text":"nested"}]},
            {"ts":"11","parent":{"ts":"1","text":id,"files":[{"name":"letter\n💬","size":1e-7}]}},
            {"ts":"12","parent":{"ts":"1"}},
            {"ts":"13","parent":{"ts":"2","text":"next"}},
            {"ts":"14","parent":{"ts":"2"}},
            {"ts":"15","parent":{"ts":"3"}}
        ]);
        report["conversations"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":id,"messages":messages}));
    }
    let mut expected = report.clone();
    for row in expected["conversations"].as_array_mut().unwrap() {
        let messages = &mut row["messages"];
        messages[2]["parent"] = messages[1]["parent"].clone();
        messages[4]["parent"] = messages[3]["parent"].clone();
    }
    assert_eq!(MessageJson(&report).to_string(), js_json(&expected, true));
}
