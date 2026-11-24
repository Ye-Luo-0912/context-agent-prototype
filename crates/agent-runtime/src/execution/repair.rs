//! A single retained witness for the current execution incident. This is a
//! bounded attention index into the failure ledger, not a scheduler, proof of
//! loaded code, authorization, or a second task-completion state machine.
use agent_contracts::{ValidationCheckProposal, ValidationObservationView};

use super::state::{ExecutionState, OperationIdentity, same_operation, same_validation_subject};

pub(super) fn observation_digest(
    observation: &ValidationObservationView,
) -> agent_contracts::ContentDigest {
    agent_contracts::ContentDigest::sha256_bytes(
        &serde_json::to_vec(observation).expect("observation serializes"),
    )
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepairFocus {
    witness_digest: agent_contracts::ContentDigest,
    directive_revision: u64,
    check_id: Option<String>,
    observation: ValidationObservationView,
}

impl ExecutionState {
    pub(super) fn repair_observation(&self) -> Option<&ValidationObservationView> {
        let focus = self.repair_focus.as_ref()?;
        (focus.directive_revision == self.directive_revision
            && self
                .failed_commands
                .iter()
                .any(|row| row.native_observation_digest == Some(focus.witness_digest)))
        .then_some(&focus.observation)
    }

    pub(super) fn update_repair_focus(
        &mut self,
        identity: &OperationIdentity,
        call_id: &str,
        failed: bool,
    ) {
        if self.repair_observation().is_none() {
            self.repair_focus = None;
        }
        if !failed {
            return;
        }
        let Some(row) = self
            .failed_commands
            .iter()
            .find(|row| same_operation(row, identity))
        else {
            return;
        };
        let Some(observation) = self
            .validation_observations
            .iter()
            .find(|row| row.call_id == call_id)
        else {
            return;
        };
        // Native labels alone do not prove membership of an active plan.
        // Only Actor's successful active-check association may retarget it.
        if self.repair_focus.is_none() {
            let Some(witness_digest) = row.native_observation_digest else {
                return;
            };
            self.repair_focus = Some(RepairFocus {
                witness_digest,
                directive_revision: self.directive_revision,
                check_id: None,
                observation: observation.clone(),
            });
        }
    }

    pub(crate) fn select_repair_check(
        &mut self,
        check: &ValidationCheckProposal,
        output: &agent_contracts::ToolOutput,
        argument_digest: &str,
    ) {
        let Some(check_row) = self.validation_check_observations.iter().find(|row| {
            row.id == check.id
                && row.definition == agent_contracts::validation_check_definition(check)
                && row.observation.call_id == output.call_id
        }) else {
            return;
        };
        let observation = &check_row.observation;
        if !super::validation::observation_needs_attention(observation) {
            // Starting a retry or receiving an unrelated positive candidate
            // does not settle the retained failure. Keep only this check's
            // original, still-ledger-backed witness; explicit check switching
            // and actual resolution continue to release attention.
            let retains_witness = self
                .repair_focus
                .as_ref()
                .is_some_and(|focus| focus.check_id.as_deref() == Some(check.id.as_str()))
                && check_row
                    .unresolved
                    .as_ref()
                    .zip(self.repair_observation())
                    .is_some_and(|(prior, witness)| prior.observation == *witness);
            if !retains_witness {
                self.repair_focus = None;
            }
            return;
        }
        let retained = self.repair_observation().cloned();
        let row = self.failed_commands.iter_mut().find(|row| {
            row.tool_name == output.tool_name
                && row.argument_digest == argument_digest
                && row.native_observation_digest.is_some()
                && same_validation_subject(
                    row.validation_scope.as_ref(),
                    observation.declared_scope.as_ref(),
                )
        });
        self.repair_focus = row.map(|row| {
            let observation = retained
                .filter(|original| {
                    row.native_observation_digest == Some(observation_digest(original))
                })
                .unwrap_or_else(|| observation.clone());
            let witness = observation_digest(&observation);
            row.native_observation_digest = Some(witness);
            RepairFocus {
                witness_digest: witness,
                directive_revision: self.directive_revision,
                check_id: Some(check.id.clone()),
                observation,
            }
        });
    }

    pub(super) fn repair_source_paths(&self, checks: &[ValidationCheckProposal]) -> Vec<String> {
        let Some(observation) = self.repair_observation() else {
            return Vec::new();
        };
        // A removed/redefined proposal keeps its negative history, but cannot
        // monopolize material selection for the active plan.
        if let Some(check_id) = self
            .repair_focus
            .as_ref()
            .and_then(|focus| focus.check_id.as_ref())
        {
            return checks
                .iter()
                .find(|check| &check.id == check_id)
                .filter(|check| {
                    self.validation_check_observations.iter().any(|row| {
                        row.id == check.id
                            && row.definition == agent_contracts::validation_check_definition(check)
                    })
                })
                .map(|check| check.source_paths.clone())
                .unwrap_or_default();
        }
        observation
            .source_versions
            .iter()
            .map(|source| source.path.clone())
            .collect()
    }

    pub(super) fn validate_repair_focus(&self) -> Result<(), String> {
        let Some(focus) = &self.repair_focus else {
            return Ok(());
        };
        if focus.witness_digest != observation_digest(&focus.observation)
            || focus.directive_revision != self.directive_revision
            || focus
                .check_id
                .as_ref()
                .is_some_and(|id| !agent_contracts::valid_validation_check_id(id))
            || !super::validation::validate_observation(&focus.observation)
            || !super::validation::observation_needs_attention(&focus.observation)
            || !self.failed_commands.iter().any(|row| {
                row.native_observation_digest == Some(focus.witness_digest)
                    && row.tool_name == focus.observation.tool_name
                    && same_validation_subject(
                        row.validation_scope.as_ref(),
                        focus.observation.declared_scope.as_ref(),
                    )
            })
        {
            return Err("invalid retained execution-repair witness".into());
        }
        Ok(())
    }
}
