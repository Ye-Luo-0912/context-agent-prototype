//! Trusted relay quota waits keep the same Runtime and its children alive.
//! Polling is read-only metadata; only a durable exact-body retry grant may
//! return a retryable transport error to the existing bounded retry wrapper.

use std::{
    net::IpAddr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use agent_contracts::{AgentError, AgentResult, CancellationToken, RetryAfterMillis};
use reqwest::header::HeaderMap;
use serde_json::Value;

const PROTOCOL: &str = "buffered_function_quota_v1";
const MAX_WAIT_MS: u64 = 8 * 60 * 60 * 1_000;

pub(crate) struct QuotaWait {
    url: String,
    nonce: String,
    deadline_ms: u64,
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

fn one_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

pub(crate) fn descriptor(
    status: u16,
    headers: &HeaderMap,
    actual_url: &str,
    expected_url: &str,
    enabled: bool,
    now: u64,
) -> Option<QuotaWait> {
    if !enabled
        || status != 423
        || actual_url != expected_url
        || one_header(headers, "x-relay-quota-wait")? != PROTOCOL
    {
        return None;
    }
    let mut url = reqwest::Url::parse(expected_url).ok()?;
    // Containerized Native uses the pinned Docker host bridge address,
    // whereas local callers use loopback. Never resolve arbitrary DNS or
    // accept a public origin for this host-only control protocol.
    let host = url.host_str()?.trim_matches(['[', ']']);
    let private_host = host == "localhost"
        || match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private(),
            Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local(),
            Err(_) => false,
        };
    if url.scheme() != "http"
        || !private_host
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().strip_suffix("/responses")?.to_owned() + "/quota-status";
    let nonce = one_header(headers, "x-relay-quota-token")?;
    if nonce.len() != 64 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let deadline_ms = one_header(headers, "x-relay-quota-deadline-ms")?
        .parse::<u64>()
        .ok()?;
    if deadline_ms <= now || deadline_ms.saturating_sub(now) > MAX_WAIT_MS {
        return None;
    }
    url.set_path(&path);
    url.set_query(Some(&format!("token={nonce}")));
    Some(QuotaWait {
        url: url.to_string(),
        nonce: nonce.to_owned(),
        deadline_ms,
    })
}

fn failure(message: &'static str) -> AgentError {
    AgentError::Transport {
        retryable: false,
        message: message.into(),
    }
}

pub(crate) async fn wait(
    descriptor: QuotaWait,
    credential: &str,
    cancel: &CancellationToken,
) -> AgentResult<Option<RetryAfterMillis>> {
    let remaining = descriptor.deadline_ms.saturating_sub(now_ms());
    if remaining == 0 || remaining > MAX_WAIT_MS {
        return Err(failure("relay quota wait reached its original deadline"));
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(remaining);
    // This endpoint is derived from the configured loopback origin. Do not
    // follow redirects or inherit a proxy when sending its local credential.
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| failure("quota metadata client unavailable"))?;
    loop {
        let read = async {
            let response = client
                .get(&descriptor.url)
                .bearer_auth(credential)
                .send()
                .await
                .map_err(|_| failure("relay quota metadata unavailable"))?;
            if response.status().as_u16() != 200 || response.url().as_str() != descriptor.url {
                return Err(failure("relay quota metadata endpoint changed"));
            }
            let body = super::bounded_error_body(response, Duration::from_secs(10), cancel).await?;
            serde_json::from_str::<Value>(&body)
                .map_err(|_| failure("invalid relay quota metadata"))
        };
        let value = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => return Err(failure("relay quota wait reached its original deadline")),
            value = read => value?,
        };
        if value.get("schema").and_then(Value::as_str) != Some(PROTOCOL)
            || value.get("token").and_then(Value::as_str) != Some(descriptor.nonce.as_str())
            || value.get("deadline_ms").and_then(Value::as_u64) != Some(descriptor.deadline_ms)
        {
            return Err(failure("relay quota metadata identity differs"));
        }
        match value.get("phase").and_then(Value::as_str) {
            Some("ready")
                if value.get("retry_authorized").and_then(Value::as_bool) == Some(true) =>
            {
                let delay = value
                    .get("retry_after_seconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .min(60);
                return Ok(Some(RetryAfterMillis::new_saturating(delay * 1_000)));
            }
            Some("waiting") => {}
            _ => {
                return Err(failure(
                    "relay quota suspension stopped without a retry grant",
                ));
            }
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => return Err(failure("relay quota wait reached its original deadline")),
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn headers(deadline: u64) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-relay-quota-wait", HeaderValue::from_static(PROTOCOL));
        headers.insert(
            "x-relay-quota-token",
            HeaderValue::from_str(&"a".repeat(64)).unwrap(),
        );
        headers.insert(
            "x-relay-quota-deadline-ms",
            HeaderValue::from_str(&deadline.to_string()).unwrap(),
        );
        headers
    }

    #[test]
    fn quota_signal_is_opt_in_endpoint_bound_and_bounded() {
        let url = "http://127.0.0.1:9999/v1/responses";
        let now = now_ms();
        assert!(descriptor(423, &headers(now + 1000), url, url, true, now).is_some());
        assert!(descriptor(423, &headers(now + 1000), url, url, false, now).is_none());
        assert!(descriptor(429, &headers(now + 1000), url, url, true, now).is_none());
        assert!(descriptor(423, &headers(now), url, url, true, now).is_none());
        assert!(descriptor(423, &headers(now + MAX_WAIT_MS + 1), url, url, true, now).is_none());
        assert!(
            descriptor(
                423,
                &headers(now + 1000),
                "http://other/v1/responses",
                url,
                true,
                now
            )
            .is_none()
        );
        let remote = "https://example.com/v1/responses";
        assert!(descriptor(423, &headers(now + 1000), remote, remote, true, now).is_none());
        let bridge = "http://172.17.0.1:9999/v1/responses";
        assert!(descriptor(423, &headers(now + 1000), bridge, bridge, true, now).is_some());
        let public = "http://203.0.113.1/v1/responses";
        assert!(descriptor(423, &headers(now + 1000), public, public, true, now).is_none());
        let mut duplicate = headers(now + 1000);
        duplicate.append(
            "x-relay-quota-token",
            HeaderValue::from_str(&"b".repeat(64)).unwrap(),
        );
        assert!(descriptor(423, &duplicate, url, url, true, now).is_none());
    }

    #[tokio::test]
    async fn cancellation_interrupts_a_quota_metadata_wait() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (seen, received) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 4096];
            let received = socket.read(&mut bytes).await.unwrap();
            assert!(received > 0);
            let _ = seen.send(());
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let url = format!("http://{addr}/v1/responses");
        let spec = descriptor(423, &headers(now_ms() + 10000), &url, &url, true, now_ms()).unwrap();
        let token = CancellationToken::new();
        let mut waiting = Box::pin(wait(spec, "fixture-local-only", &token));
        tokio::select! { value=&mut waiting => panic!("unexpected finish: {value:?}"), _=received=>{} }
        token.cancel();
        let error = tokio::time::timeout(Duration::from_millis(250), waiting)
            .await
            .unwrap()
            .unwrap_err();
        assert!(matches!(error, AgentError::Cancelled));
        server.abort();
    }

    #[tokio::test]
    async fn quota_wait_only_releases_for_matching_ready_metadata() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let until = now_ms() + 30000;
        let server = tokio::spawn(async move {
            for phase in ["waiting", "ready"] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let mut block = [0; 1024];
                    let n = socket.read(&mut block).await.unwrap();
                    assert!(n > 0 && request.len() + n <= 8192);
                    request.extend_from_slice(&block[..n]);
                }
                assert!(request.starts_with(b"GET /v1/quota-status?token="));
                let body = serde_json::json!({"schema":PROTOCOL,"token":"a".repeat(64),
                    "deadline_ms":until,"phase":phase,"retry_authorized":phase=="ready","retry_after_seconds":2}).to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let url = format!("http://{addr}/v1/responses");
        let spec = descriptor(423, &headers(until), &url, &url, true, now_ms()).unwrap();
        let delay = wait(spec, "fixture-local-only", &CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(delay.get(), 2000);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn quota_metadata_does_not_follow_redirects() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 4096];
            let received = socket.read(&mut bytes).await.unwrap();
            assert!(received > 0);
            socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/stolen\r\nContent-Length: 0\r\n\r\n").await.unwrap();
        });
        let url = format!("http://{addr}/v1/responses");
        let spec = descriptor(423, &headers(now_ms() + 10000), &url, &url, true, now_ms()).unwrap();
        let error = wait(spec, "fixture-local-only", &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AgentError::Transport {
                retryable: false,
                ..
            }
        ));
        server.await.unwrap();
    }
}
