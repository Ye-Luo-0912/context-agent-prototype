//! Saved investigation labels are task-local references, never task or file authority.
//! No copies of bodies, access grants, or additional artifact roots.
use agent_contracts::{FileBodyWindow, RuntimeInputId, TaskId};
use serde::{Deserialize, Serialize};

pub(crate) const MAX_VIEWS: usize = 4;
pub(crate) const MAX_EXCERPT_LINES: u32 = 9;

/// An advisory interval inside the owning view's exact focus window.
/// This is not a new file observation or an artifact root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Citation {
    pub(crate) slot: usize,
    pub(crate) first: u32,
    pub(crate) last: u32,
}
pub(crate) const MAX_PATHS: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadView {
    pub(crate) focus: Vec<FileBodyWindow>,
    pub(crate) background: Vec<FileBodyWindow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[doc(hidden)]
pub struct Investigation {
    pub(crate) task_id: TaskId,
    pub(crate) input_id: RuntimeInputId,
    pub(crate) name: String,
    pub(crate) question: Option<String>,
    pub(crate) view: ReadView,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) citations: Vec<Citation>,
    /// Intervals explicitly chosen by the reader for the next question.
    /// They do not claim a later write, verification or completed result.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) planned: Vec<Citation>,
}

impl Investigation {
    /// A second interval, if any, is the last entry. Earlier entries
    /// retain their one-to-one correspondence with the original pages.
    pub(crate) fn separate_plan(&self) -> Option<Citation> {
        self.planned.get(self.view.focus.len()).copied()
    }

    fn plan_order(&self) -> bool {
        let n = self.view.focus.len();
        let Some(primary) = self.planned.get(..n) else {
            return false;
        };
        if !primary.iter().enumerate().all(|(i, p)| p.slot == i) {
            return false;
        }
        let Some(extra) = self.separate_plan() else {
            return true;
        };
        (2..=4).contains(&n)
            && self.planned.len() == n + 1
            && primary.get(extra.slot).is_some_and(|main| {
                main.last.saturating_add(1) < extra.first
                    || extra.last.saturating_add(1) < main.first
            })
    }

    pub(crate) fn valid(&self) -> bool {
        let mut paths = std::collections::HashSet::new();
        let mut slots = std::collections::HashSet::new();
        !self.task_id.0.is_nil()
            && !self.input_id.0.is_nil()
            && agent_contracts::validate_note_id(&self.name).is_ok()
            && self.question.as_ref().is_none_or(|q| {
                !q.trim().is_empty() && q.chars().count() <= 160 && !q.chars().any(char::is_control)
            })
            && !self.view.focus.is_empty()
            && (self.planned.is_empty()
                || self.view.background.is_empty()
                    && self.plan_order()
                    && self
                        .planned
                        .iter()
                        .map(|p| u64::from(p.last.saturating_sub(p.first)) + 1)
                        .sum::<u64>()
                        <= 64)
            && self.citations.len() <= self.view.focus.len()
            && self.citations.iter().all(|c| slots.insert(c.slot))
            && self.citations.iter().chain(&self.planned).all(|c| {
                c.first > 0
                    && c.first <= c.last
                    && c.last - c.first < MAX_EXCERPT_LINES
                    && self.view.focus.get(c.slot).is_some_and(|w| {
                        w.covers_file
                            && w.start_line == Some(1)
                            && w.end_line
                                .is_some_and(|n| c.last <= n && c.last - c.first + 1 < n)
                    })
            })
            && self.view.focus.len() + self.view.background.len() <= MAX_PATHS
            && self
                .view
                .focus
                .iter()
                .chain(&self.view.background)
                .all(|w| {
                    let valid_range = match (w.start_line, w.end_line) {
                        (Some(a), Some(b)) => a > 0 && b >= a && (!w.covers_file || a == 1),
                        (None, None) => w.covers_file,
                        _ => false,
                    };
                    valid_range
                        && paths.insert(&w.path)
                        && w.complete
                        && w.path.len() <= agent_contracts::MAX_RESOURCE_PATH_CHARS
                        && agent_contracts::resource_path_has_exact_identity(&w.path)
                        && agent_contracts::canonical_workspace_relative_path(&w.path).as_ref()
                            == Some(&w.path)
                        && w.revision
                            .as_ref()
                            .is_some_and(|r| r.parse::<agent_contracts::ContentDigest>().is_ok())
                })
    }
}

