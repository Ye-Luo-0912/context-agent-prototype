//! Lossless representation of complete native directory receipts. This never
//! changes the stored receipt, its coverage, freshness or effect identity.
use crate::{ToolExecutionFacts, ToolOutput};

/// Factor repeated filename affixes. The representation is selected from the
/// first exposure, so later consumption does not rewrite the cached prefix.
pub fn lossless_listing_projection(
    output: &ToolOutput,
    facts: Option<&ToolExecutionFacts>,
) -> Option<String> {
    if output.tool_name != "fs.list"
        || !output.ok
        || output.artifact_ref.is_some()
        || output.model_content.len() < 1024
        || output.model_content.len() > 256 * 1024
        || output.metadata.get("lossless_projection") != Some(&serde_json::Value::Bool(true))
    {
        return None;
    }
    let facts = facts?;
    if facts.may_mutate_workspace() != Some(false)
        || facts.is_verification() == Some(true)
        || !matches!(
            facts.mutation_footprint(output.ok, true),
            crate::MutationFootprint::None
        )
        || facts.failure_diagnosis().is_some()
        || facts.approval_refusal().is_some()
        || facts.resource_touches().len() != 1
    {
        return None;
    }
    if output.metadata.get("has_more")?.as_bool() != Some(false)
        || output.metadata.get("scan_incomplete")?.as_bool() != Some(false)
    {
        return None;
    }
    for field in ["truncated", "window_truncated"] {
        if output
            .metadata
            .get(field)
            .is_some_and(|v| v.as_bool() != Some(false))
        {
            return None;
        }
    }
    let count = output.metadata.get("returned")?.as_u64()?;
    if !(16..=2000).contains(&count) || output.metadata.get("entry_count")?.as_u64() != Some(count)
    {
        return None;
    }
    let path = output.metadata.get("path")?.as_str()?;
    let revision = output.metadata.get("revision")?.as_str()?;
    let touch = &facts.resource_touches()[0];
    if path.len() > 1024
        || revision.is_empty()
        || revision.len() > 128
        || revision
            != crate::ContentDigest::sha256_bytes(output.model_content.as_bytes()).to_string()
        || touch.path != crate::normalize_resource_path(path)
        || touch.revision.as_deref() != Some(revision)
    {
        return None;
    }
    let lines: Vec<_> = output.model_content.split('\n').collect();
    if lines.len() != count as usize
        || lines.iter().any(|line| {
            let Some((kind, name)) = line.split_once('\t') else {
                return true;
            };
            !matches!(kind, "file" | "dir" | "other" | "unknown")
                || name.is_empty()
                || name.chars().any(char::is_control)
        })
    {
        return None;
    }
    let first = lines[0];
    let prefix_chars = lines
        .iter()
        .skip(1)
        .map(|line| {
            first
                .chars()
                .zip(line.chars())
                .take_while(|(a, b)| a == b)
                .count()
        })
        .min()?;
    let prefix_end = first
        .char_indices()
        .nth(prefix_chars)
        .map_or(first.len(), |(i, _)| i);
    let tails: Vec<_> = lines.iter().map(|line| &line[prefix_end..]).collect();
    let suffix_chars = tails
        .iter()
        .skip(1)
        .map(|line| {
            tails[0]
                .chars()
                .rev()
                .zip(line.chars().rev())
                .take_while(|(a, b)| a == b)
                .count()
        })
        .min()?;
    let suffix_bytes = tails[0]
        .chars()
        .rev()
        .take(suffix_chars)
        .map(char::len_utf8)
        .sum::<usize>();
    let prefix = &first[..prefix_end];
    let suffix = &first[first.len() - suffix_bytes..];
    let middles: Vec<_> = lines
        .iter()
        .map(|line| &line[prefix_end..line.len() - suffix_bytes])
        .collect();
    let projected = serde_json::json!({"fs_list_lossless_v1":{
        "decode":"each line = prefix + middle + suffix; join lines with newline",
        "entry_count":count,"prefix":prefix,"suffix":suffix,"middles":middles
    }})
    .to_string();
    (projected.len().saturating_add(256) < output.model_content.len()
        && crate::tokens::approx_tokens(&projected).saturating_add(32)
            < crate::tokens::approx_tokens(&output.model_content))
    .then_some(projected)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn receipt() -> (ToolOutput, ToolExecutionFacts) {
        let body = (0..120)
            .map(|i| {
                format!(
                    "file\tdelivery-certificate-{}-{i:03}-approved.receipt",
                    ["north", "south", "west"][i % 3]
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let revision = crate::ContentDigest::sha256_bytes(body.as_bytes()).to_string();
        let output = ToolOutput {
            call_id: "list-1".into(),
            tool_name: "fs.list".into(),
            ok: true,
            summary: "complete directory snapshot".into(),
            model_content: body,
            artifact_ref: None,
            metadata: serde_json::json!({"path":"audit","revision":revision,"has_more":false,"scan_incomplete":false,"entry_count":120,"returned":120,"lossless_projection":true}),
        };
        (
            output,
            ToolExecutionFacts::from_resource_touches([("audit", Some(revision))])
                .with_verification(false)
                .with_mutation_bound(false),
        )
    }
    fn decode(text: &str) -> String {
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        let data = &value["fs_list_lossless_v1"];
        data["middles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|middle| {
                format!(
                    "{}{}{}",
                    data["prefix"].as_str().unwrap(),
                    middle.as_str().unwrap(),
                    data["suffix"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    #[test]
    fn complete_listing_round_trips_every_byte_and_reduces_input() {
        let (output, facts) = receipt();
        let projected = lossless_listing_projection(&output, Some(&facts)).unwrap();
        assert_eq!(decode(&projected), output.model_content);
        assert!(projected.len() < output.model_content.len() / 2);
    }
    #[test]
    fn unicode_affixes_do_not_split_utf8_and_identical_lines_keep_multiplicity() {
        let (mut output, _) = receipt();
        for body in [
            (0..120)
                .map(|i| format!("file\t共同目录🙂很长的共同前缀-{i:03}-结束文件🌸.txt"))
                .collect::<Vec<_>>()
                .join("\n"),
            vec!["file\tidentical-complete-line-that-must-retain-its-count"; 120].join("\n"),
        ] {
            output.model_content = body;
            let revision =
                crate::ContentDigest::sha256_bytes(output.model_content.as_bytes()).to_string();
            output.metadata["revision"] = revision.clone().into();
            let facts = ToolExecutionFacts::from_resource_touches([("audit", Some(revision))])
                .with_verification(false)
                .with_mutation_bound(false);
            let projected = lossless_listing_projection(&output, Some(&facts)).unwrap();
            assert_eq!(decode(&projected), output.model_content);
        }
    }
    #[test]
    fn partial_untrusted_failed_or_mismatched_receipts_stay_literal() {
        let (base, facts) = receipt();
        assert!(lossless_listing_projection(&base, None).is_none());
        for field in [
            "has_more",
            "scan_incomplete",
            "truncated",
            "window_truncated",
        ] {
            let mut output = base.clone();
            output.metadata[field] = true.into();
            assert!(lossless_listing_projection(&output, Some(&facts)).is_none());
        }
        let mut output = base.clone();
        output.ok = false;
        assert!(lossless_listing_projection(&output, Some(&facts)).is_none());
        let mut output = base.clone();
        output.metadata["revision"] = "other".into();
        assert!(lossless_listing_projection(&output, Some(&facts)).is_none());
        let mut output = base.clone();
        output.model_content.push_str("\n[coverage: partial]");
        assert!(lossless_listing_projection(&output, Some(&facts)).is_none());
        let mut output = base.clone();
        output.model_content = output.model_content.replace("north", "other");
        assert!(lossless_listing_projection(&output, Some(&facts)).is_none());
        let mut output = base.clone();
        output.metadata["lossless_projection"] = false.into();
        assert!(lossless_listing_projection(&output, Some(&facts)).is_none());
    }
}
