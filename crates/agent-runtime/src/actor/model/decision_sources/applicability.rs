//! A decision aid for handoffs, independent of review dispatch. Only link
//! inputs already present at their current versions. Text can suggest a
//! relationship but cannot request a read, establish a rule or block delivery.
use super::*;
use crate::execution::references_document;
use serde_json::{Value, json};

const MAX_BYTES: usize = 512;
const MAX_RECORDS: usize = 8;

/// Resolve literal references to whole, current inputs. Keep the full
/// group or nothing: dropping one member could drop an exception.
fn linked<'a>(case: &str, paths: impl Iterator<Item = &'a str>) -> Option<Vec<&'a str>> {
    let links: Vec<_> = paths
        .filter(|path| references_document(case, path))
        .collect();
    (links.len() >= 2).then_some(links)
}

// Literal identifiers only. In particular, no equality of meaning or
// applicability is implied by a shared spelling or prefix.
fn identifiers(text: &str) -> Option<BTreeMap<&str, BTreeSet<&str>>> {
    let mut ids = BTreeMap::<_, BTreeSet<_>>::new();
    for token in text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-')) {
        let Some(i) = token.find(|c: char| c.is_ascii_digit()) else {
            continue;
        };
        if !(1..=12).contains(&i)
            || token.len() > 24
            || !token[..i].bytes().all(|b| b.is_ascii_alphabetic())
            || !token[i..].bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let entry = ids.entry(&token[..i]).or_default();
        entry.insert(token);
        if entry.len() > 4 || ids.len() > 8 {
            return None;
        }
    }
    Some(ids)
}

fn parallels(subject: &str, links: &[&str], texts: &BTreeMap<String, String>) -> Option<Value> {
    let ids = identifiers(texts.get(subject)?)?;
    let mut groups = Vec::new();
    for path in links {
        let other = identifiers(texts.get(*path)?)?;
        for (prefix, values) in other {
            if let Some(own) = ids.get(prefix) {
                groups.push(json!({"subject":own, "path":path, "mentions":values}));
                if groups.len() > 4 {
                    return None;
                }
            }
        }
    }
    (!groups.is_empty()).then_some(Value::Array(groups))
}

fn question(
    subject: &str,
    sources: &[&str],
    drafts: &[&str],
    texts: &BTreeMap<String, String>,
) -> Option<ModelMessage> {
    let mut data = json!({
        "subject":subject,
        "visible_references":sources,
        "open_question":"Which condition governs this action here? What does the recorded status actually establish?"
    });
    if !drafts.is_empty() {
        data["readback"] = json!(drafts);
    }
    if let Some(groups) = parallels(subject, sources, texts) {
        data["literal_ids"] = groups;
        if data.to_string().len() > MAX_BYTES {
            data.as_object_mut()?.remove("literal_ids");
        }
    }
    let content = data.to_string();
    if content.len() > MAX_BYTES {
        return None;
    }
    let mut message = ModelMessage::user(content);
    message.name = Some("decision_basis".into());
    Some(message)
}

