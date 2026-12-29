//! Capture behavior from the same visible native originals as the committed
//! outcome. Search observations describe scans. We also require actual hits,
//! an exact query digest and the matching original content.
use super::*;
use crate::actor::evidence_review::{admitted_file_window, unique_file_review_source};
use crate::execution::body_cache::compact_whole_read;
use crate::execution::task_notes::guide_outcomes::methods::{Grounding, Term, token};
use std::collections::BTreeMap;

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
            files: pages.len() as u8,
            together: pages.values().all(|(_, round)| *round == first),
            terms,
        })
    })
}
