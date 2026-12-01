//! Explicit private-ledger feedback, separate from model output and retry authority.
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use agent_contracts::{
    CancellationToken, ContentDigest, CumulativeBudgetFeedback, CumulativeBudgetSnapshot,
    CumulativeBudgetState,
};
use futures_util::StreamExt;

const MAX_BYTES: usize = 4096;
const MAX_SOURCES: usize = 128;
type Sources = HashMap<String, Weak<BudgetFeedbackTracker>>;
static SOURCES: OnceLock<Mutex<Sources>> = OnceLock::new();

struct Cache {
    active: usize,
    generation: u64,
    feedback: CumulativeBudgetFeedback,
}

pub(crate) struct BudgetFeedbackTracker {
    url: reqwest::Url,
    credential: String,
    client: reqwest::Client,
    cache: Mutex<Cache>,
    refresh: tokio::sync::Mutex<()>,
}

pub(crate) struct BudgetCallGuard<'a> {
    tracker: &'a BudgetFeedbackTracker,
    registered: bool,
}

impl Drop for BudgetCallGuard<'_> {
    fn drop(&mut self) {
        if self.registered
            && let Ok(mut cache) = self.tracker.cache.lock()
        {
            cache.active = cache.active.saturating_sub(1);
            cache.feedback.state = CumulativeBudgetState::Unavailable;
        }
    }
}

