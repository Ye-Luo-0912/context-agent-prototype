//! Native descriptions of complete UTF-8 literals already rendered by a tool.
//! They describe bytes, never permissions, PASS, or permission to skip a read.
use serde::{Deserialize, Serialize};

use crate::{ContentDigest, FileBodyWindow, ToolExecutionFacts, ToolOutput};

pub const FILE_BODY_LITERAL_PREFIX: &str = "full_text_utf8=";
const MAX_FILE_BODIES: usize = 16;
const MAX_FILE_BODY_LITERAL_BYTES: usize = 16 * 1024;

/// The byte span names a JSON string literal in the original model content.
/// It does not copy the file into metadata or trust a textual coverage label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderedFileBody {
    pub path: String,
    pub revision: String,
    pub json_start: u32,
    pub json_end: u32,
}

impl RenderedFileBody {
    fn is_bounded(&self) -> bool {
        !self.path.is_empty()
            && self.path.len() <= 1024
            && !self.path.starts_with('/')
            && !self
                .path
                .chars()
                .any(|c| c.is_control() || matches!(c, '\\' | ':'))
            && self
                .path
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..")
            && self.revision.len() <= 128
            && self.revision.parse::<ContentDigest>().is_ok()
            && self.json_start >= FILE_BODY_LITERAL_PREFIX.len() as u32
            && self.json_end > self.json_start
            && self.json_end - self.json_start <= MAX_FILE_BODY_LITERAL_BYTES as u32
    }

    /// Coverage view for a descriptor already validated by
    /// [`observed_file_bodies`]. A raw descriptor alone proves no exposure.
    pub fn window(&self) -> FileBodyWindow {
        FileBodyWindow {
            path: self.path.clone(),
            revision: Some(self.revision.clone()),
            start_line: None,
            end_line: None,
            covers_file: true,
            complete: true,
        }
    }

