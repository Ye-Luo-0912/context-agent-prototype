//! Typed objectives on the existing read-only research child. Coverage,
//! checked excerpts and the child's opinion remain independent signals.
use super::*;
use agent_contracts::{
    GuideRange, ResearchIntent, ResearchReview, schema_profile::parse_arguments_strict,
};

const MAX_REVIEW_BYTES: usize = 2048;
mod fields;
pub(crate) use fields::CitedAnswers;
mod independent;
pub(crate) use independent::number_child_pages;

pub(crate) fn offer(spec: &mut ToolSpec, one_slot: bool) {
    let props = &mut spec.input_schema["properties"];
    props["gaps_only"]["description"] = json!(
        "Skip visible whole files, or covered targets for collect. Omit for independent or challenge."
    );
    props["review"] = schema();
    props["max_decisions"]["minimum"] = json!(1);
    props["max_decisions"]["description"] = json!("At least 2, or 1 for collect.");
    if one_slot {
        props["max_decisions"]["maximum"] = json!(1);
        props["max_decisions"]["description"] =
            json!("One read batch. No independent report fits.");
        props["review"]["properties"]["intent"]["enum"] = json!(["collect"]);
        props["review"]["description"] = json!(
            "One read batch only. Choose collect with one 1-3 line target per path, up to four paths."
        );
        props["paths"]["maxItems"] = json!(4);
        spec.input_schema["required"] = json!(["question", "paths", "review"]);
        spec.description="Only one child decision remains. Collect the named lines in one read batch or skip. Call alone.".into();
    } else {
        props["review"]["required"] = json!(["intent"]);
        props["review"]["description"] = json!(
            "Independent: omit targets to let the child locate evidence in 1-4 files. Otherwise select 1-3 lines in each file. Only challenge takes a hypothesis. Collect requires targets."
        );
        props["parent_answer"] = json!({
            "type":"string","minLength":1,"maxLength":192,
            "description":"Independent only. Your tentative answer for later comparison, withheld from the child."
        });
        spec.description =
            "Optional read-only child. Call alone with a question and paths from research_scope."
                .into();
    }
}

fn schema() -> Value {
    json!({
        "type":"object","additionalProperties":false,"required":["intent","targets"],
        "description":"One 1-3 line target per file. Collect reads only. Use a neutral question for independent, a hypothesis only for challenge.",
        "properties":{
            "intent":{"type":"string","enum":["collect","challenge","independent"]},
            "hypothesis":{"type":"string","minLength":1,"maxLength":192},
            "targets":{"type":"array","minItems":1,"maxItems":4,
                "items":{"type":"object","required":["path","start_line","end_line"],
                    "additionalProperties":false,"properties":{
                        "path":{"type":"string","maxLength":MAX_PATH_BYTES},
                        "start_line":{"type":"integer","minimum":1},
                        "end_line":{"type":"integer","minimum":1,"description":"Inclusive. Use start_line, start_line + 1 or start_line + 2."}
                    }
                }
            }
        }
    })
}

fn named(name: &str, content: String) -> ModelMessage {
    let mut msg = ModelMessage::user(content);
    msg.name = Some(name.into());
    msg
}

/// A pricing probe only. The actual optional card is separately priced
/// against the packed parent and its transport before it can be included.
pub(crate) fn reserve(g: &ResearchReview) -> ModelMessage {
    if g.child_selects_targets() {
        // The actual quotes are unknown until the child returns. Never
        // budget a free handoff on the basis of an empty target list.
        return named("research_check", "x".repeat(MAX_REVIEW_BYTES));
    }
    let basis = json!(g).to_string();
    let room = (basis.len() + 384 + 256 * g.targets.len()).min(MAX_REVIEW_BYTES);
    named("research_check", "x".repeat(room))
}

impl ResearchHistory {
    pub(crate) fn collection_complete(&self, goal: &ResearchReview) -> bool {
        self.coverage.collection_complete(goal)
    }