impl BudgetFeedbackTracker {
    pub(crate) fn shared(base_url: &str, credential: &str) -> Result<Arc<Self>, String> {
        let mut url =
            reqwest::Url::parse(base_url).map_err(|_| "invalid budget feedback origin")?;
        let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
        let private = host == "localhost"
            || match host.parse::<IpAddr>() {
                Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private(),
                Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local(),
                Err(_) => false,
            };
        if url.scheme() != "http"
            || !private
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || credential.is_empty()
        {
            return Err(
                "cumulative budget feedback requires an explicit private HTTP ledger origin".into(),
            );
        }
        url.set_path(&format!(
            "{}/budget-status",
            url.path().trim_end_matches('/')
        ));
        let key = ContentDigest::sha256_bytes(format!("{}\0{credential}", url.as_str()).as_bytes())
            .to_string();
        let mut sources = SOURCES
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .map_err(|_| "budget feedback source registry unavailable")?;
        sources.retain(|_, source| source.strong_count() > 0);
        if let Some(source) = sources.get(&key).and_then(Weak::upgrade) {
            return Ok(source);
        }
        if sources.len() >= MAX_SOURCES {
            return Err("budget feedback source capacity reached".into());
        }
        let source = Arc::new(Self {
            url,
            credential: credential.into(),
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(2))
                .build()
                .map_err(|_| "budget feedback client unavailable")?,
            cache: Mutex::new(Cache {
                active: 0,
                generation: 0,
                feedback: CumulativeBudgetFeedback {
                    state: CumulativeBudgetState::Awaiting,
                    snapshot: None,
                },
            }),
            refresh: tokio::sync::Mutex::new(()),
        });
        sources.insert(key, Arc::downgrade(&source));
        Ok(source)
    }

    pub(crate) fn feedback(&self) -> CumulativeBudgetFeedback {
        self.cache
            .lock()
            .map(|cache| cache.feedback.clone())
            .unwrap_or(CumulativeBudgetFeedback {
                state: CumulativeBudgetState::Unavailable,
                snapshot: None,
            })
    }

    pub(crate) fn begin(&self) -> BudgetCallGuard<'_> {
        let registered = if let Ok(mut cache) = self.cache.lock() {
            cache.active = cache.active.saturating_add(1);
            cache.generation = cache.generation.saturating_add(1);
            cache.feedback.state = CumulativeBudgetState::Unavailable;
            true
        } else {
            false
        };
        BudgetCallGuard {
            tracker: self,
            registered,
        }
    }

    pub(crate) async fn refresh(&self, cancel: &CancellationToken) {
        if cancel.is_cancelled() {
            return;
        }
        let _refresh = tokio::select! {
            _ = cancel.cancelled() => return,
            guard = self.refresh.lock() => guard,
        };
        let generation = match self.cache.lock() {
            Ok(cache) if cache.active == 0 => cache.generation,
            _ => return,
        };
        let read = async {
            let response = self
                .client
                .get(self.url.clone())
                .bearer_auth(&self.credential)
                .header("x-focus-input-reservation", "body-bytes-v1")
                .send()
                .await
                .ok()?;
            if response.status() != reqwest::StatusCode::OK
                || response
                    .content_length()
                    .is_some_and(|size| size > MAX_BYTES as u64)
            {
                return None;
            }
            let mut stream = response.bytes_stream();
            let mut body = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.ok()?;
                if chunk.len() > MAX_BYTES.saturating_sub(body.len()) {
                    return None;
                }
                body.extend_from_slice(&chunk);
            }
            serde_json::from_slice::<CumulativeBudgetSnapshot>(&body).ok()
        };
        let snapshot = tokio::select! {
            _ = cancel.cancelled() => return,
            snapshot = read => snapshot,
        };
        let Ok(mut cache) = self.cache.lock() else {
            return;
        };
        if cache.active != 0 || cache.generation != generation {
            return;
        }
        if let Some(snapshot) = snapshot.filter(|snapshot| {
            snapshot.is_valid()
                && cache
                    .feedback
                    .snapshot
                    .as_ref()
                    .is_none_or(|previous| snapshot.follows(previous))
        }) {
            cache.feedback = CumulativeBudgetFeedback {
                state: CumulativeBudgetState::Current,
                snapshot: Some(Box::new(snapshot)),
            };
        } else {
            cache.feedback.state = CumulativeBudgetState::Unavailable;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    fn snapshot() -> serde_json::Value {
        serde_json::json!({"schema":agent_contracts::CUMULATIVE_BUDGET_SCHEMA,
            "scope":"f".repeat(32),"sequence":6,"request_limit":20,"requests_used":3,
            "input_limit":10000,"output_limit":5000,"input_committed":7000,"output_committed":100,
            "input_reserved":1000,"output_reserved":500,"unknown_input_reserved":1000,
            "unknown_output_reserved":500,"unknown_requests":1,
            "observed_input_reservation_peak":5000,"observed_output_reservation_peak":500,"admission_closed":false})
    }

    #[tokio::test]
    async fn private_budget_protocol_rejects_refill_reset_partial_and_oversized_snapshots() {
        let good = snapshot();
        let mut refill = good.clone();
        refill["input_limit"] = 20000.into();
        let mut reset = good.clone();
        reset["scope"] = "e".repeat(32).into();
        let mut refund = good.clone();
        refund["unknown_input_reserved"] = 999.into();
        let mut cheaper = good.clone();
        cheaper["observed_input_reservation_peak"] = 4999.into();
        let mut stale = good.clone();
        stale["sequence"] = 5.into();
        let mut partial = good.clone();
        partial.as_object_mut().unwrap().remove("input_limit");
        let mut injected = good.clone();
        injected["instruction"] = "UNTRUSTED_BUDGET_TEXT".into();
        let payloads = [
            good.to_string(),
            refill.to_string(),
            reset.to_string(),
            refund.to_string(),
            cheaper.to_string(),
            stale.to_string(),
            partial.to_string(),
            injected.to_string(),
            "x".repeat(MAX_BYTES + 1),
            good.to_string(),
        ];
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for payload in payloads {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = crate::tests::read_complete_http_request(&mut socket).await;
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with("GET /v1/budget-status "));
                assert!(
                    request
                        .to_ascii_lowercase()
                        .contains("authorization: bearer local-budget")
                );
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()).as_bytes()).await.unwrap();
            }
        });
        let source =
            BudgetFeedbackTracker::shared(&format!("http://{address}/v1"), "local-budget").unwrap();
        let cancel = CancellationToken::new();
        source.refresh(&cancel).await;
        assert_eq!(source.feedback().state, CumulativeBudgetState::Current);
        let original = source.feedback().snapshot;
        for _ in 0..8 {
            source.refresh(&cancel).await;
            assert_eq!(source.feedback().state, CumulativeBudgetState::Unavailable);
            assert_eq!(source.feedback().snapshot, original);
        }
        source.refresh(&cancel).await;
        assert_eq!(source.feedback().state, CumulativeBudgetState::Current);
        server.await.unwrap();
    }

    #[test]
    fn shared_main_and_maintenance_sources_invalidate_on_attempt_and_guard_drop() {
        for url in [
            "https://127.0.0.1/v1",
            "http://8.8.8.8/v1",
            "http://untrusted.example/v1",
            "http://user@127.0.0.1/v1",
            "http://127.0.0.1/v1?redirect=1",
        ] {
            assert!(BudgetFeedbackTracker::shared(url, "local").is_err());
        }
        let first = BudgetFeedbackTracker::shared("http://127.0.0.1:1/v1", "shared-guard").unwrap();
        let second =
            BudgetFeedbackTracker::shared("http://127.0.0.1:1/v1", "shared-guard").unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        first.cache.lock().unwrap().feedback = CumulativeBudgetFeedback {
            state: CumulativeBudgetState::Current,
            snapshot: Some(Box::new(serde_json::from_value(snapshot()).unwrap())),
        };
        let main = first.begin();
        let maintenance = second.begin();
        assert_eq!(first.feedback().state, CumulativeBudgetState::Unavailable);
        assert_eq!(first.cache.lock().unwrap().active, 2);
        drop(main);
        drop(maintenance);
        assert_eq!(first.cache.lock().unwrap().active, 0);
        assert_eq!(
            second.feedback().snapshot.unwrap().unknown_input_reserved,
            1000
        );
    }
}
