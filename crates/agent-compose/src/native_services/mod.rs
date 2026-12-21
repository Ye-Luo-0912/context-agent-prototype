//! Production native service composition. Provider HTTP and decoding stay
//! here, outside the actor, Core, and context storage.

mod fetch;
mod http;
mod image_responses;
mod images;
mod search;

use std::{sync::Arc, time::Duration};

use anyhow::{Context, bail};
use reqwest::{Client, Url, header::HeaderValue};
use tool_runtime::{
    BuiltinToolDispatcher,
    native_tools::{
        IMAGE_CREDENTIAL_ENV, NativeInvocation, NativeRequest, NativeToolKind, NativeToolProvider,
        SEARCH_CREDENTIAL_ENV,
    },
};

use images::VisionProtocol;
use search::BraveSearch;

const ENV_KEYS: &[&str] = &[
    tool_runtime::SEMANTIC_INDEX_ENV,
    SEARCH_CREDENTIAL_ENV,
    "AGENT_SEARCH_BASE_URL",
    "AGENT_WEB_SEARCH_MODEL",
    "AGENT_WEB_FETCH",
    "AGENT_VISION_MODEL",
    "AGENT_VISION_PROTOCOL",
    "AGENT_IMAGE_MODEL",
    "AGENT_IMAGE_RESPONSES_MODEL",
    "AGENT_IMAGE_BASE_URL",
    IMAGE_CREDENTIAL_ENV,
];

pub fn is_env_key(name: &str) -> bool {
    ENV_KEYS.contains(&name)
}

#[derive(Clone)]
struct OpenAiEndpoint {
    base: Url,
    auth: HeaderValue,
}

impl OpenAiEndpoint {
    fn new(base: &str, key: &str) -> anyhow::Result<Self> {
        let mut auth = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| anyhow::anyhow!("invalid native OpenAI-compatible credential"))?;
        auth.set_sensitive(true);
        Ok(Self {
            base: http::service_url(base)?,
            auth,
        })
    }

    fn post(&self, client: &Client, path: &str) -> reqwest::RequestBuilder {
        client
            .post(http::endpoint(&self.base, path))
            .header(reqwest::header::AUTHORIZATION, self.auth.clone())
    }
}

struct ModelService {
    endpoint: OpenAiEndpoint,
    model: String,
}

struct Services {
    client: Client,
    loopback_client: Client,
    fetch: Option<Client>,
    brave: Option<BraveSearch>,
    hosted_search: Option<ModelService>,
    vision: Option<(ModelService, VisionProtocol)>,
    image: Option<ModelService>,
    image_responses: Option<ModelService>,
}

