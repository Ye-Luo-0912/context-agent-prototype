use std::time::Duration;

use async_trait::async_trait;
use reqwest::{Client, ClientBuilder, Request, RequestBuilder, Url, header::HeaderMap};
use tool_runtime::native_tools::{NativeFailure, NativeInvocation, NativeReply};

pub(super) fn client(timeout: Duration) -> ClientBuilder {
    Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(8).min(timeout))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .user_agent("context-agent-native-tools/1")
}

pub(super) fn is_loopback(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

pub(super) fn service_url(raw: &str) -> anyhow::Result<Url> {
    let mut url =
        Url::parse(raw).map_err(|_| anyhow::anyhow!("invalid native service base URL"))?;
    anyhow::ensure!(
        url.host().is_some()
            && (url.scheme() == "https" || url.scheme() == "http" && is_loopback(&url))
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "native service base URL must be HTTPS or loopback HTTP, without credentials, query or fragment"
    );
    if !url.path().ends_with('/') {
        url.path_segments_mut().expect("HTTP base URL").push("");
    }
    Ok(url)
}

pub(super) fn endpoint(base: &Url, path: &str) -> Url {
    base.join(path).expect("relative static service route")
}

pub(super) struct Body {
    pub(super) bytes: Vec<u8>,
    pub(super) headers: HeaderMap,
}

impl Body {
    pub(super) fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, NativeFailure> {
        serde_json::from_slice(&self.bytes)
            .map_err(|_| rejected("Provider returned an unexpected JSON response"))
    }
}

pub(super) fn rejected(message: impl Into<String>) -> NativeFailure {
    NativeFailure::Rejected(message.into())
}

pub(super) fn clip(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(*c, '\n' | '\t'))
        .take(limit)
        .collect()
}

type Decode = Box<dyn FnOnce(Body) -> Result<NativeReply, NativeFailure> + Send>;

#[derive(Clone, Copy)]
pub(super) enum ResponseEffect {
    MeteredService,
    PublicRead,
}

struct Invocation {
    client: Client,
    request: Request,
    max_bytes: usize,
    effect: ResponseEffect,
    decode: Decode,
}

pub(super) fn prepare(
    client: &Client,
    builder: RequestBuilder,
    max_bytes: usize,
    effect: ResponseEffect,
    decode: impl FnOnce(Body) -> Result<NativeReply, NativeFailure> + Send + 'static,
) -> Result<Box<dyn NativeInvocation>, String> {
    let request = builder
        .build()
        .map_err(|_| "could not construct native service request".to_string())?;
    Ok(Box::new(Invocation {
        client: client.clone(),
        request,
        max_bytes,
        effect,
        decode: Box::new(decode),
    }))
}

#[async_trait]
impl NativeInvocation for Invocation {
    async fn dispatch(self: Box<Self>) -> Result<NativeReply, NativeFailure> {
        let Self {
            client,
            request,
            max_bytes,
            effect,
            decode,
        } = *self;
        let mut response = client.execute(request).await.map_err(|error| {
            if error.is_connect() {
                rejected("Could not establish a connection to the service")
            } else {
                NativeFailure::Unconfirmed("HTTP exchange did not return a response")
            }
        })?;
        let status = response.status();
        if status.is_server_error() && matches!(effect, ResponseEffect::MeteredService) {
            return Err(NativeFailure::Unconfirmed("server returned a 5xx error"));
        }
        if !status.is_success() {
            let suffix = if status.is_redirection() {
                " (redirect not followed)"
            } else {
                ""
            };
            return Err(rejected(format!(
                "Service returned HTTP {}{suffix}",
                status.as_u16()
            )));
        }
        if response
            .content_length()
            .is_some_and(|n| n > max_bytes as u64)
        {
            return Err(rejected("Response exceeds the configured byte limit"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| match effect {
            ResponseEffect::MeteredService => {
                NativeFailure::Unconfirmed("successful response body was not fully received")
            }
            ResponseEffect::PublicRead => {
                rejected("Public page response body was not fully received")
            }
        })? {
            if chunk.len() > max_bytes.saturating_sub(bytes.len()) {
                return Err(rejected("Response exceeds the configured byte limit"));
            }
            bytes.extend_from_slice(&chunk);
        }
        decode(Body {
            bytes,
            headers: response.headers().clone(),
        })
    }
}
