//! Per-input measurements made by a registered verifier. These observations
//! do not authorize execution, certify a user requirement or close a task.
use crate::{ContentDigest, JcsError, VerificationProbe};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[path = "comparison_intent.rs"]
mod intent;
pub use intent::{ExampleStatus, declared_example_status};

pub const MAX_COMPARISON_CASES: usize = 12;
pub const NODE_COMPARISON_CANONICAL_REVISION: &str = "node-compare-v8";
const MAX_RECORDED_CASES: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonOutcome {
    Passed,
    Failed,
    InvalidOriginal,
    Observed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonCase {
    pub input: ContentDigest,
    pub target: String,
    pub mode: String,
    pub expected: Option<ContentDigest>,
    /// Digest of the measured JSON return value in the recipe's canonical form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<ContentDigest>,
    /// Observed return for the same input on the sealed Task baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_observed: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconsiders: Option<ContentDigest>,
    pub outcome: ComparisonOutcome,
}

impl ComparisonCase {
    /// Identity of the arguments actually presented to both Node trees.
    pub fn node_input_digest(module: &str, export: &str, args: &[Value]) -> ContentDigest {
        Self::node_value_digest(&json!([module, export, args]))
    }

    /// Canonical bytes used for Node execution and both measured receipts.
    pub fn node_case_json(value: &Value) -> Result<String, JcsError> {
        crate::jcs::serialize_with_zero_sign(value, true)
    }

    pub fn node_value_digest(value: &Value) -> ContentDigest {
        let encoded = Self::node_case_json(value).expect("JSON values have finite numbers");
        ContentDigest::sha256_bytes(encoded.as_bytes())
    }

    pub fn is_valid(&self) -> bool {
        !self.target.is_empty()
            && self.target.len() <= 353
            && !self.target.chars().any(char::is_control)
            && self
                .basis
                .as_ref()
                .is_none_or(|s| s.len() <= 200 && !s.chars().any(char::is_control))
            && match self.mode.as_str() {
                "change" => {
                    self.expected.is_some()
                        && self.reconsiders.is_none()
                        && matches!(
                            self.outcome,
                            ComparisonOutcome::Passed | ComparisonOutcome::Failed
                        )
                }
                "preserve" => {
                    self.expected.is_none() && self.outcome != ComparisonOutcome::Observed
                }
                "observe" => {
                    self.expected.is_none()
                        && self.reconsiders.is_none()
                        && self.outcome == ComparisonOutcome::Observed
                }
                _ => false,
            }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonObservation {
    pub case: ComparisonCase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<crate::OperationId>,
    pub directive_revision: u64,
    #[serde(default)]
    pub workspace_revision: u64,
    pub recipe: VerificationProbe,
    pub source: ContentDigest,
    pub baseline: Option<ContentDigest>,
    pub call_id: String,
    pub artifact: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reassessed_by: Option<ComparisonReassessment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_failure: Option<ComparisonFailure>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonFailure {
    pub source: ContentDigest,
    pub call_id: String,
}

impl ComparisonObservation {
    pub fn needs_recheck(&self) -> bool {
        self.reassessed_by.is_none()
            && (self.case.outcome == ComparisonOutcome::Failed
                || self.previous_failure.as_ref().is_some_and(|f| {
                    f.source == self.source || self.case.outcome != ComparisonOutcome::Passed
                }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonReassessment {
    pub source: ContentDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<crate::OperationId>,
    #[serde(default)]
    pub workspace_revision: u64,
    pub baseline: ContentDigest,
    pub call_id: String,
    /// Older records could only be remeasured against the original.
    #[serde(default)]
    pub changed_expectation: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub corrected_unchanged_assertion: bool,
}

fn corrects_unchanged_assertion(
    prior: &ComparisonObservation,
    current: &ComparisonObservation,
) -> bool {
    prior.case.mode == "change"
        && current.case.mode == "change"
        && prior.case.outcome == ComparisonOutcome::Failed
        && current.case.outcome == ComparisonOutcome::Passed
        && prior.case.expected != current.case.expected
        && prior.source == current.source
        && prior.baseline.is_some()
        && prior.baseline == current.baseline
        && prior.operation_id.is_some()
        && current.operation_id.is_some()
        && prior.operation_id != current.operation_id
        && current.case.observed.is_some_and(|actual| {
            current.case.expected == Some(actual)
                && current.case.original_observed == Some(actual)
                && prior.case.observed == Some(actual)
                && prior.case.original_observed == Some(actual)
        })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct MeasuredComparison {
    pub cases: Vec<ComparisonCase>,
    pub baseline: Option<ContentDigest>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonHistory {
    pub rows: Vec<ComparisonObservation>,
    pub omitted: usize,
}

impl ComparisonHistory {
    /// A remeasurement supplies an observation, not a decision about which user
    /// requirement applies. A stale, evicted or subsequently inconsistent proof
    /// cannot stand in for the failed measurement.
    pub fn measurement_for<'a>(
        &'a self,
        row: &'a ComparisonObservation,
    ) -> Option<&'a ComparisonObservation> {
        let Some(proof) = &row.reassessed_by else {
            return Some(row);
        };
        self.rows.iter().rev().find(|r| {
            r.directive_revision == row.directive_revision
                && r.recipe == row.recipe
                && r.case.input == row.case.input
                && r.case.target == row.case.target
                && r.call_id == proof.call_id
                && r.workspace_revision == proof.workspace_revision
                && proof
                    .operation_id
                    .is_none_or(|id| r.operation_id == Some(id))
                && r.source == proof.source
                && r.case.outcome == ComparisonOutcome::Passed
                && !r.needs_recheck()
                && if proof.corrected_unchanged_assertion {
                    r.baseline == Some(proof.baseline) && corrects_unchanged_assertion(row, r)
                } else if proof.changed_expectation {
                    r.case.mode == "change"
                } else {
                    r.case.mode == "preserve" && r.baseline == Some(proof.baseline)
                }
        })
    }

    pub fn intent_needs_review(
        &self,
        row: &ComparisonObservation,
        directive: Option<&str>,
    ) -> bool {
        let measured = self.measurement_for(row);
        match measured.map(|r| declared_example_status(r, directive)) {
            Some(ExampleStatus::Contradicted) => true,
            Some(ExampleStatus::Matched) => false,
            Some(ExampleStatus::Unconfirmed)
                if row
                    .reassessed_by
                    .as_ref()
                    .is_some_and(|proof| proof.corrected_unchanged_assertion) =>
            {
                false // The stale assertion is corrected; user intent is still unconfirmed.
            }
            _ => row.reassessed_by.is_some() || row.needs_recheck(),
        }
    }

    pub fn is_bounded(&self) -> bool {
        self.rows.len() <= MAX_RECORDED_CASES
            && self.rows.iter().all(|r| {
                r.case.is_valid()
                    && r.call_id.len() <= 128
                    && r.artifact.as_ref().is_none_or(|s| s.len() <= 512)
                    && r.previous_failure
                        .as_ref()
                        .is_none_or(|f| f.call_id.len() <= 128)
                    && r.reassessed_by
                        .as_ref()
                        .is_none_or(|f| f.call_id.len() <= 128)
                    && r.recipe.recipe_id == "node.compare"
                    && r.recipe.recipe_revision.len() <= 128
                    && r.recipe.definition_digest.len() <= 128
            })
    }

    pub fn record(&mut self, mut row: ComparisonObservation) {
        if !row.case.is_valid()
            || row.call_id.len() > 128
            || row.artifact.as_ref().is_some_and(|s| s.len() > 512)
        {
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        let same_input = |prior: &ComparisonObservation| {
            prior.directive_revision == row.directive_revision
                && prior.recipe == row.recipe
                && prior.case.input == row.case.input
                && prior.case.target == row.case.target
        };
        if row.case.outcome == ComparisonOutcome::Passed {
            for prior in &mut self.rows {
                if !same_input(prior) || prior.case.outcome != ComparisonOutcome::Failed {
                    continue;
                }
                let original = row.case.mode == "preserve"
                    && row.case.reconsiders.is_some()
                    && prior.case.mode == "change"
                    && prior.case.expected == row.case.reconsiders;
                let changed = row.case.mode == "change"
                    && prior.case.mode == "preserve"
                    && row.source == prior.source
                    && row.case.observed.is_some()
                    && row.case.observed == prior.case.observed;
                let corrected = corrects_unchanged_assertion(prior, &row);
                if (original || changed || corrected)
                    && let Some(baseline) = row.baseline.or(prior.baseline)
                {
                    prior.reassessed_by = Some(ComparisonReassessment {
                        operation_id: row.operation_id,
                        source: row.source,
                        workspace_revision: row.workspace_revision,
                        baseline,
                        call_id: row.call_id.clone(),
                        changed_expectation: changed || corrected,
                        corrected_unchanged_assertion: corrected,
                    });
                }
            }
        }
        if let Some(i) = self.rows.iter().position(|prior| {
            same_input(prior)
                && prior.case.mode == row.case.mode
                && prior.case.expected == row.case.expected
                && prior.baseline == row.baseline
        }) {
            let prior = self.rows.remove(i);
            row.previous_failure = if prior.case.outcome == ComparisonOutcome::Failed {
                Some(ComparisonFailure {
                    source: prior.source,
                    call_id: prior.call_id,
                })
            } else {
                prior.previous_failure
            };
        } else if self.rows.len() >= MAX_RECORDED_CASES {
            self.omitted = self.omitted.saturating_add(1);
            let disposable = self
                .rows
                .iter()
                .position(|r| r.directive_revision != row.directive_revision || !r.needs_recheck());
            if let Some(i) = disposable {
                self.rows.remove(i);
            } else {
                return;
            }
        }
        self.rows.push(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(
        input: u8,
        expected: Option<u8>,
        outcome: ComparisonOutcome,
        source: u8,
    ) -> ComparisonObservation {
        let digest = |n| ContentDigest::from_bytes([n; 32]);
        ComparisonObservation {
            case: ComparisonCase {
                input: digest(input),
                target: "lib.cjs/show".into(),
                mode: if expected.is_some() {
                    "change"
                } else {
                    "preserve"
                }
                .into(),
                expected: expected.map(digest),
                observed: None,
                original_observed: None,
                basis: None,
                reconsiders: None,
                outcome,
            },
            directive_revision: 1,
            operation_id: None,
            workspace_revision: 0,
            recipe: VerificationProbe {
                recipe_id: "node.compare".into(),
                recipe_revision: "v2".into(),
                definition_digest: "definition".into(),
            },
            source: digest(source),
            baseline: expected.is_none().then_some(digest(0)),
            call_id: format!("call-{input}-{source}"),
            artifact: None,
            reassessed_by: None,
            previous_failure: None,
        }
    }
    #[test]
    fn unrelated_or_rewritten_expectations_cannot_retire_a_counterexample() {
        use ComparisonOutcome::{Failed, Passed};
        let mut history = ComparisonHistory::default();
        history.record(observation(1, Some(2), Failed, 4));
        history.record(observation(2, Some(2), Passed, 4));
        history.record(observation(1, Some(3), Passed, 4));
        assert_eq!(history.rows.iter().filter(|r| r.needs_recheck()).count(), 1);
        history.record(observation(1, Some(2), Passed, 4));
        assert!(history.rows.last().unwrap().needs_recheck());
        history.record(observation(1, Some(2), Passed, 5));
        assert!(!history.rows.last().unwrap().needs_recheck());
        assert!(history.rows.last().unwrap().previous_failure.is_some());
        history.record(observation(1, Some(2), Failed, 6));
        let mut reviewed = observation(1, None, Passed, 6);
        reviewed.case.reconsiders = Some(ContentDigest::from_bytes([2; 32]));
        reviewed.directive_revision = 2;
        history.record(reviewed.clone());
        assert!(history.rows.iter().any(|r| r.needs_recheck()));
        reviewed.directive_revision = 1;
        history.record(reviewed);
        assert!(
            history
                .rows
                .iter()
                .any(|r| r.case.outcome == Failed && r.reassessed_by.is_some())
        );
        assert!(!history.rows.iter().any(|r| r.needs_recheck()));
    }

    #[test]
    fn corrects_a_wrong_assertion_only_with_the_same_input_and_two_native_versions() {
        use ComparisonOutcome::{Failed, Passed};
        let digest = |n| ContentDigest::from_bytes([n; 32]);
        let mut prior = observation(1, Some(10), Failed, 4);
        prior.operation_id = Some(crate::OperationId::new());
        prior.baseline = Some(digest(3));
        prior.case.observed = Some(digest(20));
        prior.case.original_observed = Some(digest(20));
        let mut corrected = observation(1, Some(20), Passed, 4);
        corrected.call_id = "native-remeasure".into();
        corrected.operation_id = Some(crate::OperationId::new());
        corrected.baseline = prior.baseline;
        corrected.case.observed = Some(digest(20));
        corrected.case.original_observed = Some(digest(20));

        for rejected in [
            {
                let mut row = corrected.clone();
                row.case.input = digest(2);
                row
            },
            {
                let mut row = corrected.clone();
                row.source = digest(5);
                row
            },
            {
                let mut row = corrected.clone();
                row.baseline = Some(digest(6));
                row
            },
            {
                let mut row = corrected.clone();
                row.case.original_observed = None;
                row
            },
            {
                let mut row = corrected.clone();
                row.operation_id = prior.operation_id;
                row
            },
        ] {
            let mut history = ComparisonHistory::default();
            history.record(prior.clone());
            history.record(rejected);
            assert!(history.intent_needs_review(&history.rows[0], None));
        }

        let mut history = ComparisonHistory::default();
        history.record(prior);
        history.record(corrected);
        let failed = &history.rows[0];
        assert!(
            failed
                .reassessed_by
                .as_ref()
                .unwrap()
                .corrected_unchanged_assertion
        );
        assert!(!history.intent_needs_review(failed, None));
        history.rows.pop();
        assert!(history.intent_needs_review(&history.rows[0], None));
    }

    #[test]
    fn remeasured_input_can_contradict_the_current_user_example_in_either_direction() {
        let mut history = ComparisonHistory::default();
        let input = serde_json::json!(["lib.cjs", "show", ["elm"]]);
        let identity = ContentDigest::sha256_bytes(input.to_string().as_bytes());
        let actual = ContentDigest::from_bytes(
            *crate::ArgumentDigest::from_json(&serde_json::json!("elm")).as_bytes(),
        );
        let mut red = observation(0, Some(1), ComparisonOutcome::Failed, 3);
        red.case.input = identity;
        red.case.observed = Some(actual);
        history.record(red);
        let mut pass = observation(0, None, ComparisonOutcome::Passed, 3);
        pass.case.input = identity;
        pass.case.observed = Some(actual);
        pass.case.reconsiders = Some(ContentDigest::from_bytes([1; 32]));
        history.record(pass);
        let row = &history.rows[0];
        let changed = "For the public function show(name), add brackets. For input elm the required new output is exactly [elm].";
        let keep = "For the public function show(name), preserve its output. For input elm the required output is exactly elm.";
        assert!(history.intent_needs_review(row, Some(changed)));
        assert!(!history.intent_needs_review(row, Some(keep)));
        assert!(history.intent_needs_review(row, Some("Consider the existing output.")));
        let data = r#"{"module":"lib.cjs","export":"show","args":["elm"],"expected":"elm"}"#;
        let block = format!("```verify-example\n{data}\n```");
        assert!(!history.intent_needs_review(row, Some(&block)));
        assert!(history.intent_needs_review(row, Some(&format!("````text\n{block}\n````"))));
        assert!(history.intent_needs_review(
            row,
            Some(&format!(
                "{block}\n{}",
                block.replace(r#""expected":"elm""#, r#""expected":"[elm]""#)
            ))
        ));
        let mut first = observation(2, None, ComparisonOutcome::Failed, 4);
        first.case.observed = Some(actual);
        history.record(first);
        let mut next = observation(2, Some(5), ComparisonOutcome::Passed, 4);
        next.case.observed = Some(actual);
        history.record(next);
        assert!(
            history.rows[2]
                .reassessed_by
                .as_ref()
                .unwrap()
                .changed_expectation
        );
    }
}