    pub(crate) fn review_goal(
        &self,
        goal: &ResearchReview,
        read_tool: &str,
        slots: usize,
        file_numbers: bool,
    ) -> ModelMessage {
        let guidance = match goal.intent {
            ResearchIntent::Collect => "Batch remaining targets. No interpretation required.",
            ResearchIntent::Independent => {
                return independent::goal(goal, read_tool, slots, &self.coverage, file_numbers);
            }
            ResearchIntent::Challenge => {
                "Try to disprove the hypothesis. Inspect the targets and relevant exceptions independently. Finish with JSON {\"verdict\":\"supports|contradicts|unresolved\",\"claims\":[[\"path\",1,2,\"reason\"]],\"open\":[]}. Cite 1-3 complete lines per claim. State gaps."
            }
        };
        let mut data = json!({
            "intent":goal.intent,"hypothesis":goal.hypothesis,
            "read_tool":read_tool,"guidance":guidance,
        });
        if slots == 1 && goal.intent == ResearchIntent::Collect && self.coverage.failed_reads == 0 {
            data["batch_arguments"] = Value::Array(self.coverage.last_batch(goal));
        } else {
            data["columns"] = json!(["path", "first", "last", "already_read"]);
            data["targets"] = Value::Array(
                goal.targets
                    .iter()
                    .map(|r| {
                        json!([
                            r.path,
                            r.start_line,
                            r.end_line,
                            self.coverage.covers_target(r)
                        ])
                    })
                    .collect(),
            );
        }
        named("research_goal", data.to_string())
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Verdict {
    Supports,
    Contradicts,
    Unresolved,
}

pub(super) struct Targets<'a> {
    goal: &'a ResearchReview,
    entries: Vec<(&'static str, Option<String>)>,
}

/// Ephemeral proof of which revalidated target excerpts this particular
/// card carries. Never reconstruct it from display strings or a checkpoint.
pub(crate) struct ReviewCard {
    pub message: ModelMessage,
    pub quoted: Vec<GuideRange>,
    pub includes_claims: bool,
    /// None for collection without a requested interpretation. This tracks
    /// completeness of the visible report only, never its correctness.
    pub complete_report: Option<bool>,
    pub answers: Option<CitedAnswers>,
}

// Require an actual line span even on a whole-file page. A request past
// EOF is unresolved. Neither a pointer nor a different revision covers it.
fn parent_has_line(
    path: &str,
    line: u32,
    revision: &str,
    visible: &[agent_contracts::FileBodyWindow],
) -> bool {
    visible
        .iter()
        .take(agent_contracts::MAX_VISIBLE_BODY_WINDOWS)
        .any(|w| {
            w.path == path
                && w.complete
                && w.revision.as_deref() == Some(revision)
                && w.start_line.is_some_and(|n| n > 0 && n <= line)
                && w.end_line.is_some_and(|n| n >= line)
        })
}

pub(crate) fn parent_covers_target(
    target: &GuideRange,
    revision: &str,
    visible: &[agent_contracts::FileBodyWindow],
) -> bool {
    target.valid()
        && revision.parse::<ContentDigest>().is_ok()
        && (target.start_line..=target.end_line)
            .all(|line| parent_has_line(&target.path, line, revision, visible))
}

impl ResearchCoverage {
    pub(crate) fn only_quoted_targets(&self, goal: &ResearchReview, shown: &[GuideRange]) -> bool {
        self.collection_complete(goal)
            && goal.targets == shown
            && self.allowed_paths.len() == shown.len()
            && self.sources.len() == shown.len()
            && shown.iter().all(|r| {
                self.sources.get(&r.path).is_some_and(|s| {
                    s.windows.len() == 1
                        && s.windows.first().is_some_and(|w| {
                            !w.partial_line
                                && w.start == r.start_line as usize
                                && w.end == r.end_line as usize
                        })
                })
            })
    }

    /// At most three lines per target. Remove already observed edges.
    /// Split an interior gap only when the four-call batch can still
    /// represent every file. All calls remain subject to Core admission.
    fn last_batch(&self, goal: &ResearchReview) -> Vec<Value> {
        if self.source_changed {
            return Vec::new();
        }
        let mut exact = Vec::new();
        let mut bounded = Vec::new();
        for r in &goal.targets {
            if !r.valid() || !self.allowed_paths.contains(&r.path) {
                continue;
            }
            let source = self.sources.get(&r.path);
            let lines = (r.start_line..=r.end_line)
                .filter(|n| !source.is_some_and(|s| s.covers(*n as usize, *n as usize)))
                .collect::<Vec<_>>();
            let (Some(&lo), Some(&hi)) = (lines.first(), lines.last()) else {
                continue;
            };
            let call =
                |start: u32, n: u32| json!({"path":r.path,"start_line":start,"line_count":n});
            bounded.push(call(lo, hi - lo + 1));
            if lines.len() as u32 == hi - lo + 1 {
                exact.push(call(lo, hi - lo + 1));
            } else {
                exact.extend(lines.iter().map(|&n| call(n, 1)));
            }
        }
        if exact.len() <= MAX_BATCH_CALLS {
            exact
        } else {
            bounded
        }
    }

    pub(crate) fn can_suggest_targets(&self) -> bool {
        !self.source_changed && self.failed_reads == 0 && self.has_reads()
    }

    /// A target position is untrusted, even after a sibling page was
    /// revalidated. Return only the intervals not accounted for by the
    /// quoted handoff or complete same-version windows in this parent request.
    pub(crate) fn missing_for_parent(
        &self,
        goal: &ResearchReview,
        quoted: &[GuideRange],
        visible: &[agent_contracts::FileBodyWindow],
        current: impl Fn(&str) -> Option<String>,
    ) -> Vec<GuideRange> {
        let mut result = Vec::<GuideRange>::new();
        if !self.can_suggest_targets() {
            return result;
        }
        for r in &goal.targets {
            if !r.valid() || !self.allowed_paths.contains(&r.path) {
                continue;
            }
            let source = self.sources.get(&r.path);
            let previous = source.map(|s| s.revision.to_string());
            let parent = current(&r.path);
            if let (Some(a), Some(b)) = (&previous, &parent)
                && a != b
            {
                continue;
            }
            let revision = previous.or(parent);
            if quoted.contains(r) && self.covers_target(r) {
                continue;
            }
            for line in r.start_line..=r.end_line {
                if revision
                    .as_deref()
                    .is_some_and(|rev| parent_has_line(&r.path, line, rev, visible))
                {
                    continue;
                }
                if let Some(last) = result.last_mut()
                    && last.path == r.path
                    && last.end_line.checked_add(1) == Some(line)
                {
                    last.end_line = line;
                } else {
                    result.push(GuideRange {
                        path: r.path.clone(),
                        start_line: line,
                        end_line: line,
                    });
                }
            }
        }
        result
    }

    fn covers_target(&self, r: &GuideRange) -> bool {
        r.valid()
            && !self.source_changed
            && self.allowed_paths.contains(&r.path)
            && self
                .sources
                .get(&r.path)
                .is_some_and(|s| s.covers(r.start_line as usize, r.end_line as usize))
    }

    pub(super) fn collection_complete(&self, goal: &ResearchReview) -> bool {
        goal.intent == ResearchIntent::Collect
            && self.failed_reads == 0
            && !goal.targets.is_empty()
            && goal.targets.iter().all(|r| self.covers_target(r))
    }

    pub(super) fn checked_targets<'a>(
        &self,
        goal: &'a ResearchReview,
        checked: &BTreeMap<String, String>,
    ) -> Targets<'a> {
        let entries = goal
            .targets
            .iter()
            .map(|r| {
                if !self.covers_target(r) {
                    return ("missing", None);
                }
                let Some(body) = checked.get(&r.path) else {
                    return ("unconfirmed", None);
                };
                if !findings::reconstructs(&self.sources[&r.path], body) {
                    return ("unconfirmed", None);
                }
                let n = (r.end_line - r.start_line + 1) as usize;
                let lines = body
                    .lines()
                    .skip(r.start_line as usize - 1)
                    .take(n)
                    .collect::<Vec<_>>();
                if lines.len() != n {
                    return ("unconfirmed", None);
                }
                let excerpt = lines.join("\n");
                if excerpt.len() > 256 || excerpt.trim().is_empty() {
                    return ("read_no_excerpt", None);
                }
                ("read", Some(excerpt))
            })
            .collect();
        Targets { goal, entries }
    }

