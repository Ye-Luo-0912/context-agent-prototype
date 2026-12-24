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

/// A navigation hint in a source-bound note. It names lines in a previously
/// observed file. It carries no source text, file access or coverage credit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideRange {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
}

impl GuideRange {
    pub fn valid(&self) -> bool {
        self.start_line > 0
            && self.end_line >= self.start_line
            && self.end_line - self.start_line < 8
            && self.path.len() <= crate::MAX_RESOURCE_PATH_CHARS
            && crate::resource_path_has_exact_identity(&self.path)
            && crate::canonical_workspace_relative_path(&self.path).as_deref() == Some(&self.path)
    }

    pub fn within_original(&self, w: &crate::FileBodyWindow) -> bool {
        self.valid()
            && w.complete
            && w.covers_file
            && self.path == w.path
            && w.start_line == Some(1)
            && w.end_line.is_some_and(|end| self.end_line <= end)
            && w.revision
                .as_deref()
                .is_some_and(|r| r.parse::<crate::ContentDigest>().is_ok())
    }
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
    Guide {
        ranges: Vec<GuideRange>,
    },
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
    /// Bind an advisory history to the exact publisher, plan and original
    /// source versions. Index discovery and subsequent checks use the same
    /// identity. This fingerprint conveys no file access or current status.
    pub fn source_binding<'a>(
        &self,
        publisher: crate::TaskId,
        note_id: &str,
        windows: impl IntoIterator<Item = &'a crate::FileBodyWindow>,
    ) -> crate::ContentDigest {
        let mut paths = windows
            .into_iter()
            .map(|w| (&w.path, &w.revision))
            .collect::<Vec<_>>();
        paths.sort();
        let binding = serde_json::json!([publisher, note_id, self, paths]);
        crate::ContentDigest::sha256_bytes(binding.to_string().as_bytes())
    }

    pub fn kind_and_scope(&self) -> (TaskNoteKind, TaskNoteScope) {
        match self {
            Self::Inquiry { .. } => (TaskNoteKind::Hypothesis, TaskNoteScope::Task),
            Self::Rule { .. } | Self::Guide { .. } => {
                (TaskNoteKind::Finding, TaskNoteScope::Sources)
            }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let line = |s: &str| {
            !s.trim().is_empty() && s.chars().count() <= 128 && !s.chars().any(char::is_control)
        };
        match self {
            Self::Guide { ranges } => {
                if !(1..=crate::MAX_TASK_NOTE_SOURCES).contains(&ranges.len())
                    || ranges.iter().enumerate().any(|(n, r)| {
                        !r.valid() || ranges[..n].iter().any(|earlier| earlier.path == r.path)
                    })
                {
                    return Err("use one inclusive interval of 1 to 8 lines for each of 1 to 4 distinct files".into());
                }
            }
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
    fn guide_derives_exact_path_selectors_and_rejects_ambiguous_locations() {
        let a = json!({"path":"src/a.rs","start_line":2,"end_line":9});
        let b = json!({"path":"src/b.rs","start_line":11,"end_line":11});
        let args = json!({"op":"plan","id":"routing","expected_revision":0,"text":"Handler entry points",
            "plan":{"kind":"guide","ranges":[a,b]}});
        let decoded = TaskNoteRequest::from_tool_arguments(&args).unwrap();
        let TaskNoteRequest::Plan {
            evidence_paths,
            plan,
            ..
        } = &decoded
        else {
            panic!()
        };
        assert_eq!(evidence_paths, &["src/a.rs", "src/b.rs"]);
        assert_eq!(
            plan.kind_and_scope(),
            (TaskNoteKind::Finding, TaskNoteScope::Sources)
        );
        assert_eq!(plan.evaluate(1, false), None);
        assert_eq!(
            TaskNoteRequest::from_tool_arguments(&serde_json::to_value(&decoded).unwrap()).unwrap(),
            decoded
        );
        for bad in [
            json!([]),
            json!([a, a]),
            json!([a, b, a, b, a]),
            json!([{"path":"src/a.rs","start_line":0,"end_line":1}]),
            json!([{"path":"src/a.rs","start_line":5,"end_line":4}]),
            json!([{"path":"src/a.rs","start_line":1,"end_line":9}]),
            json!([{"path":"../file","start_line":1,"end_line":1}]),
            json!([{"path":"a.rs","start_line":1,"end_line":2,"text":"invented"}]),
        ] {
            let mut row = args.clone();
            row["plan"]["ranges"] = bad;
            assert!(TaskNoteRequest::from_tool_arguments(&row).is_err());
        }
        let mut other = args.clone();
        other["evidence_paths"] = json!(["src/b.rs", "src/a.rs"]);
        assert!(TaskNoteRequest::from_tool_arguments(&other).is_err());
        let mut mixed = args;
        mixed["plan"]["steps"] = json!([]);
        assert!(TaskNoteRequest::from_tool_arguments(&mixed).is_err());
    }

    #[test]
    fn guide_bounds_are_original_read_facts_not_coverage_or_authorization() {
        let r = GuideRange {
            path: "lib.rs".into(),
            start_line: 2,
            end_line: 3,
        };
        let w = crate::FileBodyWindow {
            path: "lib.rs".into(),
            revision: Some(crate::ContentDigest::sha256_bytes(b"a\nb\nc").to_string()),
            start_line: Some(1),
            end_line: Some(3),
            complete: true,
            covers_file: true,
        };
        assert!(r.within_original(&w));
        for invalid in [
            crate::FileBodyWindow {
                complete: false,
                ..w.clone()
            },
            crate::FileBodyWindow {
                covers_file: false,
                ..w.clone()
            },
            crate::FileBodyWindow {
                revision: None,
                ..w.clone()
            },
            crate::FileBodyWindow {
                end_line: Some(2),
                ..w.clone()
            },
            crate::FileBodyWindow {
                path: "other.rs".into(),
                ..w.clone()
            },
        ] {
            assert!(!r.within_original(&invalid));
        }
    }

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