pub(super) fn project(
    turn: &ActiveTurn,
    input: &ModelInput,
    stats: &ProtocolBodyAssemblyStats,
    data: &Value,
) -> Option<Basis> {
    let handoff = &data["handoff"];
    let remaining = handoff["tool_rounds_including_current"].as_u64()?;
    if !(1..=2).contains(&remaining)
        || !input
            .tool_schemas
            .iter()
            .any(|spec| spec.name == "fs.write")
    {
        return None;
    }
    let outputs = handoff["outputs"].as_array()?;
    if !outputs.iter().any(|o| {
        o["mentioned_in"] == "user_message"
            && o["whole_body_in_request"] == true
            && o["version_confirmed"] == true
    }) {
        return None;
    }
    let drafts: Vec<_> = data
        .get("delivery_comparison")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v["path"].as_str())
        .collect();
    // One opening before editing (two tool rounds), and one after
    // readback. No recurring reflection on final text or unrelated tools.
    if drafts.is_empty()
        && (remaining != 2 || outputs.iter().any(|o| o["written_this_turn"] == true))
    {
        return None;
    }

    let state = &turn.execution;
    let mut originals = BTreeSet::new();
    for w in &stats.file_body_windows {
        if w.complete
            && w.covers_file
            && let Some(rev) = w.revision.as_deref()
            && state
                .fact_for(&w.path)
                .is_some_and(|f| f.freshness == ResourceFreshness::Fresh && f.digest == rev)
            && !state.task_written_versions.iter().any(|d| d.path == w.path)
        {
            originals.insert(w.path.as_str());
            if originals.len() > MAX_RECORDS {
                return None;
            }
        }
    }
    let mut named = originals
        .iter()
        .copied()
        .filter(|p| references_document(&turn.turn_frame.user_message, p));
    let subject = named.next()?;
    if named.next().is_some() {
        return None;
    }
    let mut recent = BTreeSet::new();
    let mut in_last_batch = true;
    let mut texts = BTreeMap::new();
    for step in turn.turn_frame.steps.iter().rev() {
        let TurnFrameStep::ToolResult { output, facts, .. } = step else {
            in_last_batch = false;
            continue;
        };
        let Some(w) = facts.as_ref().and_then(|f| admitted_file_window(output, f)) else {
            continue;
        };
        if !w.covers_file || !stats.file_body_windows.contains(&w) {
            continue;
        }
        if in_last_batch {
            recent.insert(w.path.clone());
        }
        if originals.contains(w.path.as_str())
            && !texts.contains_key(&w.path)
            && state
                .fact_for(&w.path)
                .is_some_and(|f| w.revision.as_deref() == Some(&f.digest))
            && let Some(body) = compact_whole_read(&w, &output.model_content)
        {
            texts.insert(w.path, body);
        }
        if !in_last_batch && texts.len() == originals.len() {
            break;
        }
    }
    let links = linked(
        texts.get(subject)?,
        originals.into_iter().filter(|&p| p != subject),
    )?;
    if !recent.contains(subject)
        && !links.iter().any(|p| recent.contains(*p))
        && !outputs.iter().any(|o| {
            o["version_confirmed"] == true && o["path"].as_str().is_some_and(|p| recent.contains(p))
        })
    {
        return None;
    }
    let message = question(subject, &links, &drafts, &texts)?;
    let versions = links
        .into_iter()
        .chain([subject])
        .map(|path| Some((path.to_owned(), state.fact_for(path)?.digest.clone())))
        .collect::<Option<_>>()?;
    Some(Basis { message, versions })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_literal_index_does_not_choose_a_rule() {
        let paths = ["rules.txt", "log.csv", "ignored.md"];
        assert_eq!(
            linked("See rules.txt and log.csv.", paths.into_iter()).unwrap(),
            ["rules.txt", "log.csv"]
        );
        assert!(linked("other/rules.txt and log.csv", paths.into_iter()).is_none());
        assert!(linked("rules.txt twice rules.txt", paths.into_iter()).is_none());
    }

    #[test]
    fn similar_codes_are_not_merged_or_normalized() {
        let texts = BTreeMap::from([
            ("case".into(), "编号 W07，另有 A1。".into()),
            (
                "record".into(),
                "Only W7 or W08. X3 and W7b are unrelated.".into(),
            ),
        ]);
        assert_eq!(
            parallels("case", &["record"], &texts).unwrap(),
            json!([{"subject":["W07"],"path":"record","mentions":["W08","W7"]}])
        );
        assert!(parallels("case", &["missing"], &texts).is_none());
        assert!(identifiers("A1 A2 A3 A4 A5").is_none());
    }

    #[test]
    fn no_partial_links_or_instructions_from_record_text() {
        assert!(
            question(
                "index",
                &["a", &"b".repeat(MAX_BYTES)],
                &[],
                &BTreeMap::new()
            )
            .is_none()
        );
        let msg = question("工单.md", &["目录/a", "b"], &["稿件"], &BTreeMap::new()).unwrap();
        assert_eq!(msg, {
            let mut user = ModelMessage::user(msg.content.clone());
            user.name = Some("decision_basis".into());
            user
        });
    }
}
