use super::*;

fn resolve(api: &Api, reference: &str, invoice: bool, import: bool) -> Result<Option<Value>> {
    if reference.trim().is_empty() {
        return Err(invalid("Missing reference"));
    }
    let keys = if invoice {
        "id peppolInvoiceId invoiceReference"
    } else {
        "id invoiceReference documentNumber fiduciaryDocumentId paymentReference"
    };
    let mut hits = api
        .documents(invoice, true)?
        .into_iter()
        .filter(|v| keys.split_whitespace().any(|k| v[k] == reference))
        .collect::<Vec<_>>();
    match hits.len() {
        0 if invoice => Ok(None),
        0 if import => Err(Error(
            "NOT_FOUND",
            format!(
                "No Peppol document matches \"{reference}\"\nSuggestion: Pass a Peppol document id, invoice reference, document number, or fiduciary document id. Run: agentio falco peppol list"
            ),
        )),
        0 => Err(Error(
            "NOT_FOUND",
            format!(
                "No invoice or Peppol document matches \"{reference}\"\nSuggestion: Pass a Peppol document id, invoice id, invoice reference, or fiduciary document id. Run: agentio falco peppol list"
            ),
        )),
        1 => Ok(hits.pop()),
        count => {
            let (kind, field, key) = if invoice {
                ("invoice", "peppol", "peppolInvoiceId")
            } else if import {
                ("Peppol document", "state", "importState")
            } else {
                ("Peppol document", "fiduciary", "fiduciaryDocumentId")
            };
            let lines = hits
                .iter()
                .map(|d| {
                    let name = d["invoiceReference"]
                        .as_str()
                        .or_else(|| {
                            if import {
                                d["documentNumber"].as_str()
                            } else {
                                None
                            }
                        })
                        .unwrap_or("(no ref)");
                    format!(
                        "  {name}  id={}  {field}={}",
                        text(d, "id"),
                        d[key].as_str().unwrap_or("-")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Err(invalid(format!(
                "\"{reference}\" matches {count} {kind}s:\n{lines}\nSuggestion: Re-run with the {kind} id"
            )))
        }
    }
}

fn describe(d: &Value, invoice: bool) -> String {
    let name = d["invoiceReference"]
        .as_str()
        .or_else(|| {
            if invoice {
                None
            } else {
                d["documentNumber"].as_str()
            }
        })
        .unwrap_or(text(d, "id"));
    let amount = output::amount(
        d,
        if invoice {
            "invoiceCurrency"
        } else {
            "currency"
        },
    );
    format!(
        "{name} ({}, {amount})",
        d["supplierName"].as_str().unwrap_or("?")
    )
}
fn report(a: &Args, v: &Value) {
    if a.get("format") == Some("json") {
        println!("{v:#}")
    }
}
fn confirmation(ok: bool) -> &'static str {
    if ok { " ✓" } else { " (unverified)" }
}
fn imported(label: &str) -> Error {
    invalid(format!(
        "{label} is already imported\nSuggestion: Nothing to do. Run: agentio falco peppol list"
    ))
}
fn import(api: &Api, a: &Args, reference: &str) -> Result<()> {
    let doc = resolve(api, reference, false, true)?.ok_or_else(missing)?;
    let label = describe(&doc, false);
    let id = text(&doc, "id");
    if doc["doNotImport"] == true {
        return Err(invalid(format!(
            "{label} is marked do-not-import\nSuggestion: Clear that flag in Falco before importing, or pick another document"
        )));
    }
    if doc["importState"] == "Imported" {
        return Err(imported(&label));
    }
    if a.has("dry-run") {
        eprintln!(
            "Would import {label} (id={id}, state={})",
            doc["importState"].as_str().unwrap_or("—")
        );
        report(a, &doc);
        return Ok(());
    }
    let mut res = services::request_raw(
        "POST",
        &format!("{}/peppol/transfer-falco", api.base),
        Some(api.token),
        json!({"PeppolDocumentId":id}),
    )?;
    let status = res.status().as_u16();
    let raw = res
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|_| malformed())?;
    if status == 400 && raw.to_ascii_lowercase().contains("already_imported") {
        return Err(imported(&format!("Peppol document {id}")));
    }
    if !res.status().is_success() {
        return Err(failed(
            status,
            &format!("importing Peppol document {id} into the invoice register"),
        ));
    }
    let updated:Value=serde_json::from_str(&raw).map_err(|_|Error("API_ERROR",format!("Falco returned an invalid response while importing Peppol document {id} into the invoice register")))?;
    let confirmed = updated["importState"] == "Imported";
    eprintln!(
        "{label}: {} -> {}{}",
        doc["importState"].as_str().unwrap_or("?"),
        updated["importState"].as_str().unwrap_or("?"),
        confirmation(confirmed)
    );
    let invoice = match api.documents(true, true) {
        Ok(rows) => rows.into_iter().find(|r| r["peppolInvoiceId"] == id),
        Err(e) => {
            eprintln!("  could not re-read invoice register: {}", e.1);
            None
        }
    };
    if let Some(row) = &invoice {
        eprintln!(
            "  invoice register: {}  id={}",
            describe(row, true),
            text(row, "id")
        )
    } else if confirmed {
        eprintln!("  invoice register: not visible yet (import accepted)")
    }
    report(a, &json!({"document":updated,"invoice":invoice}));
    if !confirmed {
        return Err(Error(
            "API_ERROR",
            format!(
                "Falco accepted the import but importState is {}\nSuggestion: Re-run with the same ref to confirm, or check the Falco purchase-invoices view",
                updated["importState"].as_str().unwrap_or("unknown")
            ),
        ));
    }
    Ok(())
}
fn failed(status: u16, what: &str) -> Error {
    let code = match status {
        401 => "AUTH_FAILED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        429 => "RATE_LIMITED",
        _ => "API_ERROR",
    };
    let hint = if status == 401 {
        "\nSuggestion: Run: agentio reauth"
    } else {
        ""
    };
    Error(
        code,
        format!("Falco request failed while {what} (HTTP {status}){hint}"),
    )
}
fn mark(api: &Api, a: &Args, reference: &str) -> Result<()> {
    let status = match a.get("status").unwrap_or("Paid") {
        "Paid" if !a.has("unpaid") => "Paid",
        "Paid" | "NotPaid" => "NotPaid",
        s => {
            return Err(invalid(format!(
                "--status must be Paid or NotPaid, got: {s}"
            )));
        }
    };
    let (invoice, doc) = if let Some(row) = resolve(api, reference, true, false)? {
        (true, row)
    } else {
        (
            false,
            resolve(api, reference, false, false)?.ok_or_else(missing)?,
        )
    };
    let label = describe(&doc, invoice);
    if doc["paymentStatus"] == status {
        eprintln!("{label} is already {status}; nothing to do.");
        report(a, &doc);
        return Ok(());
    }
    let id = text(&doc, "id");
    let (path, body) = if invoice {
        (
            "document/invoices/status".to_owned(),
            json!({"DocumentId":id,"PaymentStatus":status}),
        )
    } else {
        (
            format!("peppol/document/{}/status", segment(id)?),
            json!({"Status":status}),
        )
    };
    let res = services::request_raw(
        "PUT",
        &format!("{}/{path}", api.base),
        Some(api.token),
        body,
    )?;
    if !res.status().is_success() {
        return Err(failed(
            res.status().as_u16(),
            &format!("updating payment status for {id}"),
        ));
    }
    // A successful PUT commits the operation. Only the subsequent read can
    // confirm visibility. Do not retry the write after a failed read.
    let updated = match api.documents(invoice, true) {
        Ok(rows) => rows.into_iter().find(|d| d["id"] == id),
        Err(e) => {
            eprintln!("  could not re-read to confirm: {}", e.1);
            None
        }
    };
    let seen = updated.as_ref().and_then(|d| d["paymentStatus"].as_str());
    let confirmed = seen == Some(status);
    eprintln!(
        "{label}: {} -> {}{}",
        doc["paymentStatus"].as_str().unwrap_or("?"),
        seen.unwrap_or(status),
        confirmation(confirmed)
    );
    if let Some(row) = &updated {
        report(a, row)
    }
    if !confirmed {
        return Err(Error(
            "API_ERROR",
            format!(
                "Falco accepted the change to {status} but it is not visible yet\nSuggestion: The write was sent; nothing needs redoing. Re-run to confirm it landed."
            ),
        ));
    }
    Ok(())
}
pub(super) fn change(api: &Api, a: &Args, is_import: bool) -> Result<Value> {
    let reference = a.arg(0)?;
    if is_import {
        import(api, a, reference)?
    } else {
        mark(api, a, reference)?
    }
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tiny_http::{Response, Server};
    const REGISTER: &str = "/document/invoices";
    const INBOX: &str = "/peppol/documents/org";
    fn simulate(
        args: &str,
        read_only: bool,
        steps: Vec<(&'static str, &'static str, u16, Value, Value)>,
    ) -> Result<Value> {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let worker =
            std::thread::spawn(move || {
                for (method, path, status, payload, answer) in steps {
                    let mut req = server
                        .recv_timeout(Duration::from_secs(3))
                        .unwrap()
                        .expect("expected Falco request");
                    assert_eq!(req.method().as_str(), method);
                    assert!(req.headers().iter().any(|h| h.field.equiv("Authorization")
                        && h.value.as_str() == "Bearer synthetic"));
                    let url = url::Url::parse(&format!("http://localhost{}", req.url())).unwrap();
                    assert_eq!(url.path(), path);
                    if method == "GET" {
                        if path == REGISTER {
                            assert!(url.query_pairs().any(|(k, v)| k == "take" && v == "100"))
                        }
                        assert_eq!(
                            url.query_pairs()
                                .find(|(k, _)| k == "last")
                                .map(|(_, v)| v.into_owned()),
                            payload.as_str().map(String::from)
                        );
                    } else {
                        assert_eq!(
                            serde_json::from_reader::<_, Value>(req.as_reader()).unwrap(),
                            payload
                        )
                    }
                    let body = if answer.is_null() {
                        String::new()
                    } else {
                        answer.to_string()
                    };
                    req.respond(Response::from_string(body).with_status_code(status))
                        .unwrap();
                }
                assert!(
                    server
                        .recv_timeout(Duration::from_millis(100))
                        .unwrap()
                        .is_none(),
                    "unexpected request or duplicated write"
                );
            });
        let api = Api {
            base: &base,
            bill: &base,
            org: "org",
            token: "synthetic",
        };
        let a = Args::parse(
            &crate::catalog::load(),
            &args.split_whitespace().collect::<Vec<_>>(),
        )
        .unwrap();
        let result = execute(
            &Context {
                remote: false,
                service: "falco",
                args: &a,
                profile: "demo",
                read_only,
                credentials: &Value::Null,
            },
            &api,
        );
        worker.join().unwrap();
        result
    }
    fn page(
        path: &'static str,
        rows: Value,
    ) -> Vec<(&'static str, &'static str, u16, Value, Value)> {
        let last = rows.as_array().unwrap().last().map(|r| r["id"].clone());
        let mut steps = vec![("GET", path, 200, Value::Null, rows)];
        if let Some(cursor) = last {
            steps.push(("GET", path, 200, cursor, json!([])))
        }
        steps
    }
    #[test]
    fn register_payment_is_idempotent_and_never_retried() {
        let cmd = "falco peppol mark-paid ref";
        let before = json!([{"id":"i","invoiceReference":"ref","paymentStatus":"NotPaid"}]);
        let after = json!([{"id":"i","invoiceReference":"ref","paymentStatus":"Paid"}]);
        assert_eq!(
            simulate(cmd, true, vec![]).unwrap_err().0,
            "PERMISSION_DENIED"
        );
        simulate(cmd, false, page(REGISTER, after.clone())).unwrap();
        let mut send = page(REGISTER, before.clone());
        send.push((
            "PUT",
            "/document/invoices/status",
            204,
            json!({"DocumentId":"i","PaymentStatus":"Paid"}),
            Value::Null,
        ));
        for confirm in [
            page(REGISTER, before),
            vec![("GET", REGISTER, 503, Value::Null, json!({}))],
        ] {
            let error = simulate(cmd, false, [send.clone(), confirm].concat()).unwrap_err();
            assert_eq!(error.0, "API_ERROR");
            assert!(error.1.contains("The write was sent"));
        }
        simulate(cmd, false, [send, page(REGISTER, after)].concat()).unwrap();
    }
    #[test]
    fn falls_back_to_inbox_only_when_register_has_no_hit() {
        let cmd = "falco peppol mark-paid ref --unpaid";
        let mut steps = page(REGISTER, json!([]));
        steps.extend(page(
            INBOX,
            json!([{"id":"p","paymentReference":"ref","paymentStatus":"Paid"}]),
        ));
        steps.push((
            "PUT",
            "/peppol/document/p/status",
            200,
            json!({"Status":"NotPaid"}),
            json!({}),
        ));
        steps.extend(page(INBOX, json!([{"id":"p","paymentStatus":"NotPaid"}])));
        simulate(cmd, false, steps).unwrap();
        let conflict = page(
            REGISTER,
            json!([{"id":"a","invoiceReference":"ref"},{"id":"b","invoiceReference":"ref"}]),
        );
        assert_eq!(
            simulate(cmd, false, conflict).unwrap_err().0,
            "INVALID_PARAMS"
        );
    }
    #[test]
    fn import_checks_response_even_when_register_lags() {
        let cmd = "falco peppol import ref";
        let pages = page(
            INBOX,
            json!([{"id":"p","documentNumber":"ref","importState":"NotImported"}]),
        );
        simulate(&format!("{cmd} --dry-run"), true, pages.clone()).unwrap();
        assert_eq!(
            simulate(cmd, true, vec![]).unwrap_err().0,
            "PERMISSION_DENIED"
        );
        for state in ["Processing", "Imported"] {
            let mut steps = pages.clone();
            steps.push((
                "POST",
                "/peppol/transfer-falco",
                200,
                json!({"PeppolDocumentId":"p"}),
                json!({"id":"p","importState":state}),
            ));
            steps.push(("GET", REGISTER, 503, Value::Null, json!({})));
            let result = simulate(cmd, false, steps);
            if state == "Imported" {
                result.unwrap();
            } else {
                assert!(result.unwrap_err().1.contains("importState is Processing"))
            }
        }
        let blocked = page(
            INBOX,
            json!([{"id":"p","documentNumber":"ref","doNotImport":true}]),
        );
        assert_eq!(
            simulate(cmd, false, blocked).unwrap_err().0,
            "INVALID_PARAMS"
        );
    }
}
