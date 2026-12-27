use super::*;
use std::thread;
use tiny_http::{Header, Response, Server};

fn exercise(
    argv: &[&str],
    links: bool,
    steps: Vec<Vec<(u16, Value)>>,
) -> (Vec<Value>, Vec<String>) {
    let mut a = Args::parse(&crate::catalog::load(), argv).unwrap();
    prepare(&mut a).unwrap();
    let input = rows(&a, links, false).unwrap();
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}/drive/v3", server.server_addr());
    let worker = thread::spawn(move || {
        let mut bodies = vec![];
        for step in steps {
            let mut req = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert_eq!(req.url(), "/batch/drive/v3");
            assert_eq!(req.method().as_str(), "POST");
            assert!(req.headers().iter().any(|h|h.field.equiv("Authorization")&&h.value.as_str()=="Bearer fixture"));
            let boundary = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("Content-Type"))
                .unwrap()
                .value
                .as_str()
                .strip_prefix("multipart/mixed; boundary=")
                .unwrap()
                .to_string();
            let mut body = String::new();
            req.as_reader().read_to_string(&mut body).unwrap();
            assert!(body.ends_with(&format!("--{boundary}--\r\n")));
            assert_eq!(body.matches("Content-ID:").count(), step.len());
            bodies.push(body);
            let mut raw = String::new();
            for (i, (code, value)) in step.into_iter().enumerate().rev() {
                raw.push_str(&format!("--fixture\r\nContent-Type: application/http\r\nContent-ID: <response-item-{i}>\r\n\r\nHTTP/1.1 {code} x\r\nContent-Type: application/json\r\n\r\n{value}\r\n"));
            }
            raw.push_str("--fixture--\r\n");
            req.respond(
                Response::from_string(raw).with_header(
                    Header::from_bytes("Content-Type", "multipart/mixed; boundary=\"fixture\"")
                        .unwrap(),
                ),
            )
            .unwrap();
        }
        bodies
    });
    let result = process(
        &Client {
            base: &base,
            token: Some("fixture".into()),
            renewal: None,
        },
        &a,
        links,
        &input,
        50,
        &mut HashSet::new(),
    )
    .unwrap();
    (result, worker.join().unwrap())
}
#[test]
fn selective_retry_and_partial_move() {
    let (out, requests) = exercise(
        &[
            "gdrive", "move", "one", "two", "three", "one", "--to", "dest",
        ],
        false,
        vec![
            vec![
                (429, json!({})),
                (404, json!({"error":{"message":"gone"}})),
                (200, json!({"parents":["dest"]})),
            ],
            vec![(200, json!({"parents":["old","dest"]}))],
            vec![(200, json!({"parents":["dest"]}))],
        ],
    );
    assert_eq!(out[0]["parents"], json!(["dest"]));
    assert_eq!(out[1]["error"], "404: gone");
    assert_eq!(out[2]["note"], "Already in destination");
    assert_eq!(out[3]["status"], "error");
    assert!(requests[1].contains("GET /drive/v3/files/one?"));
    assert!(requests[2].contains("PATCH /drive/v3/files/one?"));
    assert!(requests[2].contains("removeParents=old HTTP"));
}
#[test]
fn dry_move_only_looks_up_metadata() {
    let (out, req) = exercise(
        &["gdrive", "move", "file", "new", "--dry-run"],
        false,
        vec![vec![(200, json!({"parents":["old"]}))]],
    );
    assert_eq!(out[0]["dryRun"], true);
    assert!(req[0].contains("GET /drive/v3/files/file?"));
}
#[test]
fn shortcut_filters_parent_locally() {
    assert_eq!(
        csv(r#"id,root,"one, ""two""""#),
        ["id", "root", "one, \"two\""]
    );
    let csv_file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(csv_file.path(), "targetId,parentId\none,root\ntwo,root\n").unwrap();
    let parent = json!({"id":"resolved","mimeType":FOLDER});
    let (out, req) = exercise(
        &[
            "gdrive",
            "shortcut",
            "--batch",
            csv_file.path().to_str().unwrap(),
        ],
        true,
        vec![
            vec![
                (200, json!({"name":"A"})),
                (200, parent.clone()),
                (
                    200,
                    json!({"files":[{"id":"previous","parents":["resolved"]}]}),
                ),
                (200, json!({"name":"B"})),
                (200, parent),
                (
                    200,
                    json!({"files":[{"id":"elsewhere","parents":["other"]}]}),
                ),
            ],
            vec![(200, json!({"id":"created"}))],
        ],
    );
    assert_eq!(out[0]["shortcutId"], "previous");
    assert_eq!(out[1]["shortcutId"], "created");
    assert!(req[0].contains("shortcutDetails.targetId"));
    assert!(!req[0].contains("in%20parents"));
    assert!(req[1].contains("POST /drive/v3/files?"));
    let payload: Value =
        serde_json::from_str(req[1].lines().find(|line| line.starts_with('{')).unwrap()).unwrap();
    assert_eq!(
        payload,
        json!({"name":"B","mimeType":SHORTCUT,"parents":["root"],"shortcutDetails":{"targetId":"two"}})
    );
}

#[test]
fn redirected_batches_keep_credentials_and_writes_on_the_original_origin() {
    for status in [303, 307, 308] {
        let origin = Server::http("127.0.0.1:0").unwrap();
        let other = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}/drive/v3", origin.server_addr());
        let target = format!("http://{}/result", other.server_addr());
        let worker = thread::spawn(move || {
            let client = Client {
                base: &base,
                token: Some("fixture".into()),
                renewal: None,
            };
            http::all(
                &client,
                &[Call("PATCH", "/files/doc".into(), Some(json!({})))],
                1,
            )
        });
        let wait = Duration::from_secs(3);
        let req = origin.recv_timeout(wait).unwrap().unwrap();
        assert_eq!(req.method().as_str(), "POST");
        req.respond(
            Response::empty(status).with_header(Header::from_bytes("Location", target).unwrap()),
        )
        .unwrap();
        if status == 303 {
            let req = other.recv_timeout(wait).unwrap().unwrap();
            assert_eq!(req.method().as_str(), "GET");
            assert!(!req.headers().iter().any(|h| h.field.equiv("Authorization")));
            assert_eq!(req.body_length().unwrap_or(0), 0);
            req.respond(Response::empty(401)).unwrap();
            assert!(matches!(
                worker.join().unwrap(),
                Err(Error("AUTH_EXPIRED", _))
            ));
        } else {
            assert!(matches!(
                worker.join().unwrap(),
                Err(Error("NETWORK_ERROR", _))
            ));
            assert!(other.try_recv().unwrap().is_none());
        }
        assert!(origin.try_recv().unwrap().is_none());
    }
}
