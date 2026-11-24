use std::net::{IpAddr, SocketAddr};
use std::sync::LazyLock;

use regex::Regex;
use reqwest::{
    Client, Url,
    dns::{Addrs, Name, Resolve, Resolving},
};
use serde_json::json;
use tool_runtime::native_tools::{
    MAX_INPUT_IMAGE_BYTES, NativeArtifact, NativeInvocation, NativeReply, image_mime,
};

use super::http;

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || a == 0
                || a >= 224
                || a == 100 && (64..=127).contains(&b)
                || a == 192 && (b == 0 && (c == 0 || c == 2) || b == 88 && c == 99)
                || a == 198 && (b == 18 || b == 19 || b == 51 && c == 100)
                || a == 203 && b == 0 && c == 113)
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            // Global unicast only; exclude special-use and documentation blocks.
            a & 0xe000 == 0x2000
                && !(a == 0x2001 && (b <= 0x1ff || b == 0xdb8))
                && a != 0x2002
                && a != 0x3fff
        }
    }
}

pub(super) fn public_url(raw: &str, fetch: bool) -> Option<Url> {
    if raw.len() > 2048 || raw.chars().any(char::is_control) {
        return None;
    }
    let mut url = Url::parse(raw).ok()?;
    if (url.scheme() != "https" && (fetch || url.scheme() != "http"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.trim_end_matches('.');
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        if !public_ip(ip) {
            return None;
        }
    } else if !host.contains('.')
        || ["localhost", "local", "internal", "home.arpa", "onion"]
            .iter()
            .any(|suffix| {
                host == *suffix
                    || host
                        .strip_suffix(suffix)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            })
    {
        return None;
    }
    if fetch {
        url.set_fragment(None);
    }
    Some(url)
}

/// The HTTP client connects to these checked addresses directly. A
/// separate preflight lookup followed by normal resolution would leave
/// a DNS rebinding window.
pub(super) struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|addr| public_ip(addr.ip()))
                .take(16)
                .collect();
            if addresses.is_empty() {
                return Err(std::io::Error::other("no publicly routable address").into());
            }
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

pub(super) fn prepare(client: &Client, url: &str) -> Result<Box<dyn NativeInvocation>, String> {
    let url = public_url(url, true).ok_or_else(|| {
        "web.fetch needs a public HTTPS URL on the default port without embedded credentials"
            .to_string()
    })?;
    let builder = client.get(url.clone()).header(
        reqwest::header::ACCEPT,
        "text/html, text/plain, text/markdown",
    );
    http::prepare(
        client,
        builder,
        1024 * 1024,
        http::ResponseEffect::PublicRead,
        move |body| {
            let content_type = body
                .headers
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if !matches!(
                content_type.as_str(),
                "text/html" | "text/plain" | "text/markdown" | "application/xhtml+xml"
            ) {
                return Err(http::rejected(
                    "Page did not return a supported text media type",
                ));
            }
            let text = String::from_utf8_lossy(&body.bytes);
            let lossy = matches!(text, std::borrow::Cow::Owned(_));
            let html = matches!(content_type.as_str(), "text/html" | "application/xhtml+xml");
            let body_text = if html {
                html_preview(&text)
            } else {
                text.into_owned()
            };
            let excerpt = http::clip(&body_text, 4800);
            let excerpt_truncated = body_text.chars().count() > 4800;
            Ok(NativeReply {
                summary: "Public web page retrieved",
                evidence: json!({
                    "source_url":url.as_str(), "source_content_type":content_type,
                    "excerpt":excerpt,"excerpt_truncated":excerpt_truncated,
                    "html_projection":html,"lossy_utf8":lossy,
                    "coverage":"one response body; no scripts executed, links followed or assets fetched"
                }),
                // Seal raw response bytes as data. Do not advertise raw HTML as
                // something clients should render or execute.
                artifact: Some(NativeArtifact {
                    extension: "txt",
                    mime: "text/plain",
                    bytes: body.bytes,
                }),
            })
        },
    )
}

pub(super) fn prepare_image(
    client: &Client,
    url: &str,
) -> Result<Box<dyn NativeInvocation>, String> {
    let url = public_url(url, true).ok_or_else(|| {
        "image.fetch needs a public HTTPS URL on the default port without embedded credentials"
            .to_string()
    })?;
    let builder = client
        .get(url.clone())
        .header(reqwest::header::ACCEPT, "image/png, image/jpeg, image/webp");
    http::prepare(
        client,
        builder,
        MAX_INPUT_IMAGE_BYTES,
        http::ResponseEffect::PublicRead,
        move |body| {
            let (mime, extension) = match image_mime(&body.bytes) {
                Some("image/png") => ("image/png", "png"),
                Some("image/jpeg") => ("image/jpeg", "jpg"),
                Some("image/webp") => ("image/webp", "webp"),
                _ => {
                    return Err(http::rejected(
                        "Public URL did not return PNG, JPEG or WebP bytes",
                    ));
                }
            };
            Ok(NativeReply {
                summary: "Public image retrieved",
                evidence: json!({"source_url":url.as_str(),"media_type":mime,"bytes":body.bytes.len()}),
                artifact: Some(NativeArtifact {
                    mime,
                    extension,
                    bytes: body.bytes,
                }),
            })
        },
    )
}

// A bounded preview for the model, not an HTML sanitizer. The full source
// is retained separately and every preview remains quoted untrusted data.
fn html_preview(html: &str) -> String {
    static OMIT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)<!--.*?-->|<script\b[^>]*>.*?</script\s*>|<style\b[^>]*>.*?</style\s*>|<head\b[^>]*>.*?</head\s*>")
            .expect("static HTML preview pattern")
    });
    static TAG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").expect("static tag pattern"));
    let omitted = OMIT.replace_all(html, " ");
    let words = TAG.replace_all(&omitted, " ");
    let mut preview = words.split_whitespace().collect::<Vec<_>>().join(" ");
    for (entity, decoded) in [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ] {
        preview = preview.replace(entity, decoded);
    }
    preview
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_rejects_non_public_literals_and_unapproved_transports() {
        for raw in [
            "http://example.com",
            "https://user@example.com",
            "https://example.com:8443",
            "https://127.1/",
            "https://0x7f000001/",
            "https://100.64.1.2/",
            "https://[::ffff:127.0.0.1]/",
            "https://[2001:db8::1]/",
            "https://169.254.169.254",
            "https://api.internal",
            "https://printer",
        ] {
            assert!(public_url(raw, true).is_none(), "{raw}");
        }
        assert!(
            public_url("https://docs.example.org/source#part", true)
                .unwrap()
                .fragment()
                .is_none()
        );
        assert!(!public_ip("10.0.0.1".parse().unwrap()));
        assert!(public_ip("2606:4700::1".parse().unwrap()));
    }
}
