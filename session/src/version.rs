//! Refresh the Web build before every dial, including reconnects. The SDK's
//! native default caches successful lookups for a day and treats failure as
//! fatal. Bun instead keeps the last usable version and proceeds.
use super::*;
use std::sync::{OnceLock, Weak};
use std::time::Duration;
use whatsapp_rust::ConnectAdmission;
use whatsapp_rust::version::{WA_WEB_VERSION, fetch_latest_app_version, resolve_and_update_version};

const TIMEOUT: Duration = Duration::from_secs(5);

async fn refresh(client: Arc<Client>, first: bool) {
    let manager = client.persistence_manager();
    let http = client.http_client().clone();
    drop(client);
    let version = match tokio::time::timeout(TIMEOUT, fetch_latest_app_version(&http)).await {
        Ok(Ok(version)) => version,
        _ => {
            eprintln!("WhatsApp Web version_fetch_failed");
            if first {
                WA_WEB_VERSION
            } else {
                let device = manager.get_device_snapshot();
                (
                    device.app_version_primary,
                    device.app_version_secondary,
                    device.app_version_tertiary,
                )
            }
        }
    };
    // Mark even the fallback as current for this handshake so the SDK
    // doesn't issue another, potentially fatal request in connect().
    let _ = resolve_and_update_version(&manager, &http, Some(version)).await;
}

#[derive(Default)]
struct Lookup {
    initialized: bool,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for Lookup {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

pub(super) struct Admission {
    retry: connection::Admission,
    client: OnceLock<Weak<Client>>,
    lookup: Mutex<Lookup>,
}

impl Admission {
    pub fn new(state: State) -> Self {
        Self {
            retry: connection::Admission(state),
            client: OnceLock::new(),
            lookup: Mutex::default(),
        }
    }

    pub fn attach(&self, client: &Arc<Client>) {
        // The client owns this policy. Don't keep it alive after shutdown.
        assert!(self.client.set(Arc::downgrade(client)).is_ok());
    }
}

impl ConnectAdmission for Admission {
    fn delay(&self) -> Duration {
        // A pause may have abandoned a previous reservation.
        if let Some(task) = self.lookup.lock().unwrap().task.take() {
            task.abort();
        }
        self.retry.delay()
    }

    fn recheck(&self) -> Duration {
        let delay = self.retry.recheck();
        if !delay.is_zero() {
            return delay;
        }
        // The SDK calls recheck even after a zero delay. Its synchronous
        // callbacks must return promptly and must not perform network I/O.
        let mut lookup = self.lookup.lock().unwrap();
        if let Some(task) = lookup.task.as_ref() {
            if task.is_finished() {
                lookup.initialized = true;
                return Duration::ZERO;
            }
        } else if let Some(client) = self.client.get().and_then(Weak::upgrade) {
            lookup.task = Some(tokio::spawn(refresh(client, !lookup.initialized)));
        } else {
            return Duration::ZERO;
        }
        Duration::from_millis(25)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use whatsapp_rust::http::{HttpClient, HttpError, HttpRequest, HttpResponse};

    #[derive(Debug, Default)]
    struct Source(AtomicUsize);

    #[async_trait::async_trait]
    impl HttpClient for Source {
        async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
            assert_eq!(request.url, "https://web.whatsapp.com/sw.js");
            Ok(match self.0.fetch_add(1, Ordering::SeqCst) {
                0 => HttpResponse::new(503, vec![]),
                1 => HttpResponse::new(200, br#"self.__swData=JSON.parse(/*BTDS*/"{\"dynamic_data\":{\"SiteData\":{\"client_revision\":1026131876}}}");"#.to_vec()),
                2 => HttpResponse::new(200, b"unrecognized".to_vec()),
                3 => std::future::pending().await,
                4 => HttpResponse::new(200, br#"self.__swData=JSON.parse(/*BTDS*/"{\"dynamic_data\":{\"SiteData\":{\"client_revision\":1026131899}}}");"#.to_vec()),
                _ => panic!("unexpected second version lookup in connect"),
            })
        }
    }

    #[tokio::test]
    async fn refreshes_before_each_dial_and_survives_failed_lookups() -> Result<(), Failure> {
        let path = history_tests::FixtureDb::new("web-version");
        let db = SqliteDatabase::open(path.path(), SqliteDatabaseConfig::default()).await?;
        let source = Arc::new(Source::default());
        let admission = Arc::new(Admission::new(State::default()));
        let bot = Bot::builder()
            .with_backend(db.store(1))
            .with_http_client_arc(source.clone())
            .with_connect_admission_arc(admission.clone())
            .build()
            .await?;
        let client = bot.client();
        admission.attach(&client);
        let manager = client.persistence_manager();
        let live = (2, 3000, 1026131876);
        // A previous worker's cached revision must not override a fresh
        // session's default, even if it is less than a day old.
        resolve_and_update_version(&manager, client.http_client(), Some((2, 3000, 100))).await?;
        let expected_versions = [WA_WEB_VERSION, live, live, live, (2, 3000, 1026131899)];
        for (i, expected) in expected_versions.into_iter().enumerate() {
            assert!(admission.delay().is_zero());
            let start = tokio::time::Instant::now();
            tokio::time::timeout(TIMEOUT + Duration::from_secs(2), async {
                loop {
                    let delay = admission.recheck();
                    if delay.is_zero() {
                        break;
                    }
                    tokio::time::sleep(delay).await;
                }
            })
            .await?;
            if i == 3 {
                assert!(start.elapsed() >= TIMEOUT);
            }
            // Run the same cache resolution the handshake will use.
            resolve_and_update_version(&manager, client.http_client(), None).await?;
            assert_eq!(source.0.load(Ordering::SeqCst), i + 1);
            let d = manager.get_device_snapshot();
            assert_eq!(
                (d.app_version_primary, d.app_version_secondary, d.app_version_tertiary),
                expected
            );
        }
        assert!(client.shutdown().await.is_clean());
        Ok(())
    }
}
