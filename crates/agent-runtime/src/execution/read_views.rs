//! Saved investigation labels are task-local references, never task or file authority.
//! No copies of bodies, access grants, or additional artifact roots.
use agent_contracts::{FileBodyWindow, RuntimeInputId, TaskId};
use serde::{Deserialize, Serialize};

pub(crate) const MAX_VIEWS: usize = 4;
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
}

impl Investigation {
    pub(crate) fn valid(&self) -> bool {
        let mut paths = std::collections::HashSet::new();
        !self.task_id.0.is_nil()
            && !self.input_id.0.is_nil()
            && agent_contracts::validate_note_id(&self.name).is_ok()
            && self.question.as_ref().is_none_or(|q| {
                !q.trim().is_empty() && q.chars().count() <= 160 && !q.chars().any(char::is_control)
            })
            && !self.view.focus.is_empty()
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
