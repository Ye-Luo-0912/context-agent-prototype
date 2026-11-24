//! Responses image operations enabled only for a configured endpoint/model.
use agent_contracts::ContentDigest;
use reqwest::Client;
use serde_json::{Value, json};
use tool_runtime::native_tools::{
    ImageJobReceipt, InputImage, NativeArtifact, NativeFailure, NativeInvocation, NativeReply,
};

use super::{
    ModelService, http,
    images::{MAX_IMAGE_RESPONSE_BYTES, as_data_url, png_reply},
};

pub(super) fn edit(
    service: &ModelService,
    client: &Client,
    image: InputImage,
    prompt: String,
    size: String,
) -> Result<Box<dyn NativeInvocation>, String> {
    let data = as_data_url(image);
    let request = json!({
        "model":service.model,"store":false,
        "input":[{"role":"user","content":[
            {"type":"input_text","text":prompt},
            {"type":"input_image","image_url":data}
        ]}],
        "tools":[{"type":"image_generation","action":"edit","output_format":"png","size":size}],
        "tool_choice":{"type":"image_generation"}
    });
    http::prepare(
        client,
        service.endpoint.post(client, "responses").json(&request),
        MAX_IMAGE_RESPONSE_BYTES,
        http::ResponseEffect::MeteredService,
        |body| completed_image(&body.json()?, "Edited one image"),
    )
}

pub(super) fn start(
    service: &ModelService,
    client: &Client,
    prompt: String,
    size: String,
) -> Result<Box<dyn NativeInvocation>, String> {
    let route = route(service);
    let request = json!({
        "model":service.model,"store":true,"background":true,"input":prompt,
        "tools":[{"type":"image_generation","action":"generate","output_format":"png","size":size}],
        "tool_choice":{"type":"image_generation"}
    });
    http::prepare(
        client,
        service.endpoint.post(client, "responses").json(&request),
        MAX_IMAGE_RESPONSE_BYTES,
        http::ResponseEffect::MeteredService,
        move |body| {
            let response: Value = body.json().map_err(|_| {
                NativeFailure::Unconfirmed("image job response could not be decoded")
            })?;
            let id = response["id"].as_str().filter(|id| valid_id(id)).ok_or(
                NativeFailure::Unconfirmed("image job response did not identify the job"),
            )?;
            // The peer already identified this job. Keep that identity even
            // if its state or inline media could not be interpreted.
            let mut reply = status_reply(&response).unwrap_or_else(|_| NativeReply {
                summary: "Image job recorded with an unknown result",
                evidence: json!({"status":"unknown"}),
                artifact: None,
            });
            if reply.artifact.is_none() {
                let receipt = ImageJobReceipt {
                    id: id.to_owned(),
                    route,
                };
                reply.artifact = Some(NativeArtifact {
                    extension: "json",
                    mime: "application/json",
                    bytes: serde_json::to_vec(&receipt).expect("serializable image job receipt"),
                });
            }
            Ok(reply)
        },
    )
}

pub(super) fn status(
    service: &ModelService,
    client: &Client,
    receipt: ImageJobReceipt,
) -> Result<Box<dyn NativeInvocation>, String> {
    if !valid_id(&receipt.id) || receipt.route != route(service) {
        return Err("image job receipt does not match the configured route".into());
    }
    let path = format!("responses/{}", receipt.id);
    let request = client
        .get(http::endpoint(&service.endpoint.base, &path))
        .header(
            reqwest::header::AUTHORIZATION,
            service.endpoint.auth.clone(),
        );
    http::prepare(
        client,
        request,
        MAX_IMAGE_RESPONSE_BYTES,
        http::ResponseEffect::PublicRead,
        move |body| {
            let response: Value = body.json()?;
            if response["id"].as_str() != Some(receipt.id.as_str()) {
                return Err(http::rejected("image job response identity mismatch"));
            }
            status_reply(&response)
        },
    )
}

fn route(service: &ModelService) -> ContentDigest {
    ContentDigest::sha256_bytes(
        format!(
            "image-background/v1\n{}\n{}",
            service.endpoint.base, service.model
        )
        .as_bytes(),
    )
}

fn valid_id(id: &str) -> bool {
    id.len() <= 128
        && id.strip_prefix("resp_").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        })
}

fn status_reply(response: &Value) -> Result<NativeReply, NativeFailure> {
    let state = response["status"].as_str().unwrap_or_default();
    if state == "completed" {
        let mut reply = completed_image(response, "Image job completed")?;
        reply.evidence["status"] = json!(state);
        return Ok(reply);
    }
    if !matches!(
        state,
        "queued" | "in_progress" | "failed" | "incomplete" | "cancelled"
    ) {
        return Err(http::rejected("image job returned an unrecognized state"));
    }
    Ok(NativeReply {
        summary: "Image job status received",
        evidence: json!({"status":state, "pending":matches!(state, "queued" | "in_progress")}),
        artifact: None,
    })
}

fn completed_image(response: &Value, summary: &'static str) -> Result<NativeReply, NativeFailure> {
    let image = (response["status"] == "completed")
        .then(|| {
            response["output"]
                .as_array()?
                .iter()
                .filter(|item| item["type"] == "image_generation_call")
                .find_map(|item| item["result"].as_str())
        })
        .flatten()
        .ok_or_else(|| http::rejected("response did not include a completed image"))?;
    png_reply(image, "responses_image_provider", summary)
}
