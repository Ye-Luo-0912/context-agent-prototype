use reqwest::{Client, Url, header::HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};
use tool_runtime::native_tools::{NativeFailure, NativeInvocation, NativeReply, SearchRequest};

use super::{OpenAiEndpoint, fetch::public_url, http};

pub(super) struct BraveSearch {
    pub(super) base: Url,
    pub(super) key: HeaderValue,
}

#[derive(Deserialize)]
struct BraveResponse {
    query: Option<BraveQuery>,
    web: Option<BraveWeb>,
    results: Option<Vec<BraveHit>>,
}

#[derive(Deserialize)]
struct BraveQuery {
    more_results_available: Option<bool>,
}

#[derive(Deserialize)]
struct BraveWeb {
    results: Vec<BraveHit>,
}

#[derive(Deserialize)]
struct BraveHit {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    thumbnail: Option<BraveThumbnail>,
    properties: Option<BraveImage>,
}

#[derive(Deserialize)]
struct BraveThumbnail {
    src: String,
}

#[derive(Deserialize)]
struct BraveImage {
    url: String,
}

fn checked_site(site: Option<String>) -> Result<Option<String>, String> {
    let Some(site) = site else {
        return Ok(None);
    };
    let site = site.to_ascii_lowercase();
    if !site.contains('.')
        || !site.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        || public_url(&format!("https://{site}/"), true).is_none()
    {
        return Err("site must be a public domain without a scheme, port or path".into());
    }
    Ok(Some(site))
}

