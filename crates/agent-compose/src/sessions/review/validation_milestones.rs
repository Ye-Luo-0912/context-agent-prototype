use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use agent_contracts::{
    OperationId, RunId, ValidationCheckRelations, ValidationInvalidationReason,
    ValidationObservationView, validation_check_definition,
};
use agent_runtime::TaskRecordSnapshot;
use agent_workspace::ConfinedDir;
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Milestone {
    pub(super) id: String,
    pub(super) requirement: String,
    definition: String,
    relations: Option<ValidationCheckRelations>,
    source_paths: Vec<String>,
    pub(super) sources_match: Option<bool>,
    last_observation: Option<Receipt>,
    invalidation: Option<ValidationInvalidationReason>,
    pub(super) followup: Option<&'static str>,
    pub(super) dependencies_to_review: Vec<String>,
}

#[derive(Serialize)]
struct Receipt {
    call_id: String,
    tool: String,
    run_id: Option<RunId>,
    operation_id: Option<OperationId>,
    observation_window_ms: (u64, u64),
    applies_to_definition: bool,
    evidence_ref: Option<String>,
}

impl Receipt {
    fn from_observation(row: &ValidationObservationView, current_definition: bool) -> Self {
        let identity = row
            .invocation
            .as_ref()
            .map(|invocation| &invocation.identity);
        Self {
            call_id: row.call_id.clone(),
            tool: row.tool_name.clone(),
            run_id: identity.map(|id| id.run_id),
            operation_id: identity.map(|id| id.operation_id),
            observation_window_ms: row.observation_window_ms,
            applies_to_definition: current_definition,
            evidence_ref: row.output_ref.clone(),
        }
    }
}

pub(super) fn project(workspace: &Path, task: &TaskRecordSnapshot) -> Vec<Milestone> {
    let root = ConfinedDir::open_root(workspace).ok();
    let mut checked_sources = BTreeMap::new();
    let mut milestones = Vec::new();
    for mut row in task
        .resume
        .project_validation_checks(&task.anchor.validation_checks)
    {
        if row.detached {
            continue;
        }
        let mut matched = 0;
        let mut changed = false;
        let observation = row.observation.as_ref();
        if let Some(observation) = observation {
            for path in &row.proposal.source_paths {
                let Some(prior) = observation
                    .source_versions
                    .iter()
                    .find(|source| source.path == *path)
                    .and_then(|source| source.revision.as_deref())
                else {
                    continue;
                };
                let current = checked_sources.entry(path.clone()).or_insert_with(|| {
                    let root = root.as_ref()?;
                    if path.contains(':')
                        || path.split('/').any(|part| {
                            part.eq_ignore_ascii_case(".focus-agent")
                                || part.eq_ignore_ascii_case(".git")
                        })
                    {
                        return None;
                    }
                    root.file_revision(Path::new(path))
                        .ok()
                        .map(|digest| digest.to_string())
                });
                match current.as_deref() {
                    Some(current) if current == prior => matched += 1,
                    Some(_) => changed = true,
                    None => {}
                }
            }
        }
        row.source_basis_current = if changed {
            Some(false)
        } else if matched > 0 && matched == row.proposal.source_paths.len() {
            Some(true)
        } else {
            None
        };
        let followup = if changed {
            Some("source_changed")
        } else if row.prior_observation.is_some() {
            Some("definition_changed")
        } else {
            row.delivery_followup().or_else(|| {
                (!row.proposal.source_paths.is_empty() && row.source_basis_current.is_none())
                    .then_some("source_unconfirmed")
            })
        };
        let last_observation = observation
            .or(row.prior_observation.as_ref())
            .map(|observed| Receipt::from_observation(observed, observation.is_some()));
        let definition = validation_check_definition(&row.proposal);
        milestones.push(Milestone {
            id: row.proposal.id,
            requirement: row.proposal.requirement,
            definition,
            relations: row.proposal.relations,
            source_paths: row.proposal.source_paths,
            sources_match: row.source_basis_current,
            last_observation,
            invalidation: row
                .basis
                .and_then(|basis| basis.invalidated.map(|invalid| invalid.reason)),
            followup,
            dependencies_to_review: Vec::new(),
        });
    }
    project_dependency_followups(&mut milestones);
    milestones
}

fn project_dependency_followups(milestones: &mut [Milestone]) {
    let latest: BTreeMap<_, _> = milestones
        .iter()
        .filter_map(|row| {
            let receipt = row.last_observation.as_ref()?;
            Some((row.id.clone(), receipt.observation_window_ms))
        })
        .collect();
    let mut pending = BTreeSet::new();
    for row in milestones.iter_mut() {
        if let (Some(relations), Some((start, _))) = (&row.relations, latest.get(&row.id)) {
            row.dependencies_to_review.extend(
                relations
                    .depends_on
                    .iter()
                    .filter(|id| latest.get(*id).is_some_and(|(_, end)| end > start))
                    .cloned(),
            );
        }
        if row.followup.is_some() || !row.dependencies_to_review.is_empty() {
            pending.insert(row.id.clone());
        }
    }
    loop {
        let before = pending.len();
        for row in milestones.iter() {
            if row
                .relations
                .as_ref()
                .is_some_and(|relations| relations.depends_on.iter().any(|id| pending.contains(id)))
            {
                pending.insert(row.id.clone());
            }
        }
        if pending.len() == before {
            break;
        }
    }
    for row in milestones {
        if let Some(relations) = &row.relations {
            for id in &relations.depends_on {
                if pending.contains(id) && !row.dependencies_to_review.contains(id) {
                    row.dependencies_to_review.push(id.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn milestone(id: &str, depends_on: &[&str]) -> Milestone {
        Milestone {
            id: id.into(),
            requirement: id.into(),
            definition: String::new(),
            relations: Some(ValidationCheckRelations {
                parent_id: None,
                depends_on: depends_on.iter().map(|id| (*id).into()).collect(),
            }),
            source_paths: Vec::new(),
            sources_match: Some(true),
            last_observation: None,
            invalidation: None,
            followup: None,
            dependencies_to_review: Vec::new(),
        }
    }

    #[test]
    fn change_propagates_to_transitive_dependents_without_disturbing_an_independent_milestone() {
        let mut rows = [
            milestone("shipping", &["api"]),
            milestone("api", &["migration"]),
            milestone("migration", &[]),
            milestone("reporting", &[]),
        ];
        rows[2].followup = Some("source_changed");
        project_dependency_followups(&mut rows);
        assert_eq!(rows[0].dependencies_to_review, ["api"]);
        assert_eq!(rows[1].dependencies_to_review, ["migration"]);
        assert!(rows[3].dependencies_to_review.is_empty());
        assert_eq!(rows[3].sources_match, Some(true));
    }
}
