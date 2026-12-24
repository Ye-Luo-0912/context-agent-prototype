//! Structured suggestions from a read-only child. A line citation can
//! establish what was read, never that the child's interpretation follows.
use super::*;
use agent_contracts::{TaskNoteRequest, TaskNoteScope, schema_profile::parse_arguments_strict};

const MAX_FILES: usize = agent_contracts::MAX_TASK_NOTE_SOURCES;
const MAX_LINES: usize = 128;
const MAX_BYTES: usize = 8192;

pub(crate) fn request() -> ModelMessage {
    let mut msg = ModelMessage::user(concat!(
        "After reading, prefer compact JSON {\"claims\":[[\"path\",1,2,\"finding\"]],\"open\":[\"gap\"]}. ",
        "Use 1-4 claims, each citing 1-3 complete lines you read. Use [] for no gaps. ",
        "For integer rules you may add a probe {\"input_unit\":\"...\",\"output_unit\":\"...\",\"input\":0,\"flag\":false,\"expected\":0} as field probe. ",
        "Only for a reusable lesson you can support without gaps, optionally add ",
        "\"lesson\":{\"text\":\"rule\",\"applies_when\":\"condition\",\"rejected\":\"alternative\"}. ",
        "Avoid copying source or one-off answers."
    ));
    msg.name = Some("research_format".into());
    msg
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    claims: Vec<(String, usize, usize, String)>,
    open: Vec<String>,
    lesson: Option<Lesson>,
    probe: Option<Probe>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Probe {
    pub input_unit: String,
    pub output_unit: String,
    pub input: i64,
    pub flag: bool,
    pub expected: i64,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Lesson {
    pub text: String,
    pub applies_when: String,
    pub rejected: String,
}

impl Lesson {
    pub(crate) fn decision(
        &self,
        id: String,
        paths: Vec<String>,
        attention: Option<agent_contracts::TaskNoteAttention>,
    ) -> TaskNoteRequest {
        TaskNoteRequest::Decision {
            id,
            expected_revision: 0,
            attention,
            scope: TaskNoteScope::Sources,
            text: self.text.clone(),
            applies_when: self.applies_when.clone(),
            rejected: self.rejected.clone(),
            evidence_paths: paths,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Findings {
    pub message: ModelMessage,
    pub lesson: Option<Lesson>,
    pub probe: Option<Probe>,
    pub coverage_only: bool,
    pub fully_cited: bool,
    /// Complete pages only, held for this single packing pass.
    pub whole: BTreeMap<String, String>,
}

fn line(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= 160 && !s.chars().any(char::is_control)
}

pub(crate) struct Progress {
    entries: Vec<(String, Option<String>, ReadState)>,
    failed_reads: usize,
}

enum ReadState {
    Whole,
    Gap(usize),
    Unread,
    Unconfirmed,
}

impl Progress {
    pub(crate) fn message(
        &self,
        visible: &[agent_contracts::FileBodyWindow],
    ) -> Option<ModelMessage> {
        let mut rows = Vec::new();
        for (path, revision, state) in &self.entries {
            let mut parent = "absent";
            for w in visible
                .iter()
                .filter(|w| w.complete && &w.path == path && w.revision.is_some())
            {
                if revision.is_some() && w.revision != *revision {
                    parent = "different_version";
                    break;
                }
                if w.covers_file {
                    parent = "whole";
                } else if parent == "absent" {
                    parent = "partial";
                }
            }
            let (child, first) = match state {
                ReadState::Whole => ("whole", None),
                ReadState::Unread => ("unread", None),
                ReadState::Gap(start) => ("partial", Some(*start)),
                ReadState::Unconfirmed => ("unconfirmed", None),
            };
            rows.push(json!([path, child, first, parent]));
        }
        let text=json!({
            "columns":["path","child","first_child_gap","parent_in_request"],
            "files":rows,"failed_reads":self.failed_reads,
            "guidance":"Compare the two columns separately. Check only gaps relevant to your answer. Coverage does not resolve the child's questions or verify conclusions."
        }).to_string();
        if text.len() > 1024 {
            return None;
        }
        let mut msg = ModelMessage::user(text);
        msg.name = Some("research_coverage".into());
        Some(msg)
    }
}

impl ResearchCoverage {
    pub(super) fn checked_progress(&self, checked: &BTreeMap<String, String>) -> Option<Progress> {
        if self.source_changed || self.allowed_paths.len() > 8 {
            return None;
        }
        let mut entries = Vec::new();
        for path in &self.allowed_paths {
            let Some(source) = self.sources.get(path) else {
                entries.push((path.clone(), None, ReadState::Unread));
                continue;
            };
            let state = checked
                .get(path)
                .and_then(|body| {
                    if !reconstructs(source, body) {
                        return None;
                    }
                    let mut next = 1;
                    for w in &source.windows {
                        if w.start > next {
                            break;
                        }
                        let last = w.end.checked_sub(usize::from(w.partial_line))?;
                        next = next.max(last.checked_add(1)?);
                    }
                    Some(if next > body.lines().count() {
                        ReadState::Whole
                    } else {
                        ReadState::Gap(next)
                    })
                })
                .unwrap_or(ReadState::Unconfirmed);
            entries.push((path.clone(), Some(source.revision.to_string()), state));
        }
        Some(Progress {
            entries,
            failed_reads: self.failed_reads,
        })
    }

    /// Called only when re-reading a child report on the already authorized
    /// path set. Copy nothing beyond an unbroken run of complete lines.
    fn covers(&self, path: &str, start: usize, end: usize) -> bool {
        if self.source_changed || start == 0 || end < start || !self.allowed_paths.contains(path) {
            return false;
        }
        self.sources
            .get(path)
            .is_some_and(|source| source.covers(start, end))
    }

    pub(super) fn collect_findings(
        &self,
        text: &str,
        checked: BTreeMap<String, String>,
    ) -> Option<Findings> {
        // Reconstruct each page boundary too. A stale or inconsistent
        // retained window cannot supply lines outside the authorized page.
        let mut checked = checked;
        checked.retain(|path, body| {
            self.sources
                .get(path)
                .is_some_and(|s| reconstructs(s, body))
        });
        let mut whole = BTreeMap::new();
        if self.allowed_paths.len() == self.sources.len()
            && self.sources.len() <= MAX_FILES
            && self.failed_reads == 0
        {
            for (path, body) in &checked {
                let lines = body.lines().count();
                if lines <= MAX_LINES && body.len() <= MAX_BYTES && self.covers(path, 1, lines) {
                    whole.insert(path.clone(), body.clone());
                }
            }
            if whole.len() != self.sources.len() {
                whole.clear();
            }
        }
        let text = text.trim();
        let format = text
            .strip_prefix("```json\n")
            .and_then(|s| s.strip_suffix("\n```"))
            .unwrap_or(text);
        let parsed = parse_arguments_strict(format)
            .ok()
            .and_then(|v| serde_json::from_value::<Reply>(v).ok());
        let mut lesson = None;
        let mut probe = None;
        let mut fully_cited = false;
        let mut rows = Vec::new();
        let mut paths = BTreeSet::new();
        let mut unresolved = Vec::new();
        let mut rejected = 0usize;
        if let Some(reply) = parsed {
            if !(1..=4).contains(&reply.claims.len())
                || reply.open.len() > 4
                || !reply.open.iter().all(|v| line(v))
            {
                return None;
            }
            for (path, start, end, claim) in reply.claims {
                let quote = (|| {
                    if !line(&claim)
                        || end.checked_sub(start)? > 2
                        || !self.covers(&path, start, end)
                    {
                        return None;
                    }
                    let body = checked.get(&path)?;
                    let excerpt = body
                        .lines()
                        .skip(start - 1)
                        .take(end - start + 1)
                        .collect::<Vec<_>>();
                    if excerpt.len() != end - start + 1 {
                        return None;
                    }
                    let excerpt = excerpt.join("\n");
                    (!excerpt.trim().is_empty() && excerpt.len() <= 256).then_some(excerpt)
                })();
                if let Some(quote) = quote {
                    paths.insert(path.clone());
                    rows.push(json!([path, start, end, claim, quote]));
                } else {
                    rejected += 1;
                }
            }
            unresolved = reply.open;
            if rejected == 0 && !whole.is_empty() && paths.len() == whole.len() {
                probe = reply.probe;
                fully_cited = unresolved.is_empty();
            }
            if fully_cited
                && let Some(proposal) = reply.lesson
                && proposal
                    .decision("candidate".into(), paths.into_iter().collect(), None)
                    .validate()
                    .is_ok()
            {
                lesson = Some(proposal);
            }
        }
        let content=if !rows.is_empty()||rejected!=0 {
            json!({"columns":["path","first","last","child_claim","observed_lines"],"claims":rows,"unsupported_citations":rejected,
                "open":unresolved,"guidance":"Only the cited lines were checked. Test the inference, including exceptions, before relying on it."})
        }else{
            json!({"claims":[],"guidance":"No structured citations could be checked. Treat the report as commentary and identify any missing evidence."})
        }.to_string();
        if content.len() > 1792 {
            return None;
        }
        let mut message = ModelMessage::user(content);
        message.name = Some("research_evidence".into());
        Some(Findings {
            message,
            lesson,
            probe,
            coverage_only: text.is_empty(),
            fully_cited,
            whole,
        })
    }
}

fn reconstructs(source: &SourceRecord, body: &str) -> bool {
    !source.windows.is_empty()
        && source.windows.iter().all(|w| {
            w.start > 0
                && w.lines_requested > 0
                && read_page(body, w.start, w.lines_requested).is_some_and(|(got, _, _)| got == *w)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> (ResearchCoverage, BTreeMap<String, String>) {
        let path = "r.py".to_string();
        let body = "one\ntwo\nthree\n".to_string();
        let coverage = ResearchCoverage {
            allowed_paths: BTreeSet::from([path.clone()]),
            failed_reads: 0,
            source_changed: false,
            sources: BTreeMap::from([(
                path.clone(),
                SourceRecord {
                    revision: ContentDigest::sha256_bytes(body.as_bytes()),
                    windows: BTreeSet::from([SourceWindow {
                        start: 1,
                        end: 3,
                        lines_requested: 3,
                        partial_line: false,
                    }]),
                },
            )]),
        };
        (coverage, BTreeMap::from([(path, body)]))
    }
    #[test]
    fn coverage_keeps_missing_pages_and_versions_separate_from_parent_reads() {
        let (mut coverage, mut bodies) = sample();
        coverage.allowed_paths.insert("s.py".into());
        let path = "r.py".to_owned();
        let w = SourceWindow {
            start: 1,
            end: 1,
            lines_requested: 1,
            partial_line: false,
        };
        let rev = coverage.sources[&path].revision.to_string();
        coverage.sources.get_mut(&path).unwrap().windows = BTreeSet::from([
            w,
            SourceWindow {
                start: 3,
                end: 3,
                ..w
            },
        ]);
        let parent = agent_contracts::FileBodyWindow {
            path: path.clone(),
            revision: Some(rev),
            start_line: Some(1),
            end_line: Some(3),
            complete: true,
            covers_file: true,
        };
        let show = |c: &ResearchCoverage,
                    b: &BTreeMap<String, String>,
                    v: &[agent_contracts::FileBodyWindow]|
         -> Value {
            serde_json::from_str(&c.checked_progress(b).unwrap().message(v).unwrap().content)
                .unwrap()
        };
        let data = show(&coverage, &bodies, std::slice::from_ref(&parent));
        assert_eq!(
            data["files"],
            json!([
                ["r.py", "partial", 2, "whole"],
                ["s.py", "unread", null, "absent"]
            ])
        );
        coverage
            .sources
            .get_mut(&path)
            .unwrap()
            .windows
            .insert(SourceWindow {
                start: 2,
                end: 2,
                ..w
            });
        let data = show(
            &coverage,
            &bodies,
            &[agent_contracts::FileBodyWindow {
                revision: Some("different".into()),
                ..parent
            }],
        );
        assert_eq!(
            data["files"][0],
            json!(["r.py", "whole", null, "different_version"])
        );
        bodies.clear();
        assert_eq!(show(&coverage, &bodies, &[])["files"][0][1], "unconfirmed");
        coverage.source_changed = true;
        assert!(coverage.checked_progress(&bodies).is_none());
    }

    #[test]
    fn a_clipped_line_or_unreconstructible_page_never_becomes_coverage() {
        let (mut c, mut b) = sample();
        let raw = format!("one\n{}\nthird", "z".repeat(MAX_PAGE_BYTES + 1));
        let (w, _, _) = read_page(&raw, 1, 3).unwrap();
        assert!(w.partial_line);
        let source = c.sources.get_mut("r.py").unwrap();
        source.windows = BTreeSet::from([w]);
        source.revision = ContentDigest::sha256_bytes(raw.as_bytes());
        b.insert("r.py".into(), raw);
        let msg = c.checked_progress(&b).unwrap().message(&[]).unwrap();
        let data: Value = serde_json::from_str(&msg.content).unwrap();
        assert_eq!(data["files"][0], json!(["r.py", "partial", 2, "absent"]));
        assert!(!msg.content.contains("third"));
        c.sources.get_mut("r.py").unwrap().windows = BTreeSet::from([SourceWindow {
            partial_line: false,
            ..w
        }]);
        let msg = c.checked_progress(&b).unwrap().message(&[]).unwrap();
        assert!(msg.content.contains("unconfirmed"));
    }

    #[test]
    fn cites_only_covered_lines_and_never_treats_claims_as_authority() {
        let (mut c, b) = sample();
        let answer = json!({"claims":[["r.py",2,3,"claim"]],"open":[],"lesson":{"text":"rule","applies_when":"condition","rejected":"other"}});
        let reply = c.collect_findings(&answer.to_string(), b.clone()).unwrap();
        let rows: Value = serde_json::from_str(&reply.message.content).unwrap();
        assert_eq!(rows["claims"][0][4], "two\nthree");
        assert!(reply.lesson.is_some());
        c.sources.get_mut("r.py").unwrap().windows = BTreeSet::from([SourceWindow {
            start: 1,
            end: 3,
            lines_requested: 3,
            partial_line: true,
        }]);
        let reply = c.collect_findings(&answer.to_string(), b.clone()).unwrap();
        assert!(
            reply.whole.is_empty()
                && reply.lesson.is_none()
                && !reply.message.content.contains("three")
        );
        let mut outside = answer.clone();
        outside["claims"][0][0] = json!("other");
        assert!(
            c.collect_findings(&outside.to_string(), b)
                .unwrap()
                .lesson
                .is_none()
        );
    }
}