fn within_site(url: &Url, site: Option<&str>) -> bool {
    site.is_none_or(|site| {
        url.host_str().is_some_and(|host| {
            host == site
                || host
                    .strip_suffix(site)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
    })
}

impl BraveSearch {
    pub(super) fn prepare(
        &self,
        client: &Client,
        args: SearchRequest,
        images: bool,
    ) -> Result<Box<dyn NativeInvocation>, String> {
        let site = checked_site(args.site)?;
        let query = match &site {
            Some(site) => format!("{} site:{site}", args.query),
            None => args.query,
        };
        let count = args.count.to_string();
        let path = if images {
            "images/search"
        } else {
            "web/search"
        };
        let mut builder = client
            .get(http::endpoint(&self.base, path))
            .header("X-Subscription-Token", self.key.clone())
            .query(&[("q", query.as_str()), ("count", count.as_str())]);
        if images {
            builder = builder.query(&[("safesearch", "strict")]);
        } else {
            builder = builder.query(&[
                ("offset", args.page.to_string().as_str()),
                ("safesearch", "strict"),
                ("text_decorations", "false"),
                ("result_filter", "web"),
            ]);
            if let Some(freshness) = args.freshness.as_deref() {
                let period = match freshness {
                    "day" => "pd",
                    "week" => "pw",
                    "month" => "pm",
                    "year" => "py",
                    _ => return Err("unsupported freshness value".into()),
                };
                builder = builder.query(&[("freshness", period)]);
            }
        }
        http::prepare(
            client,
            builder,
            768 * 1024,
            http::ResponseEffect::MeteredService,
            move |body| {
                let response: BraveResponse = body.json()?;
                if !images && response.query.is_none() && response.web.is_none() {
                    return Err(http::rejected(
                        "Web search response has no query or results",
                    ));
                }
                let hits = if images {
                    response.results.ok_or_else(|| {
                        http::rejected("Image search response has no results field")
                    })?
                } else {
                    response.web.map(|web| web.results).unwrap_or_default()
                };
                let reported = hits.len();
                let mut results = Vec::new();
                for hit in hits {
                    let Some(source) = public_url(&hit.url, false) else {
                        continue;
                    };
                    if !within_site(&source, site.as_deref()) {
                        continue;
                    }
                    let title = http::clip(&hit.title, 200);
                    let item = if images {
                        let Some(image) = hit.properties.and_then(|p| public_url(&p.url, false))
                        else {
                            continue;
                        };
                        let thumbnail = hit.thumbnail.and_then(|t| public_url(&t.src, false));
                        json!({"title":title,"source_url":source.as_str(),
                        "image_url":image.as_str(),"thumbnail_url":thumbnail.as_ref().map(Url::as_str)})
                    } else {
                        json!({"title":title,"url":source.as_str(),"snippet":http::clip(&hit.description, 520)})
                    };
                    results.push(item);
                    if results.len() == usize::from(args.count) {
                        break;
                    }
                }
                let more = response.query.and_then(|q| q.more_results_available);
                let next =
                    (!images && more == Some(true) && args.page < 9).then_some(args.page + 1);
                Ok(NativeReply {
                    summary: if images {
                        "Public image search results"
                    } else {
                        "Public web search results"
                    },
                    evidence: json!({
                        "source":"brave_search", "results":results, "provider_result_count":reported,
                        "page":(!images).then_some(args.page),"next_page":next,
                        "more_results_available":(!images).then_some(more).flatten(),
                        "coverage":"provider results only; an empty page is not proof of absence"
                    }),
                    artifact: None,
                })
            },
        )
    }
}

pub(super) fn prepare_hosted(
    endpoint: &OpenAiEndpoint,
    model: &str,
    client: &Client,
    args: SearchRequest,
) -> Result<Box<dyn NativeInvocation>, String> {
    if args.page != 0 || args.freshness.is_some() {
        return Err("this search provider does not support pagination or a hard freshness filter; configure Brave for those options".into());
    }
    let site = checked_site(args.site)?;
    let mut tool = json!({"type":"web_search"});
    if let Some(site) = &site {
        tool["filters"] = json!({"allowed_domains":[site]});
    }
    let builder = endpoint.post(client, "responses").json(&json!({
        "model":model, "store":false,
        "tools":[tool], "tool_choice":"required", "max_tool_calls":1,
        "max_output_tokens":1200,
        "instructions":"Use web search for the supplied query. Return a concise evidence summary with citations to source URLs.",
        "input":args.query
    }));
    http::prepare(
        client,
        builder,
        768 * 1024,
        http::ResponseEffect::MeteredService,
        move |body| {
            let response: Value = body.json()?;
            let items = response["output"]
                .as_array()
                .ok_or_else(|| http::rejected("Search response has no Responses output"))?;
            if response["status"] != "completed"
                || !items
                    .iter()
                    .any(|item| item["type"] == "web_search_call" && item["status"] == "completed")
            {
                return Err(NativeFailure::Rejected(
                    "The provider did not confirm a completed web search".into(),
                ));
            }
            let mut sources = Vec::new();
            let mut seen = std::collections::HashSet::new();
            let mut summary = String::new();
            for part in items
                .iter()
                .filter(|item| item["type"] == "message")
                .flat_map(|item| item["content"].as_array().into_iter().flatten())
                .filter(|part| part["type"] == "output_text")
            {
                if let Some(text) = part["text"].as_str() {
                    summary.push_str(&http::clip(
                        text,
                        4000usize.saturating_sub(summary.chars().count()),
                    ));
                }
                for citation in part["annotations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|entry| entry["type"] == "url_citation")
                {
                    if sources.len() == usize::from(args.count) {
                        break;
                    }
                    let Some(url) = citation["url"]
                        .as_str()
                        .and_then(|url| public_url(url, false))
                    else {
                        continue;
                    };
                    if within_site(&url, site.as_deref()) && seen.insert(url.to_string()) {
                        sources.push(json!({
                            "title":http::clip(citation["title"].as_str().unwrap_or_default(), 200),
                            "url":url.as_str()
                        }));
                    }
                }
            }
            if sources.is_empty() {
                return Err(http::rejected(
                    "Hosted web search returned no verifiable source URLs",
                ));
            }
            Ok(NativeReply {
                summary: "Public web search results",
                evidence: json!({
                    "source":"openai_responses_web_search", "results":sources,
                    "provider_summary":summary,"next_page":null,
                    "coverage":"provider citations only; this is not an exhaustive search"
                }),
                artifact: None,
            })
        },
    )
}