    /// Validate the native span against the final delivered bytes. A shifted,
    /// clipped or substituted output cannot retain its old coverage proof.
    pub fn literal<'a>(&self, content: &'a str) -> Option<&'a str> {
        if !self.is_bounded() {
            return None;
        }
        let start = self.json_start as usize;
        let end = self.json_end as usize;
        let prefix_start = start.checked_sub(FILE_BODY_LITERAL_PREFIX.len())?;
        if content.get(prefix_start..start)? != FILE_BODY_LITERAL_PREFIX
            || (prefix_start > 0 && content.as_bytes().get(prefix_start - 1) != Some(&b'\n'))
            || (end < content.len() && content.as_bytes().get(end) != Some(&b'\n'))
        {
            return None;
        }
        let literal = content.get(start..end)?;
        let decoded: String = serde_json::from_str(literal).ok()?;
        (ContentDigest::sha256_bytes(decoded.as_bytes()).to_string() == self.revision)
            .then_some(literal)
    }

    pub fn snippet<'a>(&self, content: &'a str) -> Option<&'a str> {
        self.literal(content)?;
        content
            .get(self.json_start as usize - FILE_BODY_LITERAL_PREFIX.len()..self.json_end as usize)
    }

    /// A cache/restoration fragment retains the exact encoded body and a
    /// separate typed window; the literal is never decoded as instructions.
    pub fn restoration_body(&self, content: &str) -> Option<String> {
        Some(format!(
            "path={}\nrevision={}\n{}",
            serde_json::to_string(&self.path).ok()?,
            self.revision,
            self.snippet(content)?
        ))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BodyPhase {
    Prepared,
    Observed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenderedFileBodies {
    phase: BodyPhase,
    bodies: Vec<RenderedFileBody>,
}

impl RenderedFileBodies {
    pub(crate) fn new(bodies: Vec<RenderedFileBody>, prepared: bool) -> Option<Self> {
        let value = Self {
            phase: if prepared {
                BodyPhase::Prepared
            } else {
                BodyPhase::Observed
            },
            bodies,
        };
        value.is_bounded().then_some(value)
    }
    fn is_bounded(&self) -> bool {
        !self.bodies.is_empty()
            && self.bodies.len() <= MAX_FILE_BODIES
            && self.bodies.iter().all(RenderedFileBody::is_bounded)
            && self
                .bodies
                .iter()
                .map(|body| (body.json_end - body.json_start) as usize)
                .sum::<usize>()
                <= MAX_FILE_BODY_LITERAL_BYTES
            && self.bodies.iter().enumerate().all(|(i, body)| {
                self.bodies[..i].iter().all(|prior| {
                    prior.path != body.path
                        && (prior.json_end
                            <= body.json_start - FILE_BODY_LITERAL_PREFIX.len() as u32
                            || body.json_end
                                <= prior.json_start - FILE_BODY_LITERAL_PREFIX.len() as u32)
                })
            })
    }
    pub(crate) fn confirm_commit(&mut self) {
        if self.is_bounded() {
            self.phase = BodyPhase::Observed;
        }
    }
    pub(crate) fn observations(&self) -> &[RenderedFileBody] {
        if matches!(self.phase, BodyPhase::Observed) && self.is_bounded() {
            &self.bodies
        } else {
            &[]
        }
    }
}

/// Facts must come from the captured dispatcher lane. Prepared mutations,
/// failures, spills and broken spans cannot become complete file exposure.
pub fn observed_file_bodies(
    output: &ToolOutput,
    facts: &ToolExecutionFacts,
) -> Vec<RenderedFileBody> {
    if !output.ok
        || output.artifact_ref.is_some()
        || output.failure_class().is_some()
        || facts.failure_diagnosis().is_some()
        || ["truncated", "window_truncated", "model_content_truncated"]
            .iter()
            .any(|key| {
                output
                    .metadata
                    .get(key)
                    .is_some_and(|v| v.as_bool() != Some(false))
            })
    {
        return Vec::new();
    }
    let bodies = facts.rendered_file_bodies();
    if bodies.iter().any(|body| {
        body.literal(&output.model_content).is_none()
            || !facts.resource_touches().iter().any(|touch| {
                touch.path == body.path && touch.revision.as_deref() == Some(&body.revision)
            })
    }) {
        return Vec::new();
    }
    bodies.to_vec()
}

/// Derive the exposed window of a typed file read from its trusted tool observation.
pub fn file_read_window_from_output(
    output: &crate::ToolOutput,
    touch: &crate::ResourceTouch,
) -> Option<crate::FileBodyWindow> {
    let raw_path = output.metadata.get("path")?.as_str()?;
    if !crate::resource_path_has_exact_identity(raw_path) {
        return None;
    }
    let start_line = output
        .metadata
        .get("start_line")
        .and_then(serde_json::Value::as_u64)
        .and_then(|line| u32::try_from(line).ok());
    let end_line = output
        .metadata
        .get("end_line")
        .and_then(serde_json::Value::as_u64)
        .and_then(|line| u32::try_from(line).ok());
    let covers_file = output
        .metadata
        .get("covers_file")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    // A body clipped after capture no longer spans the range its header
    // declares. The producer reports the window it *tried* to expose;
    // `truncated`/`window_truncated` report the body was cut short, so the
    // interval is downgraded to unproven rather than keeping a whole-file
    // authority it no longer has.
    let clipped = output
        .metadata
        .get("truncated")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
        || output
            .metadata
            .get("window_truncated")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
    if !clipped && start_line.is_none() && end_line.is_none() && !covers_file {
        // No trusted range at all: contribute no interval.
        return None;
    }
    Some(crate::FileBodyWindow {
        path: touch.path.clone(),
        revision: touch.revision.clone(),
        start_line,
        end_line,
        covers_file: !clipped && covers_file,
        complete: !clipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToolFailureClass, sanitize_untrusted_producer_output};
    use serde_json::json;
    fn fixture() -> (ToolOutput, RenderedFileBody) {
        let text = "末尾 \r\n";
        let literal = serde_json::to_string(text).unwrap();
        let content = format!("header\n{FILE_BODY_LITERAL_PREFIX}{literal}");
        let body = RenderedFileBody {
            path: "src/a.txt".into(),
            revision: ContentDigest::sha256_bytes(text.as_bytes()).to_string(),
            json_start: ("header\n".len() + FILE_BODY_LITERAL_PREFIX.len()) as u32,
            json_end: content.len() as u32,
        };
        let output = ToolOutput {
            call_id: "native-edit".into(),
            tool_name: "edit.patch".into(),
            ok: true,
            summary: "prepared".into(),
            model_content: content,
            artifact_ref: None,
            metadata: json!({}),
        };
        (output, body)
    }
    fn facts(body: &RenderedFileBody) -> ToolExecutionFacts {
        ToolExecutionFacts::from_resource_touches([(&body.path, Some(body.revision.clone()))])
            .with_mutation_bound(true)
            .with_verification(false)
            .with_prepared_file_bodies(vec![body.clone()])
    }
    #[test]
    fn prepared_bodies_need_commit_and_exact_final_bytes() {
        let (output, body) = fixture();
        let mut facts = facts(&body);
        assert!(observed_file_bodies(&output, &facts).is_empty());
        facts.confirm_file_bodies_committed();
        assert_eq!(
            observed_file_bodies(&output, &facts).as_slice(),
            std::slice::from_ref(&body)
        );
        assert_eq!(
            body.window().revision.as_deref(),
            Some(body.revision.as_str())
        );
        for mode in 0..4 {
            let mut bad = output.clone();
            match mode {
                0 => bad.model_content.truncate(12),
                1 => bad.model_content.insert(0, 'x'),
                2 => bad.metadata["truncated"] = json!(true),
                _ => bad.ok = false,
            }
            assert!(observed_file_bodies(&bad, &facts).is_empty());
        }
        let mut failed = facts.clone();
        failed = failed.with_failure(crate::RuntimeDiagnosis {
            class: ToolFailureClass::Io,
            hint: "uncertain".into(),
        });
        assert!(observed_file_bodies(&output, &failed).is_empty());
    }
    #[test]
    fn old_facts_and_foreign_producers_do_not_mint_body_observations() {
        let (mut output, body) = fixture();
        let mut facts = facts(&body);
        facts.confirm_file_bodies_committed();
        output.set_native_execution_facts(facts.clone());
        let restored: ToolExecutionFacts =
            serde_json::from_value(serde_json::to_value(&facts).unwrap()).unwrap();
        assert_eq!(observed_file_bodies(&output, &restored), [body]);
        sanitize_untrusted_producer_output(&mut output);
        assert!(output.native_execution_facts().is_none());
        let old: ToolExecutionFacts = serde_json::from_value(
            json!({"resources":[],"may_mutate_workspace":null,"verification":null,"failure":null}),
        )
        .unwrap();
        assert!(old.rendered_file_bodies().is_empty());
    }
    #[test]
    fn unbounded_overlapping_and_mismatched_body_records_fail_closed() {
        let (output, body) = fixture();
        for mode in 0..5 {
            let mut bad = body.clone();
            match mode {
                0 => bad.path = "../outside".into(),
                1 => bad.json_end = u32::MAX,
                2 => bad.revision = ContentDigest::sha256_bytes(b"different").to_string(),
                3 => bad.json_start += 1,
                _ => bad.path = "other.txt".into(),
            }
            let mut facts = facts(&body).with_prepared_file_bodies(vec![bad]);
            facts.confirm_file_bodies_committed();
            assert!(observed_file_bodies(&output, &facts).is_empty());
        }
        let facts = facts(&body).with_prepared_file_bodies(vec![body.clone(), body]);
        assert!(facts.rendered_file_bodies().is_empty());
    }
}
