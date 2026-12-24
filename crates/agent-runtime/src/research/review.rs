//! Typed objectives on the existing read-only research child. Coverage,
//! checked excerpts and the child's opinion remain independent signals.
use super::*;
use agent_contracts::{
    GuideRange, ResearchIntent, ResearchReview, schema_profile::parse_arguments_strict,
};

const MAX_REVIEW_BYTES: usize = 2048;

pub(crate) fn offer(spec: &mut ToolSpec, one_slot: bool) {
    let props = &mut spec.input_schema["properties"];
    props["review"] = schema();
    props["max_decisions"]["minimum"] = json!(1);
    props["max_decisions"]["description"] =
        json!("One decision is allowed only for collect. Other investigations need at least two.");
    if one_slot {
        props["max_decisions"]["maximum"] = json!(1);
        props["review"]["properties"]["intent"]["enum"] = json!(["collect"]);
        props["review"]["description"] = json!(
            "One read batch only. Choose collect with one 1-3 line target per path, up to four paths."
        );
        props["paths"]["maxItems"] = json!(4);
        spec.input_schema["required"] = json!(["question", "paths", "review"]);
        spec.description="Only one child decision remains. Collect the named lines in one read batch or skip. Call alone.".into();
    } else {
        spec.description="Optional read-only investigation. Choose allowed paths from research_scope. The child gets the question, selected paths and optional review objective. Call alone.".into();
    }
}

fn schema() -> Value {
    json!({
        "type":"object","additionalProperties":false,"required":["intent","targets"],
        "description":"Optional. One target of 1-3 lines per path, up to four. Collect stops on complete reads. Challenge needs a hypothesis and an independent report, no gaps_only.",
        "properties":{
            "intent":{"type":"string","enum":["collect","challenge"]},
            "hypothesis":{"type":"string","minLength":1,"maxLength":192},
            "targets":{"type":"array","minItems":1,"maxItems":4,
                "items":{"type":"object","required":["path","start_line","end_line"],
                    "additionalProperties":false,"properties":{
                        "path":{"type":"string","maxLength":MAX_PATH_BYTES},
                        "start_line":{"type":"integer","minimum":1},
                        "end_line":{"type":"integer","minimum":1}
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
    ) -> ModelMessage {
        let guidance = match goal.intent {
            ResearchIntent::Collect => "Batch remaining targets. No interpretation required.",
            ResearchIntent::Challenge => {
                "Try to disprove the hypothesis. Inspect the targets and relevant exceptions independently. Finish with JSON {\"verdict\":\"supports|contradicts|unresolved\",\"claims\":[[\"path\",1,2,\"reason\"]],\"open\":[]}. Cite 1-3 complete lines per claim. State gaps."
            }
        };
        let mut data = json!({
            "intent":goal.intent,"hypothesis":goal.hypothesis,
            "read_tool":read_tool,"guidance":guidance,
        });
        if slots == 1 && goal.intent == ResearchIntent::Collect {
            let calls = goal
                .targets
                .iter()
                .filter(|r| r.valid() && !self.coverage.covers_target(r))
                .map(|r| {
                    json!({"path":r.path,"start_line":r.start_line,
                    "line_count":r.end_line-r.start_line+1})
                })
                .collect::<Vec<_>>();
            data["batch_arguments"] = json!(calls);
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

impl ResearchCoverage {
    pub(crate) fn can_suggest_targets(&self) -> bool {
        !self.source_changed && self.failed_reads == 0 && self.has_reads()
    }

    /// A target position is untrusted, even after a sibling page was
    /// revalidated. Return only the intervals not accounted for by the
    /// child or by complete same-version windows in this parent request.
    pub(crate) fn missing_for_parent(
        &self,
        goal: &ResearchReview,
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
            for line in r.start_line..=r.end_line {
                if source.is_some_and(|s| s.covers(line as usize, line as usize))
                    || visible
                        .iter()
                        .take(agent_contracts::MAX_VISIBLE_BODY_WINDOWS)
                        .any(|w| {
                            // A whole short file cannot attest to lines beyond EOF.
                            w.path == r.path
                                && w.complete
                                && revision.is_some()
                                && w.revision == revision
                                && w.start_line.is_some_and(|n| n <= line)
                                && w.end_line.is_some_and(|n| n >= line)
                        })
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
    ) -> Option<ModelMessage> {
        let mut all_cited = true;
        let mut excerpts = true;
        let mut rows = Vec::new();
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
        if data.to_string().len() > MAX_REVIEW_BYTES {
            for row in data["targets"].as_array_mut()? {
                row[5] = Value::Null;
            }
            data["all_excerpts"] = json!(false);
            data["cited_verdict"] = json!(false);
        }
        let content = data.to_string();
        (content.len() <= MAX_REVIEW_BYTES).then(|| named("research_check", content))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(intent: ResearchIntent) -> ResearchRequest {
        ResearchRequest {
            question: "Check the deployment.".into(),
            paths: vec!["state.py".into()],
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
            c.missing_for_parent(&goal, std::slice::from_ref(w), |_| Some(revision.clone()))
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
            assert_eq!(remaining(&coverage, &bad), [(4, 5)]);
        }
        assert!(
            coverage
                .missing_for_parent(&goal, &[], |_| Some("changed".into()))
                .is_empty()
        );
        coverage.failed_reads = 1;
        assert!(remaining(&coverage, &page).is_empty());
        coverage.failed_reads = 0;
        coverage.source_changed = true;
        assert!(remaining(&coverage, &page).is_empty());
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
    fn only_exact_successful_and_complete_reads_stop_collection() {
        let (mut coverage, checked) = sample();
        let review = request(ResearchIntent::Collect).review.unwrap();
        assert!(coverage.collection_complete(&review));
        assert!(!coverage.collection_complete(&request(ResearchIntent::Challenge).review.unwrap()));
        let msg = coverage
            .checked_targets(&review, &checked)
            .message(None, None)
            .unwrap();
        let data: Value = serde_json::from_str(&msg.content).unwrap();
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
        assert!(!clipped.content.contains("three"));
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
            serde_json::from_str::<Value>(&msg.content).unwrap()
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