pub(crate) fn validate(views: &[Investigation], task: Option<TaskId>) -> Result<(), String> {
    if views.len() > MAX_VIEWS
        || views.iter().enumerate().any(|(i, v)| {
            !v.valid()
                || task.is_some_and(|id| v.task_id != id)
                || views[..i].iter().any(|other| v.name == other.name)
        })
    {
        return Err("invalid saved investigation views".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Investigation {
        Investigation {
            name: "billing".into(),
            task_id: TaskId::new(),
            input_id: RuntimeInputId::new(),
            question: Some("Which records changed?".into()),
            citations: Vec::new(),
            planned: Vec::new(),
            view: ReadView {
                focus: vec![FileBodyWindow {
                    path: "data.txt".into(),
                    revision: Some(
                        agent_contracts::ContentDigest::sha256_bytes(b"example").to_string(),
                    ),
                    start_line: Some(3),
                    end_line: Some(9),
                    covers_file: false,
                    complete: true,
                }],
                background: vec![],
            },
        }
    }

    #[test]
    fn named_views_have_bounded_task_owned_identity() {
        let original = sample();
        assert!(validate(std::slice::from_ref(&original), Some(original.task_id)).is_ok());
        assert!(validate(std::slice::from_ref(&original), Some(TaskId::new())).is_err());
        assert!(validate(&[original.clone(), original.clone()], None).is_err());
        let mut slots = vec![];
        for i in 0..=MAX_VIEWS {
            slots.push(Investigation {
                name: format!("slot-{i}"),
                ..original.clone()
            });
            assert_eq!(validate(&slots, None).is_ok(), i < MAX_VIEWS);
        }
        let mut repeated = original.clone();
        repeated.view.background = repeated.view.focus.clone();
        assert!(!repeated.valid());
        let mut oversized = original;
        oversized.question = Some("查".repeat(161));
        assert!(!oversized.valid());
    }

    #[test]
    fn guide_future_view_restores_only_one_disjoint_interval_in_original_order() {
        let mut v = sample();
        let w = &mut v.view.focus[0];
        w.covers_file = true;
        w.start_line = Some(1);
        w.end_line = Some(41);
        let other = FileBodyWindow {
            path: "next.txt".into(),
            ..w.clone()
        };
        v.view.focus.push(other);
        let a = Citation {
            slot: 0,
            first: 5,
            last: 7,
        };
        let b = Citation {
            slot: 1,
            first: 2,
            last: 6,
        };
        let extra = Citation {
            slot: 1,
            first: 35,
            last: 41,
        };
        v.planned = vec![a, b, extra];
        let decoded: Investigation =
            serde_json::from_slice(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(decoded.valid() && decoded.citations.is_empty());
        assert_eq!(decoded.separate_plan(), Some(extra));
        for invalid in [
            vec![b, a, extra],
            vec![a, b, b],
            vec![a, b, extra, extra],
            vec![
                a,
                b,
                Citation {
                    first: 7,
                    last: 8,
                    ..b
                },
            ],
            vec![a, b, Citation { first: 30, ..extra }],
            vec![a, b, Citation { slot: 2, ..extra }],
            vec![a, b, Citation { last: 42, ..extra }],
        ] {
            v.planned = invalid;
            assert!(!v.valid());
        }
    }

    #[test]
    fn guide_planned_lines_need_exact_whole_sources_and_are_not_write_citations() {
        let mut v = sample();
        let interval = Citation {
            slot: 0,
            first: 6,
            last: 9,
        };
        v.planned.push(interval);
        assert!(!v.valid());
        let w = &mut v.view.focus[0];
        w.covers_file = true;
        w.start_line = Some(1);
        w.end_line = Some(25);
        assert!(v.valid());
        let encoded = serde_json::to_value(&v).unwrap();
        assert!(encoded.get("citations").is_none());
        assert_eq!(serde_json::from_value::<Investigation>(encoded).unwrap(), v);
        for bad in [
            Citation {
                slot: 1,
                ..interval
            },
            Citation {
                first: 0,
                ..interval
            },
            Citation {
                first: 12,
                ..interval
            },
            Citation {
                last: 26,
                ..interval
            },
            Citation {
                last: 15,
                ..interval
            },
        ] {
            v.planned[0] = bad;
            assert!(!v.valid());
        }
        v.planned[0] = interval;
        v.planned.push(interval);
        assert!(!v.valid());
        v.planned.clear();
        assert!(serde_json::to_value(&v).unwrap().get("planned").is_none());
    }

    #[test]
    fn view_evidence_checkpoint_is_additive_and_bounded_by_the_original() {
        let mut v = sample();
        let legacy = serde_json::to_value(&v).unwrap();
        assert!(legacy.get("citations").is_none());
        assert_eq!(serde_json::from_value::<Investigation>(legacy).unwrap(), v);
        let good = Citation {
            slot: 0,
            first: 2,
            last: 4,
        };
        v.citations.push(good);
        assert!(!v.valid());
        v.view.focus[0].start_line = Some(1);
        v.view.focus[0].covers_file = true;
        v.view.focus[0].end_line = Some(30);
        assert!(v.valid());
        assert_eq!(
            serde_json::from_value::<Investigation>(serde_json::to_value(&v).unwrap()).unwrap(),
            v
        );
        for (slot, first, last) in [(1, 2, 4), (0, 0, 3), (0, 4, 2), (0, 1, 10), (0, 25, 31)] {
            v.citations[0] = Citation { slot, first, last };
            assert!(!v.valid());
        }
        v.citations = vec![good, good];
        assert!(!v.valid());
    }

    #[test]
    fn clipped_malformed_or_rebased_windows_do_not_pass_validation() {
        for (field, value) in [
            ("revision", serde_json::json!("wrong")),
            ("complete", serde_json::json!(false)),
            ("path", serde_json::json!("../outside")),
            ("start_line", serde_json::json!(0)),
            ("end_line", serde_json::json!(1)),
            ("covers_file", serde_json::json!(true)),
        ] {
            let mut raw = serde_json::to_value(sample()).unwrap();
            raw["view"]["focus"][0][field] = value;
            assert!(
                !serde_json::from_value::<Investigation>(raw)
                    .unwrap()
                    .valid()
            );
        }
        let legacy = serde_json::to_value(crate::execution::ExecutionState::default()).unwrap();
        assert!(legacy.get("investigations").is_none());
        assert!(
            serde_json::from_value::<crate::execution::ExecutionState>(legacy)
                .unwrap()
                .investigations
                .is_empty()
        );
    }
}
