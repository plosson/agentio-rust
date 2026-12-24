use crate::{cli::*, keys, plugins, vault};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use std::{env, fs, path::Path, time::Duration};
use zeroize::Zeroizing;

pub struct Hub {
    pub url: String,
    pub(crate) token: Zeroizing<String>,
    source: &'static str,
}
impl Hub {
    pub fn from_home(home: &Path) -> Result<Option<Self>> {
        let (source, token) = if let Ok(t) = env::var("AGENTIO_TOKEN")
            && !t.trim().is_empty()
        {
            ("env", t)
        } else {
            match fs::read_to_string(home.join("token")) {
                Ok(t) if !t.trim().is_empty() => ("file", t),
                Ok(_) => return Ok(None),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        };
        Self::parse(&token, source).map(Some)
    }
    pub fn parse(token: &str, source: &'static str) -> Result<Self> {
        let token = Zeroizing::new(token.trim().to_owned());
        let malformed = || {
            config(
                "Malformed AGENTIO_TOKEN\nSuggestion: Paste the token exactly as the hub showed it",
            )
        };
        let parts = token.split('.').collect::<Vec<_>>();
        let ["agio1", meta, secret] = parts.as_slice() else {
            return Err(malformed());
        };
        let meta: Value = serde_json::from_slice(&B64.decode(meta).map_err(|_| malformed())?)
            .map_err(|_| malformed())?;
        if secret.is_empty() || meta["v"] != 1 || !meta["kid"].is_string() {
            return Err(malformed());
        }
        let url = keys::origin(meta["url"].as_str().ok_or_else(malformed)?)?;
        Ok(Self { url, token, source })
    }
    pub(crate) fn request(&self, method: &str, path: &str, body: Value) -> Result<Value> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build()
            .into();
        let url = format!("{}{path}", self.url);
        let auth = format!("Bearer {}", *self.token);
        let mut res = match method {
            "GET" => agent.get(url).header("Authorization", auth).call(),
            "DELETE" => agent.delete(url).header("Authorization", auth).call(),
            "PATCH" => agent
                .patch(url)
                .header("Authorization", auth)
                .send_json(body),
            "PUT" => agent.put(url).header("Authorization", auth).send_json(body),
            "POST" => agent
                .post(url)
                .header("Authorization", auth)
                .header(
                    "X-Agentio-Command",
                    body["command"].as_str().unwrap_or("unknown"),
                )
                .header("X-Agentio-Host", crate::usage::host())
                .header("X-Agentio-Version", env!("CARGO_PKG_VERSION"))
                .send_empty(),
            _ => return Err(invalid("Invalid hub method")),
        }
        .map_err(|_| {
            Error(
                "NETWORK_ERROR",
                format!("Cannot reach the vault hub at {}", self.url),
            )
        })?;
        let status = res.status().as_u16();
        let answer = res.body_mut().read_json::<Value>().unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            let code = match status {
                401 => "AUTH_FAILED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                429 => "RATE_LIMITED",
                _ => "API_ERROR",
            };
            return Err(Error(
                code,
                answer["error"]
                    .as_str()
                    .unwrap_or("Hub request failed")
                    .into(),
            ));
        }
        Ok(answer)
    }
    pub fn credentials(&self, svc: &str, id: &str, a: &Args) -> Result<Value> {
        self.request(
            "POST",
            &format!("{}/credentials", route(svc, id)),
            json!({"command":a.path.join(" ")}),
        )
    }
    pub fn save(&self, id: &str, creds: &Value, replace: bool, ro: bool) -> Result<()> {
        let mut body = json!({"credentials":creds});
        if replace {
            body["replaceOnly"] = true.into();
        } else {
            body["readOnly"] = ro.into();
        }
        self.request("PUT", &route("secrets", id), body)?;
        Ok(())
    }
    pub fn run(self, home: &Path, cat: &Value, a: &Args) -> Result<()> {
        let path = a.path.iter().map(String::as_str).collect::<Vec<_>>();
        if matches!(path.as_slice(), ["vault", "status"]) {
            let listing = self.request("GET", "/v1/profiles", Value::Null).ok();
            let manage = listing.and_then(|v| v["canManageProfiles"].as_bool());
            if a.has("json") {
                let mut out = json!({"v":1,"event":"vault","mode":"remote","hub":self.url,"tokenSource":self.source});
                if let Some(flag) = manage {
                    out["canManageProfiles"] = flag.into();
                }
                println!("{out}");
            } else {
                println!(
                    "Hub: {}\nToken: {}",
                    self.url,
                    if self.source == "env" {
                        "AGENTIO_TOKEN".into()
                    } else {
                        home.join("token").display().to_string()
                    }
                );
                if let Some(flag) = manage {
                    println!("Can manage profiles: {}", if flag { "yes" } else { "no" });
                }
            }
            return Ok(());
        }
        if matches!(path[0], "vault" | "daemon" | "key" | "usage" | "reauth") {
            return Err(config(format!(
                "This machine uses the vault hub at {}. Manage profiles and keys there.",
                self.url
            )));
        }
        let listing = match self.request("GET", "/v1/profiles", Value::Null) {
            Err(e) if path == ["doctor"] => {
                println!(
                    "✗ Hub                — {}",
                    e.1.replace("\nSuggestion: ", "\n    fix: ")
                );
                std::process::exit(1)
            }
            result => result?,
        };
        let mut data = json!({"config":{"profiles":{}},"credentials":{}});
        for p in listing["profiles"]
            .as_array()
            .ok_or_else(|| config("Invalid profile listing"))?
        {
            let svc = p["service"]
                .as_str()
                .ok_or_else(|| config("Missing service"))?;
            data["config"]["profiles"]
                .as_object_mut()
                .unwrap()
                .entry(svc)
                .or_insert(json!([]))
                .as_array_mut()
                .unwrap()
                .push(p.clone());
        }
        let manage = listing["canManageProfiles"] == true;
        match path.as_slice() {
            ["doctor"] => {
                let n = crate::google::items(&listing, "profiles").len();
                let rights = if manage { ", can manage profiles" } else { "" };
                println!(
                    "✓ Hub                — {}, {n} profile(s) allowed for this token{rights}",
                    self.url
                );
                crate::status::cli_checks(&data["config"]["profiles"]);
                return Ok(());
            }
            ["status"] => return crate::status::remote(&self, home, &data, manage, a, cat),
            ["profile", "list"] => println!(
                "{}",
                vault::profiles(&data, &cat["services"], a.pos.first().map(String::as_str))
                    .ok_or_else(|| invalid("Unknown service"))?
            ),
            [svc, "profile", "list"] => crate::profiles::list(
                svc,
                a,
                crate::google::items(&data["config"]["profiles"], svc),
                |id| Ok(self.credentials(svc, id, a)?["credentials"].clone()),
            )?,
            [svc, "profile", "add"] if manage && cat["external"][svc].is_object() => {
                crate::external::setup(
                    cat,
                    svc,
                    &mut RemoteTarget {
                        hub: &self,
                        data: &mut data,
                    },
                    a,
                )?
            }
            ["profile", "add"] if manage && cat["external"][a.arg(0)?].is_object() => {
                crate::external::setup(
                    cat,
                    a.arg(0)?,
                    &mut RemoteTarget {
                        hub: &self,
                        data: &mut data,
                    },
                    a,
                )?
            }
            [svc, "profile", "add"] if manage => plugins::configure(
                &mut RemoteTarget {
                    hub: &self,
                    data: &mut data,
                },
                a,
                svc,
            )?,
            ["profile", "add"] if manage => plugins::configure(
                &mut RemoteTarget {
                    hub: &self,
                    data: &mut data,
                },
                a,
                a.arg(0)?,
            )?,
            ["profile", "reauth"] if manage => {
                let svc = a.arg(0)?;
                let id = crate::profiles::renewal_name(&data, a)?;
                let path = route(svc, &id);
                let old = self.request(
                    "POST",
                    &format!("{path}/credentials?refresh=false"),
                    json!({"command":"profile reauth"}),
                )?;
                let renewed = if cat["external"][svc].is_object() {
                    crate::external::reauth(
                        cat,
                        svc,
                        &id,
                        &old["credentials"],
                        a.has("no-browser"),
                    )?
                } else {
                    crate::profiles::renew(a, &id, &old["credentials"])?
                };
                if let Some(creds) = renewed {
                    self.request(
                        "PUT",
                        &path,
                        json!({"credentials":creds,"replaceOnly":true}),
                    )?;
                    eprintln!("  Done ({id})");
                }
            }
            ["profile", op @ ("remove" | "rename")] if manage => {
                let svc = a.arg(0)?;
                let id = a.arg(1)?;
                if *op == "rename" {
                    let to = a.arg(2)?;
                    self.request("PATCH", &route(svc, id), json!({"name":to}))?;
                    println!("Renamed profile \"{id}\" to \"{to}\"");
                } else {
                    self.request("DELETE", &route(svc, id), Value::Null)?;
                    println!("Removed profile \"{id}\"");
                }
            }
            ["profile", _] | [_, "profile", _] if !manage => {
                return Err(Error(
                    "PERMISSION_DENIED",
                    "Managing profiles is not permitted".into(),
                ));
            }
            [svc, "profile", op @ ("rename" | "remove")] if manage => {
                let id = a
                    .get("profile")
                    .ok_or_else(|| invalid("Missing --profile"))?;
                if *op == "rename" {
                    let to = a.get("to").ok_or_else(|| invalid("Missing --to"))?;
                    self.request("PATCH", &route(svc, id), json!({"name":to}))?;
                    println!("Renamed profile \"{id}\" to \"{to}\"");
                } else {
                    self.request("DELETE", &route(svc, id), Value::Null)?;
                    println!("Removed profile \"{id}\"");
                }
            }
            [svc, ..] if cat["external"][svc].is_object() => {
                let entry = crate::profiles::resolve(&data, svc, a)?;
                let profile = vault::name(entry).ok_or_else(|| config("Malformed profile"))?;
                let answer = self.credentials(svc, profile, a)?;
                return crate::external::execute(
                    cat,
                    a,
                    profile,
                    answer["credentials"].clone(),
                    entry["readOnly"] == true || answer["readOnly"] != false,
                );
            }
            _ => return plugins::dispatch(plugins::Backend::Remote(self, data), a),
        }
        Ok(())
    }
}
fn route(svc: &str, id: &str) -> String {
    format!(
        "/v1/profiles/{}/{}",
        utf8_percent_encode(svc, NON_ALPHANUMERIC),
        utf8_percent_encode(id, NON_ALPHANUMERIC)
    )
}

struct RemoteTarget<'a> {
    hub: &'a Hub,
    data: &'a mut Value,
}
impl crate::profiles::Target for RemoteTarget<'_> {
    fn data_mut(&mut self) -> &mut Value {
        self.data
    }
    fn persist(&mut self, svc: &str, id: &str, ro: bool) -> Result<()> {
        self.hub.request(
            "PUT",
            &route(svc, id),
            json!({"credentials":self.data["credentials"][svc][id],"readOnly":ro}),
        )?;
        Ok(())
    }
}
