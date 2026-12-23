//! A single, current, full project lookup can test a model-authored rule
//! against explicit user data. The returned numbers remain conditional.
use super::*;
use agent_contracts::{
    NoteReplyDependency, TaskNoteKind, TaskNotePlan, schema_profile::parse_arguments_strict,
};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inputs {
    input_unit: String,
    output_unit: String,
    cases: BTreeMap<String, (i64, bool)>,
}

fn inputs(text: &str) -> Option<Inputs> {
    let text = text.trim();
    let raw = if text.starts_with('{') {
        text
    } else {
        let mut fragments = text.split("```");
        fragments.next()?;
        let (lang, data) = fragments.next()?.split_once('\n')?;
        fragments.next()?;
        if fragments.next().is_some() || !lang.trim().eq_ignore_ascii_case("json") {
            return None;
        }
        data.trim()
    };
    if raw.len() > 2048 {
        return None;
    }
    let v: Inputs = serde_json::from_value(parse_arguments_strict(raw).ok()?).ok()?;
    ((1..=8).contains(&v.cases.len())
        && v.cases
            .keys()
            .all(|key| agent_contracts::validate_note_id(key).is_ok()))
    .then_some(v)
}

/// Check observable differences at the *output*, after subsequent rounding
/// and clamping. A passing example can leave a rounding choice untested.
/// A competing calculation that overflows supplies no distinguishing value.
fn rounding_gaps(plan: &TaskNotePlan) -> Vec<usize> {
    use agent_contracts::IntegerStep::{CeilDiv, FloorDiv};
    let TaskNotePlan::Rule {
        steps, examples, ..
    } = plan
    else {
        return Vec::new();
    };
    let mut gaps = Vec::new();
    for (slot, step) in steps.iter().enumerate() {
        if step.by == 1 {
            continue;
        }
        let other = match step.op {
            CeilDiv => FloorDiv,
            FloorDiv => CeilDiv,
            _ => continue,
        };
        let mut alternative = plan.clone();
        if let TaskNotePlan::Rule { steps, .. } = &mut alternative {
            steps[slot].op = other;
        }
        if !examples.iter().any(|e| {
            !e.flag
                && alternative
                    .evaluate(e.input, false)
                    .is_some_and(|v| v != e.expected)
        }) {
            gaps.push(slot + 1);
        }
    }
    gaps
}

fn predictions(plan: &TaskNotePlan, values: &Inputs) -> Option<serde_json::Value> {
    let TaskNotePlan::Rule {
        input_unit,
        output_unit,
        ..
    } = plan
    else {
        return None;
    };
    plan.validate().ok()?;
    if input_unit != &values.input_unit || output_unit != &values.output_unit {
        return None;
    }
    let rows = values
        .cases
        .iter()
        .map(|(id, &(x, flag))| Some(serde_json::json!([id, x, flag, plan.evaluate(x, flag)?])))
        .collect::<Option<Vec<_>>>()?;
    Some(serde_json::json!(rows))
}

