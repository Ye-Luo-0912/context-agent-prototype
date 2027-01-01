//! Capture behavior from the same visible native originals as the committed
//! outcome. Search observations describe scans. We also require actual hits,
//! an exact query digest and the matching original content.
use super::*;
use crate::actor::evidence_review::{admitted_file_window, unique_file_review_source};
use crate::execution::body_cache::compact_whole_read;
use crate::execution::task_notes::guide_outcomes::methods::{Grounding, Term, token};
use std::collections::BTreeMap;

/// The additional file must actually be a hit from the immediately
/// preceding, fully visible scan. A path mentioned in a line or metadata
/// about a file visited by the scanner cannot stand in for a match.
pub(in crate::actor::project_memory) fn additional_hit(
    steps: &[TurnFrameStep],
    input: &ModelInput,
    earlier: &[FileBodyWindow],
    focus: ContentDigest,
) -> Option<()> {
    let [
        ..,
        TurnFrameStep::AssistantToolCalls { calls: search, .. },
        scan,
        TurnFrameStep::AssistantToolCalls { calls: batch, .. },
        TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            disposition: ToolResultDisposition::PersistObservation,
            ..
        },
    ] = steps
    else {
        return None;
    };
    let ([query], [read]) = (search.as_slice(), batch.as_slice()) else {
        return None;
    };
    let name = query.arguments["pattern"].as_str()?;
    if query.name != "search.grep"
        || query.arguments["literal"] != true
        || token(name) != focus
        || read.name != "fs.read"
        || read.id != output.call_id
        || !output.ok
        || output.artifact_ref.is_some()
        || output.model_content.len() > 32 * 1024
    {
        return None;
    }
    let (result, observed) = sources::visible_search_result(steps, query, scan, input)?;
    let proof = sources::searched(result, observed, &query.arguments)?;
    let hits = sources::matches(
        proof,
        &result.model_content,
        result.metadata["returned"].as_u64()?,
    )?;
    let page = admitted_file_window(output, facts)?;
    if earlier.iter().any(|w| w.path == page.path) || !hits.contains(page.path.as_str()) {
        return None;
    }
    let body = compact_whole_read(&page, &output.model_content)?;
    (guide::has_word(&body, name)
        && proof.files.get(&page.path) == Some(&ContentDigest::sha256_bytes(body.as_bytes())))
    .then_some(())
}

fn traced(
    steps: &[TurnFrameStep],
    input: &ModelInput,
    name: &str,
    pages: &BTreeMap<String, (String, usize)>,
) -> bool {
    steps.windows(2).any(|pair| {
        let [TurnFrameStep::AssistantToolCalls { calls, .. }, result] = pair else {
            return false;
        };
        let [call] = calls.as_slice() else {
            return false;
        };
        if call.name != "search.grep"
            || call.arguments["pattern"] != name
            || call.arguments["literal"] != true
        {
            return false;
        }
        let Some((output, facts)) = sources::visible_search_result(steps, call, result, input)
        else {
            return false;
        };
        let Some(scan) = sources::searched(output, facts, &call.arguments) else {
            return false;
        };
        let Some(count) = output.metadata["returned"].as_u64() else {
            return false;
        };
        let Some(paths) = sources::matches(scan, &output.model_content, count) else {
            return false;
        };
        paths
            .into_iter()
            .filter(|p| {
                pages.get(*p).is_some_and(|(body, _)| {
                    guide::has_word(body, name)
                        && scan.files.get(*p) == Some(&ContentDigest::sha256_bytes(body.as_bytes()))
                })
            })
            .take(2)
            .count()
            == 2
    })
}

/// A separate locator round is a testable cost only when the directive
/// already supplied every path, the complete literal search returned
/// precisely those files and the same versions reached the next request.
pub(in crate::actor::project_memory) fn supplied_search(
    steps: &[TurnFrameStep],
    input: &ModelInput,
    pages: &[FileBodyWindow],
) -> Option<(ContentDigest, ContentDigest)> {
    let [
        TurnFrameStep::AssistantToolCalls { calls, .. },
        result,
        TurnFrameStep::AssistantToolCalls { calls: batch, .. },
        ..,
    ] = steps
    else {
        return None;
    };
    let [scan] = calls.as_slice() else {
        return None;
    };
    let text = &input.turn_frame.user_message;
    let name = guide::subject(text)?;
    if scan.name != "search.grep"
        || scan.arguments != serde_json::json!({"pattern":name,"literal":true})
        || batch.len() != pages.len()
        || batch.iter().any(|c| c.name != "fs.read")
        || !pages.iter().all(|w| {
            w.complete && w.covers_file && agent_contracts::path_exactly_in_directive(text, &w.path)
        })
    {
        return None;
    }
    let (output, facts) = sources::visible_search_result(steps, scan, result, input)?;
    let proof = sources::searched(output, facts, &scan.arguments)?;
    let hits = sources::matches(
        proof,
        &output.model_content,
        output.metadata["returned"].as_u64()?,
    )?;
    (hits.len() == pages.len()
        && pages.iter().all(|w| {
            hits.contains(w.path.as_str())
                && proof.files.get(&w.path).map(ToString::to_string) == w.revision
        }))
    .then_some(())?;
    Some((
        token(name),
        super::super::guide::management::scan_stamp(
            ContentDigest::sha256_bytes(output.model_content.as_bytes()),
            proof,
        )?,
    ))
}

pub(in crate::actor::project_memory) fn grounding(
    steps: &[TurnFrameStep],
    input: &ModelInput,
    visible: &[FileBodyWindow],
    tracing: Option<ContentDigest>,
) -> Option<Box<Grounding>> {
    if !(2..=4).contains(&visible.len()) || visible.iter().any(|w| !w.complete || !w.covers_file) {
        return None;
    }
    let names = guide::quoted_names(&input.turn_frame.user_message, true)?;
    let mut pages = BTreeMap::new();
    let mut batch = 0;
    for step in steps {
        match step {
            TurnFrameStep::AssistantToolCalls { .. } => batch += 1,
            TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                disposition: ToolResultDisposition::PersistObservation,
                ..
            } if output.tool_name == "fs.read" => {
                let w = admitted_file_window(output, facts)?;
                let (sent, _) = unique_file_review_source(&input.turn_frame, &output.call_id)?;
                if batch == 0
                    || !visible.contains(&w)
                    || !sent.ok
                    || output.artifact_ref.is_some()
                    || output.model_content != sent.model_content
                    || sent.model_content.len() > 32 * 1024
                {
                    return None;
                }
                let body = compact_whole_read(&w, &sent.model_content)?;
                // Repeated reads cannot manufacture a coordinated batch.
                if pages.insert(w.path, (body, batch)).is_some() {
                    return None;
                }
            }
            _ => {}
        }
    }
    if pages.len() != visible.len() {
        return None;
    }
    let mut terms = Vec::new();
    for name in names {
        let n = pages
            .values()
            .filter(|(body, _)| guide::has_word(body, name))
            .count();
        if n == 0 {
            continue;
        }
        let digest = token(name);
        terms.push(Term {
            digest,
            occurrences_in_files: n as u8,
            traced: n >= 2 && tracing == Some(digest) && traced(steps, input, name, &pages),
        });
    }
    let first = pages.values().next()?.1;
    (!terms.is_empty()).then(|| {
        Box::new(Grounding {
            shelf: None,
            split: None,
            files: pages.len() as u8,
            together: pages.values().all(|(_, round)| *round == first),
            terms,
        })
    })
}
