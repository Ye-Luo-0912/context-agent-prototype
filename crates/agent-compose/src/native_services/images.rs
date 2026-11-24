use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use tool_runtime::native_tools::{
    InputImage, NativeArtifact, NativeFailure, NativeInvocation, NativeReply, image_mime,
};

use super::{OpenAiEndpoint, http};

#[derive(Clone, Copy)]
pub(super) enum VisionProtocol {
    Responses,
    ChatCompletions,
}

pub(super) fn as_data_url(image: InputImage) -> String {
    format!(
        "data:{};base64,{}",
        image.mime,
        STANDARD.encode(image.bytes)
    )
}

pub(super) fn prepare_describe(
    endpoint: &OpenAiEndpoint,
    model: &str,
    protocol: VisionProtocol,
    client: &Client,
    image: InputImage,
    prompt: String,
) -> Result<Box<dyn NativeInvocation>, String> {
    let data = as_data_url(image);
    let (path, request) = match protocol {
        VisionProtocol::Responses => (
            "responses",
            json!({
                "model":model,"store":false,"max_output_tokens":1200,
                "input":[{"role":"user","content":[
                    {"type":"input_text","text":prompt},
                    {"type":"input_image","image_url":data}
                ]}]
            }),
        ),
        VisionProtocol::ChatCompletions => (
            "chat/completions",
            json!({
                "model":model,"max_completion_tokens":1200,
                "messages":[{"role":"user","content":[
                    {"type":"text","text":prompt},
                    {"type":"image_url","image_url":{"url":data}}
                ]}]
            }),
        ),
    };
    http::prepare(
        client,
        endpoint.post(client, path).json(&request),
        512 * 1024,
        http::ResponseEffect::MeteredService,
        move |body| {
            let response: Value = body.json()?;
            let text = match protocol {
                VisionProtocol::Responses if response["status"] == "completed" => {
                    response["output"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|item| item["type"] == "message")
                        .flat_map(|item| item["content"].as_array().into_iter().flatten())
                        .filter(|item| item["type"] == "output_text")
                        .filter_map(|item| item["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                VisionProtocol::ChatCompletions
                    if response["choices"][0]["finish_reason"] == "stop" =>
                {
                    response["choices"][0]["message"]["content"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned()
                }
                _ => String::new(),
            };
            if text.trim().is_empty() {
                return Err(http::rejected(
                    "Vision provider returned no completed image description",
                ));
            }
            Ok(NativeReply {
                summary: "Workspace image described",
                evidence: json!({
                    "source":"vision_provider","description":http::clip(&text, 4800),
                    "description_truncated":text.chars().count() > 4800
                }),
                artifact: None,
            })
        },
    )
}

#[derive(Deserialize)]
struct GenerationResponse {
    data: Vec<GeneratedImage>,
}

#[derive(Deserialize)]
struct GeneratedImage {
    b64_json: Option<String>,
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if image_mime(bytes) != Some("image/png")
        || bytes.len() < 45
        || !bytes.ends_with(b"\x00\x00\x00\x00IEND\xae\x42\x60\x82")
    {
        return None;
    }
    let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    (w != 0 && h != 0 && u64::from(w) * u64::from(h) <= 16_000_000).then_some((w, h))
}

pub(super) const MAX_IMAGE_RESPONSE_BYTES: usize = 17 * 1024 * 1024;

pub(super) fn png_reply(
    b64: &str,
    source: &'static str,
    summary: &'static str,
) -> Result<NativeReply, NativeFailure> {
    let bytes = STANDARD
        .decode(b64)
        .map_err(|_| http::rejected("Image provider returned invalid base64"))?;
    if bytes.len() > 12 * 1024 * 1024 {
        return Err(http::rejected("Generated PNG exceeds 12 MiB"));
    }
    let (width, height) = png_dimensions(&bytes)
        .ok_or_else(|| http::rejected("Image provider did not return a bounded PNG"))?;
    Ok(NativeReply {
        summary,
        evidence: json!({"source":source,"media_type":"image/png","width":width,"height":height}),
        artifact: Some(NativeArtifact {
            extension: "png",
            mime: "image/png",
            bytes,
        }),
    })
}

pub(super) fn prepare_generate(
    endpoint: &OpenAiEndpoint,
    model: &str,
    client: &Client,
    prompt: String,
    size: String,
) -> Result<Box<dyn NativeInvocation>, String> {
    let builder = endpoint.post(client, "images/generations").json(&json!({
        "model":model,"prompt":prompt,"size":size,"n":1
    }));
    http::prepare(
        client,
        builder,
        MAX_IMAGE_RESPONSE_BYTES,
        http::ResponseEffect::MeteredService,
        |body| {
            let response: GenerationResponse = body.json()?;
            let Some(b64) = response
                .data
                .into_iter()
                .next()
                .and_then(|item| item.b64_json)
            else {
                return Err(http::rejected(
                    "Image provider must return inline PNG in b64_json; remote URLs are not downloaded",
                ));
            };
            png_reply(&b64, "image_generation_provider", "Generated one image")
        },
    )
}