impl RuntimeActor {
    pub(in crate::actor) async fn recalled_calculation(
        &self,
        input: &ModelInput,
    ) -> Option<(ModelMessage, NoteReplyDependency)> {
        if !self.services.inquiry() {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = turn.turn_frame.steps.last()?
        else {
            return None;
        };
        if output.tool_name != PROJECT_MEMORY_TOOL
            || !output.ok
            || output.native_execution_facts().is_none()
            || input.turn_frame.user_message != turn.turn_frame.user_message
            || !matches!(input.turn_frame.steps.last(),Some(TurnFrameStep::ToolResult{output:sent,..})
                if sent.call_id==output.call_id && sent.tool_name==output.tool_name && sent.model_content==output.model_content)
        {
            return None;
        }
        let inputs = inputs(&turn.turn_frame.user_message)?;
        let page: ProjectMemorySearch = serde_json::from_str(&output.model_content).ok()?;
        let [hit] = page.matches.as_slice() else {
            return None;
        };
        let [dep] = facts.note_dependencies() else {
            return None;
        };
        if !page.advisory_only
            || page.view != ProjectMemoryView::Full
            || page.truncated
            || page.matching != 1
            || !current_and_applicable(hit)
            || hit.kind != TaskNoteKind::Finding
            || hit.applicability != TaskNoteApplicability::SourceBound
            || hit.superseded_by_revision.is_some()
            || dep.note_id != hit.note_id
            || dep.revision != hit.note_revision
            || !dep.absent_paths.is_empty()
            || dep.files.len() != hit.evidence.len()
            || !(1..=MAX_TASK_NOTE_SOURCES).contains(&dep.files.len())
        {
            return None;
        }
        let basis = hit.source_basis.as_ref()?;
        if basis.scope != TaskNoteScope::Sources {
            return None;
        }
        let plan = basis.plan.as_deref()?;
        let TaskNotePlan::Rule { applies_when, .. } = plan else {
            return None;
        };
        let rows = predictions(plan, &inputs)?;
        let gaps = rounding_gaps(plan);
        let checks = check_resource_revisions_until(
            self.services.resource_version_oracle()?,
            dep.files.iter().map(|w| w.path.clone()).collect(),
            Instant::now() + super::super::revalidation::REVALIDATION_TIMEOUT,
        )
        .await;
        for (w, source) in dep.files.iter().zip(&hit.evidence) {
            let original = source.observed_body.as_ref()?;
            if !source.ok
                || source.tool != "fs.read"
                || !original.complete
                || !original.covers_file
                || w.path != original.path
                || w.revision != original.revision
                || !matches!(checks.get(&w.path),Some(Ok(Some(now))) if w.revision.as_ref()==Some(now))
            {
                return None;
            }
        }
        let (name, body) = if gaps.is_empty() {
            (
                "memory_calculation",
                serde_json::json!({"memory_id":hit.memory_id,"revision":hit.note_revision,
            "applies_when":applies_when,"units":[inputs.input_unit,inputs.output_unit],
            "columns":["id","input","early_return","if_applicable"],"cases":rows,
            "guidance":"Conditional arithmetic on a model proposal. Examples check consistency only. Verify applicability, units, early exits and rounding against the current sources. Reject a wrong rule."}),
            )
        } else {
            (
                "memory_check_gap",
                serde_json::json!({"memory_id":hit.memory_id,"revision":hit.note_revision,
                "untested_rounding_steps":gaps,
                "guidance":"The saved examples would also pass with opposite rounding at these 1-based steps. No values supplied. Check non-divisible input against the current implementation and recompute independently."}),
            )
        };
        let body = body.to_string();
        if body.len() > 1280 {
            return None;
        }
        let mut message = ModelMessage::user(body);
        message.name = Some(name.into());
        Some((message, dep.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{IntegerStep, RuleExample, RuleStep};
    #[test]
    fn exact_multiples_and_masked_rounding_are_not_witnesses() {
        let mut rule = TaskNotePlan::Rule {
            applies_when: "metered".into(),
            input_unit: "s".into(),
            output_unit: "blocks".into(),
            if_true: None,
            steps: vec![
                RuleStep {
                    op: IntegerStep::FloorDiv,
                    by: 10,
                },
                RuleStep {
                    op: IntegerStep::Max,
                    by: 1,
                },
            ],
            examples: vec![
                RuleExample {
                    input: 9,
                    flag: false,
                    expected: 1,
                },
                RuleExample {
                    input: 20,
                    flag: false,
                    expected: 2,
                },
            ],
        };
        assert!(rule.validate().is_ok());
        assert_eq!(rounding_gaps(&rule), vec![1]);
        if let TaskNotePlan::Rule { examples, .. } = &mut rule {
            examples.push(RuleExample {
                input: 21,
                flag: false,
                expected: 2,
            });
        }
        assert!(rule.validate().is_ok());
        assert!(rounding_gaps(&rule).is_empty());
    }
    #[test]
    fn only_explicit_cases_in_identical_units_with_checked_operations() {
        let plan = TaskNotePlan::Rule {
            applies_when: "metered".into(),
            input_unit: "ms".into(),
            output_unit: "units".into(),
            if_true: Some(1),
            steps: vec![
                RuleStep {
                    op: IntegerStep::CeilDiv,
                    by: 1000,
                },
                RuleStep {
                    op: IntegerStep::Mul,
                    by: 2,
                },
            ],
            examples: vec![
                RuleExample {
                    input: 1000,
                    flag: false,
                    expected: 2,
                },
                RuleExample {
                    input: 1001,
                    flag: false,
                    expected: 4,
                },
                RuleExample {
                    input: 1001,
                    flag: true,
                    expected: 1,
                },
            ],
        };
        let raw = r#"{"input_unit":"ms","output_unit":"units","cases":{"a":[2001,false],"b":[2001,true]}}"#;
        let values = inputs(raw).unwrap();
        assert_eq!(
            predictions(&plan, &values).unwrap(),
            serde_json::json!([["a", 2001, false, 6], ["b", 2001, true, 1]])
        );
        assert!(predictions(&plan, &inputs(&raw.replace("ms", "s")).unwrap()).is_none());
        assert!(predictions(&plan, &inputs(&raw.replace("units", "USD")).unwrap()).is_none());
        let mut overflow = plan;
        if let TaskNotePlan::Rule {
            steps, examples, ..
        } = &mut overflow
        {
            *steps = vec![RuleStep {
                op: IntegerStep::Mul,
                by: 2,
            }];
            *examples = vec![
                RuleExample {
                    input: 1,
                    flag: false,
                    expected: 2,
                },
                RuleExample {
                    input: 2,
                    flag: false,
                    expected: 4,
                },
                RuleExample {
                    input: 2,
                    flag: true,
                    expected: 1,
                },
            ];
        }
        assert!(
            predictions(
                &overflow,
                &inputs(&raw.replace("2001", "9223372036854775807")).unwrap()
            )
            .is_none()
        );
        assert!(inputs(&raw.replace("\"b\"", "\"a\"")).is_none());
        assert!(inputs(&raw.replace("false", "0")).is_none());
        assert!(inputs(&format!("use ```json\n{raw}\n``` and ```json\n{raw}\n```")).is_none());
    }
}