impl Services {
    fn from_lookup(
        lookup: impl Fn(&str) -> Option<String>,
        timeout: Duration,
    ) -> anyhow::Result<Option<Self>> {
        let get = |name| {
            lookup(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let model = |name| -> anyhow::Result<Option<String>> {
            let value = get(name);
            if value
                .as_ref()
                .is_some_and(|value| value.len() > 160 || value.chars().any(char::is_control))
            {
                bail!("{name} must be a bounded provider model ID");
            }
            Ok(value)
        };
        let brave = match get(SEARCH_CREDENTIAL_ENV) {
            Some(key) => {
                let mut key = HeaderValue::from_str(&key)
                    .map_err(|_| anyhow::anyhow!("invalid BRAVE_SEARCH_API_KEY header value"))?;
                key.set_sensitive(true);
                let url = get("AGENT_SEARCH_BASE_URL")
                    .unwrap_or_else(|| "https://api.search.brave.com/res/v1".into());
                Some(BraveSearch {
                    base: http::service_url(&url)?,
                    key,
                })
            }
            None => None,
        };
        let default_endpoint = || -> anyhow::Result<OpenAiEndpoint> {
            let base = get("OPENAI_BASE_URL").unwrap_or_else(|| "https://api.openai.com/v1".into());
            let key = get("OPENAI_API_KEY")
                .context("configured native model tool requires OPENAI_API_KEY")?;
            OpenAiEndpoint::new(&base, &key)
        };
        let hosted_search = match model("AGENT_WEB_SEARCH_MODEL")? {
            Some(model) if brave.is_none() => Some(ModelService {
                endpoint: default_endpoint()?,
                model,
            }),
            _ => None,
        };
        let vision = match model("AGENT_VISION_MODEL")? {
            Some(model) => {
                let explicit = get("AGENT_VISION_PROTOCOL");
                let inherited = get("OPENAI_API_PROTOCOL");
                let protocol = match explicit
                    .as_deref()
                    .or(inherited.as_deref())
                    .map(provider_openai::OpenAiProtocol::parse)
                    .transpose()
                    .map_err(|_| {
                        anyhow::anyhow!("vision protocol must be responses or chat_completions")
                    })?
                    .unwrap_or_default()
                {
                    provider_openai::OpenAiProtocol::Responses => VisionProtocol::Responses,
                    provider_openai::OpenAiProtocol::ChatCompletions => {
                        VisionProtocol::ChatCompletions
                    }
                    provider_openai::OpenAiProtocol::Auto if explicit.is_none() => {
                        VisionProtocol::ChatCompletions
                    }
                    provider_openai::OpenAiProtocol::Auto => bail!(
                        "AGENT_VISION_PROTOCOL must select one endpoint; native requests do not auto-retry"
                    ),
                };
                Some((
                    ModelService {
                        endpoint: default_endpoint()?,
                        model,
                    },
                    protocol,
                ))
            }
            None => None,
        };
        let image_service = |model| -> anyhow::Result<ModelService> {
            let endpoint = match (get("AGENT_IMAGE_BASE_URL"), get(IMAGE_CREDENTIAL_ENV)) {
                (None, None) => default_endpoint()?,
                (Some(base), Some(key)) => OpenAiEndpoint::new(&base, &key)?,
                _ => bail!(
                    "a separate image endpoint requires both AGENT_IMAGE_BASE_URL and AGENT_IMAGE_API_KEY"
                ),
            };
            Ok(ModelService { endpoint, model })
        };
        let image = model("AGENT_IMAGE_MODEL")?.map(image_service).transpose()?;
        let image_responses = model("AGENT_IMAGE_RESPONSES_MODEL")?
            .map(image_service)
            .transpose()?;
        let fetch_enabled = match get("AGENT_WEB_FETCH").as_deref() {
            None => brave.is_some() || hosted_search.is_some(),
            Some("1" | "true") => true,
            Some("0" | "false") => false,
            _ => bail!("AGENT_WEB_FETCH must be 0 or 1"),
        };
        if !fetch_enabled
            && brave.is_none()
            && hosted_search.is_none()
            && vision.is_none()
            && image.is_none()
            && image_responses.is_none()
        {
            return Ok(None);
        }
        let fetch = fetch_enabled
            .then(|| {
                http::client(timeout)
                    .no_proxy()
                    .https_only(true)
                    .dns_resolver(Arc::new(fetch::PublicResolver))
                    .build()
            })
            .transpose()
            .context("configure public web fetch client")?;
        Ok(Some(Self {
            client: http::client(timeout)
                .build()
                .context("configure native service HTTP client")?,
            loopback_client: http::client(timeout)
                .no_proxy()
                .build()
                .context("configure native loopback HTTP client")?,
            fetch,
            brave,
            hosted_search,
            vision,
            image,
            image_responses,
        }))
    }

    fn client_for(&self, url: &Url) -> &Client {
        if http::is_loopback(url) {
            &self.loopback_client
        } else {
            &self.client
        }
    }
}

impl NativeToolProvider for Services {
    fn supports(&self, kind: NativeToolKind) -> bool {
        match kind {
            NativeToolKind::WebSearch => self.brave.is_some() || self.hosted_search.is_some(),
            NativeToolKind::WebFetch | NativeToolKind::ImageFetch => self.fetch.is_some(),
            NativeToolKind::ImageSearch => self.brave.is_some(),
            NativeToolKind::ImageDescribe => self.vision.is_some(),
            NativeToolKind::ImageGenerate => self.image.is_some(),
            NativeToolKind::ImageEdit
            | NativeToolKind::ImageStart
            | NativeToolKind::ImageStatus => self.image_responses.is_some(),
        }
    }

    fn prepare(&self, request: NativeRequest) -> Result<Box<dyn NativeInvocation>, String> {
        let unavailable = || "native provider is not configured for this tool".to_string();
        match request {
            NativeRequest::WebSearch(args) => {
                if let Some(brave) = &self.brave {
                    brave.prepare(self.client_for(&brave.base), args, false)
                } else {
                    let service = self.hosted_search.as_ref().ok_or_else(unavailable)?;
                    search::prepare_hosted(
                        &service.endpoint,
                        &service.model,
                        self.client_for(&service.endpoint.base),
                        args,
                    )
                }
            }
            NativeRequest::WebFetch { url } => {
                fetch::prepare(self.fetch.as_ref().ok_or_else(unavailable)?, &url)
            }
            NativeRequest::ImageFetch { url } => {
                fetch::prepare_image(self.fetch.as_ref().ok_or_else(unavailable)?, &url)
            }
            NativeRequest::ImageSearch(args) => {
                let brave = self.brave.as_ref().ok_or_else(unavailable)?;
                brave.prepare(self.client_for(&brave.base), args, true)
            }
            NativeRequest::ImageDescribe { image, prompt } => {
                let (service, protocol) = self.vision.as_ref().ok_or_else(unavailable)?;
                images::prepare_describe(
                    &service.endpoint,
                    &service.model,
                    *protocol,
                    self.client_for(&service.endpoint.base),
                    image,
                    prompt,
                )
            }
            NativeRequest::ImageGenerate { prompt, size } => {
                let service = self.image.as_ref().ok_or_else(unavailable)?;
                images::prepare_generate(
                    &service.endpoint,
                    &service.model,
                    self.client_for(&service.endpoint.base),
                    prompt,
                    size,
                )
            }
            NativeRequest::ImageEdit {
                image,
                prompt,
                size,
            } => {
                let service = self.image_responses.as_ref().ok_or_else(unavailable)?;
                image_responses::edit(
                    service,
                    self.client_for(&service.endpoint.base),
                    image,
                    prompt,
                    size,
                )
            }
            NativeRequest::ImageStart { prompt, size } => {
                let service = self.image_responses.as_ref().ok_or_else(unavailable)?;
                image_responses::start(
                    service,
                    self.client_for(&service.endpoint.base),
                    prompt,
                    size,
                )
            }
            NativeRequest::ImageStatus(receipt) => {
                let service = self.image_responses.as_ref().ok_or_else(unavailable)?;
                image_responses::status(service, self.client_for(&service.endpoint.base), receipt)
            }
        }
    }
}

pub fn install_from_env(
    dispatcher: BuiltinToolDispatcher,
) -> anyhow::Result<BuiltinToolDispatcher> {
    install_from_environment(dispatcher, crate::SessionEnvironment::default())
}

pub(super) fn install_from_environment(
    mut dispatcher: BuiltinToolDispatcher,
    env: crate::SessionEnvironment<'_>,
) -> anyhow::Result<BuiltinToolDispatcher> {
    if let Some(path) = env.var_os(tool_runtime::SEMANTIC_INDEX_ENV) {
        dispatcher = dispatcher.with_semantic_index(path.into())?;
    }
    if env.var("FOCUS_AGENT_FILE_REVIEW").as_deref() == Ok("1") {
        dispatcher = dispatcher.with_file_review();
    }
    if super::model_research_dispatch(env)? {
        dispatcher = dispatcher.with_research_request();
    }
    dispatcher = match env.var("FOCUS_AGENT_COUNTEREXAMPLE").as_deref() {
        Ok("1") => dispatcher.with_counterexample_review(),
        Ok("explore") => dispatcher.with_counterexample_exploration(),
        _ => dispatcher,
    };
    let services = Services::from_lookup(|key| env.var(key).ok(), Duration::from_secs(75))?;
    Ok(match services {
        Some(services) => dispatcher.with_native_provider(Arc::new(services)),
        None => dispatcher,
    })
}

#[cfg(test)]
mod tests;