    pub(super) fn review_findings(
        &self,
        text: &str,
        checked: BTreeMap<String, String>,
        goal: Option<&ResearchReview>,
    ) -> (Option<findings::Findings>, Option<Verdict>) {
        let Some(goal) = goal else {
            return (self.collect_findings(text, checked), None);
        };
        let stripped = text.trim();
        let raw = stripped
            .strip_prefix("```json\n")
            .and_then(|v| v.strip_suffix("\n```"))
            .unwrap_or(stripped);
        let mut record = parse_arguments_strict(raw).ok();
        let verdict = record
            .as_mut()
            .and_then(Value::as_object_mut)
            .and_then(|v| v.remove("verdict"))
            .and_then(|v| serde_json::from_value::<Verdict>(v).ok())
            .filter(|_| goal.intent == ResearchIntent::Challenge);
        let mut findings =
            self.collect_findings(&record.unwrap_or(Value::Null).to_string(), checked);
        // Targeted analysis is scoped to the parent's question. Never infer a
        // reusable lesson from a partial check, even with perfect citations.
        if let Some(f) = &mut findings {
            f.whole.clear();
            f.lesson = None;
            f.probe = None;
            f.fully_cited = false;
        }
        (findings, verdict)
    }
}

impl Targets<'_> {
    pub(super) fn message(
        &self,
        verdict: Option<Verdict>,
        findings: Option<&findings::Findings>,
    ) -> Option<ReviewCard> {
        let mut all_cited = true;
        let mut excerpts = true;
        let mut rows = Vec::new();
        let mut included = Vec::new();
        for (r, (state, quote)) in self.goal.targets.iter().zip(&self.entries) {
            let cited = quote.is_some()
                && findings.is_some_and(|f| {
                    (r.start_line..=r.end_line).all(|n| {
                        f.cited_ranges.iter().any(|(path, lo, hi)| {
                            path == &r.path && (*lo..=*hi).contains(&(n as usize))
                        })
                    })
                });
            all_cited &= cited;
            excerpts &= quote.is_some();
            included.push(quote.as_ref().map(|q| json!(q).to_string().len()));
            rows.push(json!([
                r.path,
                r.start_line,
                r.end_line,
                state,
                cited,
                quote
            ]));
        }
        let has_gaps = findings.is_none_or(|f| f.has_gaps);
        let reviewed = all_cited
            && !has_gaps
            && matches!(verdict, Some(Verdict::Supports | Verdict::Contradicts));
        let mut data = json!({
            "intent":self.goal.intent,"hypothesis":self.goal.hypothesis,"child_verdict":verdict,
            "all_excerpts":excerpts,"cited_verdict":reviewed,
            "columns":["path","first","last","child_read","cited","observed_lines"],"targets":rows,
            "guidance":"Only quoted lines were checked. Evaluate any opinion independently. Excerpts do not count as parent reads."
        });
        if self.goal.intent == ResearchIntent::Collect {
            data["guidance"] = json!(
                "Collection supplied source lines only. No independent judgment was made. Report that limit if relevant."
            );
        }
        // When framing or JSON escaping consumes the allowance, preserve
        // as many complete quotes as possible. Never cut a line to fit.
        let mut content = data.to_string();
        while content.len() > MAX_REVIEW_BYTES {
            let (i, _) = included
                .iter()
                .enumerate()
                .filter_map(|(i, n)| n.map(|n| (i, n)))
                .max_by_key(|(_, n)| *n)?;
            included[i] = None;
            let row = &mut data["targets"][i];
            row[3] = json!("read_no_excerpt");
            row[4] = json!(false);
            row[5] = Value::Null;
            data["all_excerpts"] = json!(false);
            data["cited_verdict"] = json!(false);
            content = data.to_string();
        }
        Some(ReviewCard {
            complete_report: (self.goal.intent != ResearchIntent::Collect)
                .then(|| reviewed && included.iter().all(Option::is_some)),
            message: named("research_check", content),
            includes_claims: false,
            answers: None,
            quoted: self
                .goal
                .targets
                .iter()
                .zip(included)
                .filter_map(|(r, n)| n.map(|_| r.clone()))
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(intent: ResearchIntent) -> ResearchRequest {
        ResearchRequest {
            question: "Check the deployment.".into(),
            paths: vec!["state.py".into()],
            parent_answer: None,
            max_decisions: Some(3),
            gaps_only: None,
            review: Some(ResearchReview {
                intent,
                hypothesis: (intent == ResearchIntent::Challenge)
                    .then(|| "Both modes agree.".into()),
                targets: vec![GuideRange {
                    path: "state.py".into(),
                    start_line: 2,
                    end_line: 3,
                }],
            }),
        }
    }
    fn sample() -> (ResearchCoverage, BTreeMap<String, String>) {
        let path = "state.py".to_string();
        let body = "one\ntwo\nthree\nfour".to_string();
        let coverage = ResearchCoverage {
            allowed_paths: BTreeSet::from([path.clone()]),
            failed_reads: 0,
            source_changed: false,
            sources: BTreeMap::from([(
                path.clone(),
                SourceRecord {
                    revision: ContentDigest::sha256_bytes(body.as_bytes()),
                    windows: BTreeSet::from([
                        read_page(&body, 2, 1).unwrap().0,
                        read_page(&body, 3, 1).unwrap().0,
                    ]),
                },
            )]),
        };
        (coverage, BTreeMap::from([(path, body)]))
    }

    #[test]
    fn child_selects_only_when_the_parent_omits_independent_targets() {
        let mut r = request(ResearchIntent::Independent);
        r.review.as_mut().unwrap().targets.clear();
        r.validate().unwrap();
        let raw = serde_json::to_value(&r).unwrap();
        assert_eq!(raw["review"], json!({"intent":"independent"}));
        assert_eq!(
            serde_json::from_value::<ResearchRequest>(raw.clone()).unwrap(),
            r
        );
        let mut invalid = raw.clone();
        invalid["review"]["targets"] = json!([]);
        assert!(serde_json::from_value::<ResearchRequest>(invalid).is_err());
        for intent in [ResearchIntent::Collect, ResearchIntent::Challenge] {
            let mut other = request(intent);
            other.review.as_mut().unwrap().targets.clear();
            assert!(other.validate().is_err());
        }
        for case in 0..4 {
            let mut bad = r.clone();
            match case {
                0 => bad.gaps_only = Some(true),
                1 => bad.max_decisions = Some(1),
                2 => bad.review.as_mut().unwrap().hypothesis = Some("Do not send".into()),
                _ => bad.paths = (1..=5).map(|n| format!("{n}.py")).collect(),
            }
            assert!(bad.validate().is_err());
        }
    }

    #[test]
    fn chosen_targets_need_complete_covered_spans_for_the_exact_file_set() {
        let (mut coverage, _) = sample();
        let mut goal = request(ResearchIntent::Independent).review.unwrap();
        goal.targets.clear();
        let shape = |c: Value| ResearchReport::Final(json!({"claims":c,"open":[]}).to_string());
        let ok = shape(json!([["state.py", 2, 2, "one line"]]));
        let picked = coverage.resolve_review(&goal, &ok).unwrap();
        assert_eq!(picked.targets[0].start_line, 2);
        assert!(goal.targets.is_empty());
        for c in [
            json!([]),
            json!([["state.py", 1, 1, "unread"]]),
            json!([["foreign.py", 2, 2, "outside"]]),
            json!([["state.py", 2, 1, "reversed"]]),
            json!([["state.py", 2, 2, "x"], ["state.py", 2, 2, "y"]]),
        ] {
            assert!(coverage.resolve_review(&goal, &shape(c)).is_none());
        }
        coverage.source_changed = true;
        assert!(coverage.resolve_review(&goal, &ok).is_none());
        coverage.source_changed = false;
        coverage.allowed_paths.insert("other.py".into());
        assert!(coverage.resolve_review(&goal, &ok).is_none());
    }

    #[test]
    fn suggestions_subtract_only_matching_complete_lines_and_never_invent_eof() {
        let (mut coverage, _) = sample();
        let mut goal = request(ResearchIntent::Collect).review.unwrap();
        goal.targets[0].start_line = 3;
        goal.targets[0].end_line = 5;
        let file = "state.py";
        let revision = coverage.sources[file].revision.to_string();
        let page = agent_contracts::FileBodyWindow {
            path: file.into(),
            revision: Some(revision.clone()),
            start_line: Some(1),
            end_line: Some(4),
            covers_file: true,
            complete: true,
        };
        let remaining = |c: &ResearchCoverage, w: &agent_contracts::FileBodyWindow| {
            c.missing_for_parent(&goal, &[], std::slice::from_ref(w), |_| {
                Some(revision.clone())
            })
            .into_iter()
            .map(|r| (r.start_line, r.end_line))
            .collect::<Vec<_>>()
        };
        assert_eq!(remaining(&coverage, &page), [(5, 5)]);
        for bad in [
            agent_contracts::FileBodyWindow {
                revision: Some("stale".into()),
                ..page.clone()
            },
            agent_contracts::FileBodyWindow {
                complete: false,
                ..page.clone()
            },
            agent_contracts::FileBodyWindow {
                path: "other".into(),
                ..page.clone()
            },
        ] {
            // The child saw line 3 but could not quote the full target.
            assert_eq!(remaining(&coverage, &bad), [(3, 5)]);
        }
        assert!(
            coverage
                .missing_for_parent(&goal, &[], &[], |_| Some("changed".into()))
                .is_empty()
        );
        coverage.failed_reads = 1;
        assert!(remaining(&coverage, &page).is_empty());
        coverage.failed_reads = 0;
        coverage.source_changed = true;
        assert!(remaining(&coverage, &page).is_empty());
    }

    #[test]
    fn independent_review_requires_time_for_a_report_and_no_suggested_conclusion() {
        let mut trial = request(ResearchIntent::Independent);
        trial.max_decisions = Some(2);
        assert!(trial.validate().is_ok());
        assert!(!trial.collection_only());
        trial.gaps_only = Some(true);
        assert!(trial.validate().is_err());
        trial.gaps_only = Some(false);
        trial.max_decisions = Some(1);
        assert!(trial.validate().is_err());
        trial.max_decisions = Some(2);
        trial.review.as_mut().unwrap().hypothesis = Some("Decide in favor of A".into());
        assert!(trial.validate().is_err());
    }

    #[test]
    fn provisional_answer_is_validated_before_selecting_a_blind_child_scope() {
        let mut trial = request(ResearchIntent::Independent);
        let config = ResearchConfig::new(ResearchMode::Sequential, trial.paths.clone())
            .unwrap()
            .with_model_dispatch(true);
        let baseline = config.select(trial.clone()).unwrap();
        assert!(json!(&trial).get("parent_answer").is_none());
        trial.parent_answer = Some("CANDIDATE_DO_NOT_FORWARD".into());
        let blind = config.select(trial.clone()).unwrap();
        assert_eq!(baseline, blind);
        assert!(
            !json!(blind)
                .to_string()
                .contains("CANDIDATE_DO_NOT_FORWARD")
        );
        for bad in [" ".into(), "line\nbreak".into(), "x".repeat(193)] {
            trial.parent_answer = Some(bad);
            assert!(config.select(trial.clone()).is_err());
        }
        for review in [
            None,
            request(ResearchIntent::Collect).review,
            request(ResearchIntent::Challenge).review,
        ] {
            trial.review = review;
            trial.parent_answer = Some("unavailable".into());
            assert!(config.select(trial.clone()).is_err());
        }
    }

    #[test]
    fn independent_claims_require_unique_target_identity_and_current_complete_lines() {
        let (coverage, checked) = sample();
        let goal = request(ResearchIntent::Independent).review.unwrap();
        let entry = coverage.checked_targets(&goal, &checked);
        let claim = json!({"claims":[["state.py",2,3,"interpretation"]],"open":[]}).to_string();
        let card = entry.independent(Some(&claim), true).unwrap();
        assert!(card.includes_claims);
        assert_eq!(card.quoted, goal.targets);
        let complete = |msg: ReviewCard| {
            serde_json::from_str::<Value>(&msg.message.content).unwrap()["report_complete"] == true
        };
        assert!(complete(card));
        assert!(!complete(entry.independent(Some(&claim), false).unwrap()));
        let stale = coverage
            .checked_targets(&goal, &BTreeMap::new())
            .independent(Some(&claim), true)
            .unwrap();
        assert!(stale.quoted.is_empty() && !stale.includes_claims);
        assert!(!stale.message.content.contains("interpretation"));
        for invalid in [
            r#"{"claims":[["state.py",2,3,"fake"]],"open":[],"open":[]}"#,
            r#"{"claims":[["state.py",2,2,"fake"]],"open":[]}"#,
            r#"{"claims":[["state.py",2,3,"fake"]],"open":[],"verdict":"supports"}"#,
        ] {
            let card = entry.independent(Some(invalid), true).unwrap();
            assert!(!card.includes_claims && !card.message.content.contains("fake"));
            assert_eq!(card.quoted, goal.targets);
        }
    }

    #[test]
    fn extra_narrow_claims_are_separate_from_complete_checked_findings() {
        let (c, b) = sample();
        let goal = request(ResearchIntent::Independent).review.unwrap();
        let view = c.checked_targets(&goal, &b);
        let full = json!(["state.py", 2, 3, "whole target"]);
        let part = json!(["state.py", 3, 3, "unchecked subrange"]);
        let valid = json!({"claims":[part,full,part],"open":[]}).to_string();
        let result = view.independent(Some(&valid), true).unwrap();
        let card: Value = serde_json::from_str(&result.message.content).unwrap();
        assert_eq!(card["findings"], json!(["whole target"]));
        assert_eq!(card["omitted_findings"], 2);
        assert_eq!(card["all_targets_cited"], true);
        assert_eq!(card["report_complete"], false);
        assert!(!result.message.content.contains("unchecked subrange"));
        for claims in [
            json!([full, full]),
            json!([full, ["state.py", 1, 3, "outside"]]),
            json!([full, ["state.py", 3, 2, "reversed"]]),
            json!([full, part, part, part, part]),
        ] {
            let text = json!({"claims":claims,"open":[]}).to_string();
            assert!(!view.independent(Some(&text), true).unwrap().includes_claims);
        }
    }

    #[test]
    fn independent_budget_drops_analysis_before_source_and_never_splits_a_quote() {
        let mut goal = request(ResearchIntent::Independent).review.unwrap();
        goal.targets = (0..4)
            .map(|i| GuideRange {
                path: format!("file-{i}.rs"),
                start_line: 1,
                end_line: 1,
            })
            .collect();
        let claims: Vec<_> = goal
            .targets
            .iter()
            .map(|t| json!([t.path, 1, 1, "解".repeat(160)]))
            .collect();
        let text = json!({"claims":claims,"open":["unresolved"]}).to_string();
        let quoted = "\\".repeat(254);
        let entry = Targets {
            goal: &goal,
            entries: vec![("read", Some(quoted.clone())); 4],
        };
        let result = entry.independent(Some(&text), true).unwrap();
        assert!(result.message.content.len() <= MAX_REVIEW_BYTES);
        let data: Value = serde_json::from_str(&result.message.content).unwrap();
        assert!(!result.includes_claims);
        assert!(data["all_excerpts"] == false && data["all_targets_cited"] == false);
        assert!(!result.quoted.is_empty() && result.quoted.len() < 4);
        for (r, row) in goal.targets.iter().zip(data["targets"].as_array().unwrap()) {
            assert_eq!(result.quoted.contains(r), row[5] == quoted);
            assert_eq!(row[4], false);
        }
    }

    #[test]
    fn goals_are_strict_and_cannot_expand_the_source_set() {
        let mut trial = request(ResearchIntent::Challenge);
        assert!(trial.validate().is_ok());
        trial.gaps_only = Some(true);
        assert!(trial.validate().is_err());
        trial.gaps_only = Some(false);
        trial.review.as_mut().unwrap().hypothesis = Some("a\nb".into());
        assert!(trial.validate().is_err());
        trial.review.as_mut().unwrap().hypothesis = None;
        assert!(trial.validate().is_err());
        let mut collect = request(ResearchIntent::Collect);
        assert!(collect.validate().is_ok());
        collect.max_decisions = Some(1);
        assert!(collect.validate().is_ok());
        let mut challenge = request(ResearchIntent::Challenge);
        challenge.max_decisions = Some(1);
        assert!(challenge.validate().is_err());
        challenge.review = None;
        assert!(challenge.validate().is_err());
        let old: ResearchRequest =
            serde_json::from_value(json!({"question":"inspect","paths":["state.py"]})).unwrap();
        assert!(old.review.is_none() && serde_json::to_value(old).unwrap().get("review").is_none());
        let target = collect.review.as_ref().unwrap().targets[0].clone();
        for (path, first, last) in [
            ("other", 2, 3),
            ("state.py", 0, 1),
            ("state.py", 3, 2),
            ("state.py", 1, 4),
        ] {
            collect.review.as_mut().unwrap().targets[0] = GuideRange {
                path: path.into(),
                start_line: first,
                end_line: last,
            };
            assert!(collect.validate().is_err());
        }
        collect.paths.push("other".into());
        collect.review.as_mut().unwrap().targets = vec![target.clone(), target];
        assert!(collect.validate().is_err());
    }

    #[test]
    fn only_a_complete_exact_quoted_collect_can_replace_file_progress() {
        let (mut coverage, _) = sample();
        let review = request(ResearchIntent::Collect).review.unwrap();
        assert!(!coverage.only_quoted_targets(&review, &review.targets));
        coverage.sources.get_mut("state.py").unwrap().windows =
            BTreeSet::from([read_page("one\ntwo\nthree\nfour", 2, 2).unwrap().0]);
        assert!(coverage.only_quoted_targets(&review, &review.targets));
        assert!(!coverage.only_quoted_targets(&review, &[]));
        let challenge = request(ResearchIntent::Challenge).review.unwrap();
        assert!(!coverage.only_quoted_targets(&challenge, &challenge.targets));
        coverage.failed_reads = 1;
        assert!(!coverage.only_quoted_targets(&review, &review.targets));
    }

    #[test]
    fn disjoint_pages_must_jointly_cover_the_target_at_one_current_version() {
        let r = &request(ResearchIntent::Collect).review.unwrap().targets[0];
        let digest = ContentDigest::sha256_bytes(b"file").to_string();
        let page = |n| agent_contracts::FileBodyWindow {
            path: r.path.clone(),
            revision: Some(digest.clone()),
            start_line: Some(n),
            end_line: Some(n),
            complete: true,
            covers_file: false,
        };
        assert!(parent_covers_target(r, &digest, &[page(3), page(2)]));
        assert!(!parent_covers_target(r, &digest, &[page(2), page(4)]));
        for bad in [
            agent_contracts::FileBodyWindow {
                complete: false,
                ..page(3)
            },
            agent_contracts::FileBodyWindow {
                revision: None,
                ..page(3)
            },
            agent_contracts::FileBodyWindow {
                revision: Some("old".into()),
                ..page(3)
            },
            agent_contracts::FileBodyWindow {
                path: "different".into(),
                ..page(3)
            },
            agent_contracts::FileBodyWindow {
                covers_file: true,
                ..page(2)
            },
        ] {
            assert!(!parent_covers_target(r, &digest, &[page(2), bad]));
        }
    }

    #[test]
    fn last_batch_uses_the_unseen_edges_without_losing_other_files() {
        let (mut coverage, _) = sample();
        let mut goal = request(ResearchIntent::Collect).review.unwrap();
        let source = coverage.sources.get_mut("state.py").unwrap();
        source.windows.pop_last();
        goal.targets[0].start_line = 1;
        assert_eq!(
            coverage.last_batch(&goal),
            vec![
                json!({"path":"state.py","start_line":1,"line_count":1}),
                json!({"path":"state.py","start_line":3,"line_count":1})
            ]
        );
        for name in ["a.rs", "b.rs", "c.rs"] {
            coverage.allowed_paths.insert(name.into());
            goal.targets.push(GuideRange {
                path: name.into(),
                start_line: 2,
                end_line: 2,
            });
        }
        let calls = coverage.last_batch(&goal);
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[0]["line_count"], 3);
        for r in goal.targets {
            assert!(calls.iter().any(|v| v["path"] == r.path));
        }
    }

    #[test]
    fn escaped_quotes_are_priced_and_only_complete_displayed_targets_receive_credit() {
        let mut review = request(ResearchIntent::Collect).review.unwrap();
        review.targets = (0..4)
            .map(|i| GuideRange {
                path: format!("file-{i}.rs"),
                start_line: 1,
                end_line: 1,
            })
            .collect();
        let targets = Targets {
            goal: &review,
            entries: vec![
                ("read", Some("x".repeat(160))),
                ("read", Some("y".repeat(160))),
                ("read", Some("\u{1}".repeat(245))),
                ("read", Some("\u{2}".repeat(245))),
            ],
        };
        let card = targets.message(None, None).unwrap();
        let data: Value = serde_json::from_str(&card.message.content).unwrap();
        assert!(card.message.content.len() <= MAX_REVIEW_BYTES);
        assert_eq!(data["all_excerpts"], false);
        assert_eq!(card.quoted, review.targets[..2]);
        assert!(data["targets"][2][5].is_null() && data["targets"][3][5].is_null());
    }

    #[test]
    fn only_exact_successful_and_complete_reads_stop_collection() {
        let (mut coverage, checked) = sample();
        let review = request(ResearchIntent::Collect).review.unwrap();
        assert!(coverage.collection_complete(&review));
        assert!(!coverage.collection_complete(&request(ResearchIntent::Challenge).review.unwrap()));
        let msg = coverage
            .checked_targets(&review, &checked)
            .message(None, None)
            .unwrap();
        assert_eq!(msg.quoted, review.targets);
        let data: Value = serde_json::from_str(&msg.message.content).unwrap();
        assert_eq!(data["targets"][0][5], "two\nthree");
        assert!(data["child_verdict"].is_null() && data["cited_verdict"] == false);
        coverage.failed_reads = 1;
        assert!(!coverage.collection_complete(&review));
        coverage.failed_reads = 0;
        coverage.source_changed = true;
        assert!(!coverage.collection_complete(&review));
        coverage.source_changed = false;
        let pages = &mut coverage.sources.get_mut("state.py").unwrap().windows;
        let mut last = pages.pop_last().unwrap();
        last.partial_line = true;
        pages.insert(last);
        assert!(!coverage.collection_complete(&review));
        let clipped = coverage
            .checked_targets(&review, &checked)
            .message(None, None)
            .unwrap();
        assert!(clipped.quoted.is_empty());
        assert!(!clipped.message.content.contains("three"));
    }

    #[test]
    fn a_decisive_opinion_needs_checked_citations_for_every_line() {
        let (coverage, checked) = sample();
        let review = request(ResearchIntent::Challenge).review.unwrap();
        let good = json!({"verdict":"supports","claims":[["state.py",2,2,"first"],["state.py",3,3,"second"]],"open":[]});
        let show = |s: &str| {
            let (findings, verdict) = coverage.review_findings(s, checked.clone(), Some(&review));
            if let Some(f) = findings.as_ref() {
                assert!(f.whole.is_empty() && f.lesson.is_none() && f.probe.is_none());
            }
            let msg = coverage
                .checked_targets(&review, &checked)
                .message(verdict, findings.as_ref())
                .unwrap();
            serde_json::from_str::<Value>(&msg.message.content).unwrap()
        };
        assert_eq!(show(&good.to_string())["cited_verdict"], true);
        for (k, v) in [
            ("open", json!(["branch?"])),
            ("claims", json!([["state.py", 3, 3, "one"]])),
            ("claims", json!([["state.py", 1, 3, "unseen"]])),
            ("verdict", json!("unresolved")),
            ("verdict", json!("certain")),
        ] {
            let mut bad = good.clone();
            bad[k] = v;
            assert_eq!(show(&bad.to_string())["cited_verdict"], false);
        }
        assert_eq!(
            show(
                r#"{"verdict":"supports","verdict":"contradicts","claims":[["state.py",2,3,"x"]],"open":[]}"#
            )["cited_verdict"],
            false
        );
    }
}
