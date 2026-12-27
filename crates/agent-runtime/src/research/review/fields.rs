//! Compare only explicit JSON values. A checked citation lets us display
//! an opinion beside its evidence. It never makes that opinion correct.
use super::*;
use std::collections::BTreeMap;

const MAX_FIELDS: usize = 8;
const MAX_CARD: usize = 896;

pub(crate) struct CitedAnswers {
    values: BTreeMap<String, (Value, Vec<usize>)>,
    // Only complete, unresolved-question-free handoffs may invite a
    // comparison to the first parent draft without a provisional answer.
    pub(crate) draft_basis: Option<ContentDigest>,
}

fn scalar(v: &Value) -> bool {
    match v {
        Value::String(s) => {
            !s.trim().is_empty() && s.len() <= 96 && !s.chars().any(char::is_control)
        }
        Value::Number(n) => n.is_i64() || n.is_u64(),
        Value::Bool(_) => true,
        _ => false,
    }
}

fn cited(v: &Value, claims: &[Option<&str>]) -> Option<(Value, Vec<usize>)> {
    let [value, indices] = v.as_array()?.as_slice() else {
        return None;
    };
    let ids = indices.as_array()?;
    if !scalar(value) || ids.is_empty() || ids.len() > claims.len() {
        return None;
    }
    let mut rows = Vec::new();
    for n in ids {
        let row = usize::try_from(n.as_u64()?).ok()?;
        if rows.contains(&row) || claims.get(row.checked_sub(1)?)?.is_none() {
            return None;
        }
        rows.push(row);
    }
    Some((value.clone(), rows))
}

impl CitedAnswers {
    /// Bind after quote/claim trimming. Invalid or unpriced rows cannot
    /// support any part of a comparison, even if the raw report mentions them.
    pub(super) fn bind(v: &Value, claims: &[Option<&str>]) -> Option<Self> {
        let values = v.as_object()?;
        if values.len() > MAX_FIELDS {
            return None;
        }
        let mut out = BTreeMap::new();
        for (key, spec) in values {
            if !key.is_empty()
                && key.len() <= 48
                && key
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
                && let Some(entry) = cited(spec, claims)
            {
                out.insert(key.clone(), entry);
            }
        }
        (!out.is_empty()).then_some(Self {
            values: out,
            draft_basis: None,
        })
    }

    pub(super) fn bind_draft(&mut self, card: &str) {
        self.draft_basis = serde_json::to_vec(&(&self.values, card))
            .ok()
            .map(|bytes| ContentDigest::sha256_bytes(&bytes));
    }

    /// Both projections have the same fingerprint only if the exact prior
    /// candidates, child values and supporting rows still match.
    pub(crate) fn compare(
        &self,
        parent: &str,
        review: Option<&str>,
        goal: &ResearchReview,
        read_tool: Option<&str>,
    ) -> Option<(ModelMessage, ContentDigest)> {
        self.contrast(parent, review, goal, read_tool, false)
    }

    pub(crate) fn compare_draft(
        &self,
        draft: &str,
        goal: &ResearchReview,
        read_tool: Option<&str>,
        expected: ContentDigest,
    ) -> Option<ModelMessage> {
        if self.draft_basis != Some(expected) || draft.len() > 4096 {
            return None;
        }
        let (note, _) = self.contrast(draft, None, goal, read_tool, true)?;
        Some(note)
    }

