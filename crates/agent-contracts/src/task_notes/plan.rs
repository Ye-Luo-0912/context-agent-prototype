//! Bounded, optional model claims. Examples test the proposed arithmetic
//! for internal consistency only. Nothing here executes source or tools.
use super::{TaskNoteKind, TaskNoteScope};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub struct RuleStep {
    pub op: IntegerStep,
    pub by: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleExample {
    pub input: i64,
    pub flag: bool,
    pub expected: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegerStep {
    Add,
    Sub,
    Mul,
    FloorDiv,
    CeilDiv,
    Min,
    Max,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TaskNotePlan {
    Inquiry {
        why: String,
        next_check: String,
        stop_when: String,
    },
    Rule {
        applies_when: String,
        input_unit: String,
        output_unit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        if_true: Option<i64>,
        steps: Vec<RuleStep>,
        examples: Vec<RuleExample>,
    },
}

impl TaskNotePlan {
    pub fn kind_and_scope(&self) -> (TaskNoteKind, TaskNoteScope) {
        match self {
            Self::Inquiry { .. } => (TaskNoteKind::Hypothesis, TaskNoteScope::Task),
            Self::Rule { .. } => (TaskNoteKind::Finding, TaskNoteScope::Sources),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let line = |s: &str| {
            !s.trim().is_empty() && s.chars().count() <= 128 && !s.chars().any(char::is_control)
        };
        match self {
            Self::Inquiry {
                why,
                next_check,
                stop_when,
            } => {
                if !line(why) || !line(next_check) || !line(stop_when) {
                    return Err(
                        "inquiry needs why, next_check and stop_when of 1..=128 characters each"
                            .into(),
                    );
                }
            }
            Self::Rule {
                applies_when,
                input_unit,
                output_unit,
                if_true,
                steps,
                examples,
            } => {
                let unit =
                    |u: &str| line(u) && u.len() <= 32 && !u.chars().any(char::is_whitespace);
                if !line(applies_when)
                    || !unit(input_unit)
                    || !unit(output_unit)
                    || !(1..=8).contains(&steps.len())
                    || !(2..=6).contains(&examples.len())
                {
                    return Err(
                        "rule needs a condition, two units, 1..=8 steps and 2..=6 examples".into(),
                    );
                }
                let mut ordinary = std::collections::BTreeSet::new();
                let mut early = false;
                for &RuleExample {
                    input,
                    flag,
                    expected,
                } in examples
                {
                    if self.evaluate(input, flag) != Some(expected) {
                        return Err("an example disagrees with the checked integer steps".into());
                    }
                    if flag {
                        early = true;
                    } else {
                        ordinary.insert(input);
                    }
                }
                if ordinary.len() < 2 || early != if_true.is_some() {
                    return Err("test two distinct ordinary inputs and any early return".into());
                }
            }
        }
        Ok(())
    }

    /// The caller checks plan validity and exact unit identity first.
    pub fn evaluate(&self, mut x: i64, flag: bool) -> Option<i64> {
        let Self::Rule { if_true, steps, .. } = self else {
            return None;
        };
        if flag {
            return *if_true;
        }
        if !(1..=8).contains(&steps.len()) {
            return None;
        }
        for &RuleStep { op, by: k } in steps {
            x = match op {
                IntegerStep::Add => x.checked_add(k)?,
                IntegerStep::Sub => x.checked_sub(k)?,
                IntegerStep::Mul => x.checked_mul(k)?,
                IntegerStep::Min => x.min(k),
                IntegerStep::Max => x.max(k),
                IntegerStep::FloorDiv if k > 0 => x.div_euclid(k),
                IntegerStep::CeilDiv if k > 0 => x
                    .div_euclid(k)
                    .checked_add(i64::from(x.rem_euclid(k) != 0))?,
                _ => return None,
            };
        }
        Some(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TaskNoteRequest;
    use serde_json::json;
    #[test]
    fn checks_examples_and_limits_without_assuming_source_semantics() {
        let rule = json!({"kind":"rule","input_unit":"ms","output_unit":"cents","applies_when":"metered",
            "if_true":0,"steps":[{"op":"ceil_div","by":1000},{"op":"sub","by":60},{"op":"max","by":0},{"op":"ceil_div","by":30},{"op":"mul","by":7},{"op":"add","by":11}],
            "examples":[{"input":60000,"flag":false,"expected":11},{"input":60001,"flag":false,"expected":18},{"input":90001,"flag":true,"expected":0}]});
        let mut args = json!({"op":"plan","id":"meter","expected_revision":0,"text":"Start fee then blocks","plan":rule,"evidence_paths":["fees.py"]});
        let TaskNoteRequest::Plan { plan, .. } =
            TaskNoteRequest::from_tool_arguments(&args).unwrap()
        else {
            panic!()
        };
        assert_eq!(plan.evaluate(120001, false), Some(32));
        assert_eq!(plan.evaluate(120001, true), Some(0));
        for bad in [
            json!({"steps":[{"op":"floor_div","by":0}]}),
            json!({"examples":[{"input":1,"flag":false,"expected":11},{"input":1,"flag":false,"expected":11},{"input":4,"flag":true,"expected":0}]}),
            json!({"examples":[{"input":60000,"flag":false,"expected":11},{"input":60001,"flag":false,"expected":18}]}),
            json!({"examples":[{"input":60000,"flag":false,"expected":11},{"input":60001,"flag":false,"expected":19},{"input":1,"flag":true,"expected":0}]}),
            json!({"steps":[{"op":"exec","by":1}]}),
            json!({"input_unit":""}),
            json!({"unknown":0}),
        ] {
            args["plan"] = rule.clone();
            for (k, v) in bad.as_object().unwrap() {
                args["plan"][k] = v.clone();
            }
            assert!(TaskNoteRequest::from_tool_arguments(&args).is_err());
        }
        args["plan"] = json!({"kind":"inquiry","why":"unverified","next_check":"inspect A","stop_when":"compare both"});
        assert!(TaskNoteRequest::from_tool_arguments(&args).is_ok());
        for (k, v) in [
            ("op", json!("put")),
            ("scope", json!("sources")),
            ("evidence_paths", json!([])),
            ("candidate", json!("x")),
        ] {
            let mut invalid = args.clone();
            invalid[k] = v;
            assert!(TaskNoteRequest::from_tool_arguments(&invalid).is_err());
        }
    }
    #[test]
    fn signed_steps_fail_closed_on_invalid_division_and_overflow() {
        let mut rule = TaskNotePlan::Rule {
            applies_when: "test".into(),
            input_unit: "a".into(),
            output_unit: "b".into(),
            if_true: None,
            steps: vec![RuleStep {
                op: IntegerStep::CeilDiv,
                by: 3,
            }],
            examples: vec![
                RuleExample {
                    input: -7,
                    flag: false,
                    expected: -2,
                },
                RuleExample {
                    input: 7,
                    flag: false,
                    expected: 3,
                },
            ],
        };
        assert!(rule.validate().is_ok());
        assert!(rule.evaluate(1, true).is_none());
        if let TaskNotePlan::Rule { steps, .. } = &mut rule {
            *steps = vec![RuleStep {
                op: IntegerStep::Add,
                by: 1,
            }];
        }
        assert!(rule.evaluate(i64::MAX, false).is_none());
        if let TaskNotePlan::Rule { steps, .. } = &mut rule {
            *steps = vec![RuleStep {
                op: IntegerStep::FloorDiv,
                by: 3,
            }];
        }
        assert_eq!(rule.evaluate(-7, false), Some(-3));
    }
}