    fn contrast(
        &self,
        parent: &str,
        review: Option<&str>,
        goal: &ResearchReview,
        read_tool: Option<&str>,
        actual_draft: bool,
    ) -> Option<(ModelMessage, ContentDigest)> {
        let prior = parse_arguments_strict(parent).ok()?;
        let fields = prior.as_object()?;
        if fields.len() > MAX_FIELDS {
            return None;
        }
        let draft = match review {
            Some(s) => Some(parse_arguments_strict(s).ok()?),
            None => None,
        };
        let mut changes = Vec::new();
        let mut states = Vec::new();
        let mut focus = std::collections::BTreeSet::new();
        let mut same = 0;
        for (key, (opinion, rows)) in &self.values {
            let Some(old) = fields.get(key).filter(|v| scalar(v)) else {
                continue;
            };
            if old == opinion {
                same += 1;
                continue;
            }
            changes.push(json!([key, old, opinion, rows]));
            focus.extend(rows.iter().copied());
            if let Some(draft) = &draft {
                let status = match draft.as_object()?.get(key) {
                    Some(v) if v == old => "kept_parent",
                    Some(v) if v == opinion => "matches_child",
                    Some(v) if scalar(v) => "other_value",
                    _ => "not_comparable",
                };
                states.push(json!([key, status, rows]));
            }
        }
        if changes.is_empty() {
            return None;
        }
        let binding = ContentDigest::sha256_bytes(
            serde_json::to_vec(&(&goal.targets, &changes))
                .ok()?
                .as_slice(),
        );
        let mut data = if actual_draft {
            json!({
                "columns":["field","draft","child","targets"], "disagreements":changes,
                "equal":same,"uncompared":fields.len()-same-changes.len(),
                "guidance":"Compare the draft with these independent opinions. Check the reasoning against the numbered research_check targets. Keep, revise or qualify your answer based on source evidence."
            })
        } else if draft.is_some() {
            json!({
                "columns":["field","draft_choice","targets"], "disagreements":states,
                "guidance":"Review the disputed fields against these one-based research_check targets. A change toward either model does not verify the result."
            })
        } else {
            json!({
                "columns":["field","parent","child","targets"],"disagreements":changes,
                "equal":same, "uncompared":fields.len()-same-changes.len(),
                "guidance":"Compare these opinions using the cited one-based research_check targets. Recompute decisive conditions from originals. Neither value is certified."
            })
        };
        if let Some(tool) = read_tool {
            let targets = focus
                .into_iter()
                .map(|i| goal.targets.get(i - 1))
                .collect::<Option<Vec<_>>>()?;
            let mut offered = data.clone();
            offered["if_needed"] = json!({"tool":tool,"read":targets});
            if offered.to_string().len() <= MAX_CARD {
                data = offered;
            }
        }
        let content = data.to_string();
        (content.len() <= MAX_CARD).then(|| {
            (
                named(
                    if actual_draft {
                        "research_draft_check"
                    } else if draft.is_some() {
                        "research_reconsider"
                    } else {
                        "research_differences"
                    },
                    content,
                ),
                binding,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goal() -> ResearchReview {
        ResearchReview {
            intent: ResearchIntent::Independent,
            targets: vec![
                GuideRange {
                    path: "a.rs".into(),
                    start_line: 1,
                    end_line: 2,
                },
                GuideRange {
                    path: "b.rs".into(),
                    start_line: 4,
                    end_line: 4,
                },
            ],
            hypothesis: None,
        }
    }

    #[test]
    fn draft_check_requires_the_exact_complete_packet_and_an_actual_disagreement() {
        let mut a = CitedAnswers::bind(&json!({"count":[5,[1]]}), &[Some("a"), Some("b")]).unwrap();
        let draft = r#"{"count":4}"#;
        let other = ContentDigest::sha256_bytes(b"other");
        assert!(a.compare_draft(draft, &goal(), None, other).is_none());
        a.bind_draft("full packet");
        let stamp = a.draft_basis.unwrap();
        let note = a.compare_draft(draft, &goal(), None, stamp).unwrap();
        assert_eq!(note.name.as_deref(), Some("research_draft_check"));
        for s in [
            r#"{"count":5}"#,
            r#"{"else":4}"#,
            r#"{"count":null}"#,
            r#"{"count":4,"count":6}"#,
        ] {
            assert!(a.compare_draft(s, &goal(), None, stamp).is_none());
        }
        a.bind_draft("a different packet");
        assert!(a.compare_draft(draft, &goal(), None, stamp).is_none());
    }

    #[test]
    fn every_supporting_row_must_have_a_visible_exact_claim() {
        let valid = json!({"fee":[12,[1,2]]});
        assert!(CitedAnswers::bind(&valid, &[Some("a"), None]).is_none());
        assert!(CitedAnswers::bind(&valid, &[Some("a"), Some("b")]).is_some());
        for bad in [
            json!([true, []]),
            json!([1, [1, 1]]),
            json!([2, [0]]),
            json!([2, [3]]),
            json!([1, ["1"]]),
            json!([1.5, [1]]),
            json!(["bad\nline", [1]]),
            json!([null, [1]]),
            json!([[7], [1]]),
            json!(["a".repeat(97), [1]]),
        ] {
            assert!(CitedAnswers::bind(&json!({"fee":bad}), &[Some("a"), Some("b")]).is_none());
        }
    }

    #[test]
    fn disagreement_is_typed_and_bound_to_current_targets() {
        let answers = CitedAnswers::bind(
            &json!({"fee":[3,[2]],"stable":[true,[1]],"unknown":["hidden",[1]]}),
            &[Some("a"), Some("b")],
        )
        .unwrap();
        let prior = r#"{"stable":true,"fee":"3","todo":7}"#;
        let (card, stamp) = answers
            .compare(prior, None, &goal(), Some("fs_read"))
            .unwrap();
        let body: Value = serde_json::from_str(&card.content).unwrap();
        assert_eq!(body["disagreements"], json!([["fee", "3", 3, [2]]]));
        assert_eq!(body["equal"], 1);
        assert_eq!(body["uncompared"], 1);
        assert_eq!(body["if_needed"]["read"], json!([goal().targets[1]]));
        assert!(!card.content.contains("hidden"));
        for (answer, state) in [
            (json!(3), "matches_child"),
            (json!("3"), "kept_parent"),
            (json!(4), "other_value"),
            (Value::Null, "not_comparable"),
        ] {
            let result = json!({"fee":answer}).to_string();
            let (msg, check) = answers
                .compare(prior, Some(&result), &goal(), None)
                .unwrap();
            assert_eq!(check, stamp);
            assert!(msg.content.contains(state));
            assert!(!msg.content.contains("if_needed"));
        }
        let mut other = goal();
        other.targets.swap(0, 1);
        assert_ne!(answers.compare(prior, None, &other, None).unwrap().1, stamp);
        for invalid in [
            "unstructured",
            r#"{"fee":3}"#,
            r#"{"fee":2,"fee":3}"#,
            r#"{"fee":2.75}"#,
        ] {
            assert!(answers.compare(invalid, None, &goal(), None).is_none());
        }
    }
}
