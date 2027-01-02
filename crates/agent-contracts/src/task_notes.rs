//! Task-local model notes and immutable observation bindings. Note text is
//! an interpretation. Only the original execution and acceptance ledgers
//! decide whether an operation succeeded or a task is complete.
use serde::{Deserialize, Serialize};
mod plan;
pub use plan::{GuideRange, IntegerStep, RuleExample, RuleStep, TaskNotePlan};

use crate::{
    AgentError, AgentResult, ContentDigest, FileBodyWindow, ResourceKey, RunId, RuntimeInputId,
    TaskId, ToolFailureClass, TurnId, VerificationProbe,
};

pub const MAX_TASK_NOTES: usize = 16;

/// One explicitly quoted source identifier, not an unqualified keyword
/// or a path. Shared by navigation proposals and opt-in guide discovery.
pub fn quoted_guide_symbol(text: &str) -> Option<&str> {
    let mut parts = text.split('`');
    parts.next()?;
    let name = parts.next()?;
    parts.next()?;
    (parts.next().is_none()
        && (4..=48).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphabetic()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then_some(name)
}

pub const MAX_TASK_NOTE_TEXT: usize = 400;
pub const MAX_TASK_NOTE_SOURCES: usize = 4;
pub const MAX_TASK_NOTE_BYTES: usize = 8192;
pub const MAX_RESUME_NOTES: usize = 2;

/// A reference within the active task. The actor resolves it against the
/// current note ledger before committing the associated next action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskResumeNote {
    pub id: String,
    pub revision: u64,
}

pub fn validate_resume_notes(action: Option<&str>, notes: &[TaskResumeNote]) -> Result<(), String> {
    if action.is_none_or(|v| v.trim().is_empty()) || !(1..=MAX_RESUME_NOTES).contains(&notes.len())
    {
        return Err(
            "resume_notes requires a nonempty next_action and one or two task note references"
                .into(),
        );
    }
    for (index, note) in notes.iter().enumerate() {
        validate_note_id(&note.id)?;
        if note.revision == 0 || notes[..index].iter().any(|other| other.id == note.id) {
            return Err(
                "resume_notes requires distinct note IDs and their current positive revisions"
                    .into(),
            );
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNoteKind {
    Finding,
    /// A provisional interpretation that may precede source collection.
    Hypothesis,
    Work,
    Failure,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNoteScope {
    #[default]
    Task,
    /// Proposed applicability tied to the observed sources. The claim remains advisory.
    Sources,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskNoteBasis {
    pub scope: TaskNoteScope,
    /// Optional model proposal. No execution or publication rights.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Box<TaskNotePlan>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directive_id: Option<RuntimeInputId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directive_digest: Option<ContentDigest>,
}

/// Task-local presentation preference. It never travels with a published
/// claim and carries no evidence, authorization or retention guarantee.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNoteAttention {
    #[default]
    Auto,
    Focus,
    Background,
    /// Keep the claim out of ordinary context until explicitly relevant.
    /// A confirmed source change can prompt the model to reassess it.
    Watch,
}

/// A local, reversible presentation choice for a single consulted public
/// guide. It never changes a publication, grants access or proves a claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideVerdict {
    Useful,
    Defer,
    Retire,
    Reset,
}

/// A local operator's report about one delivered reply. A result says
/// nothing about the correctness of a guide or a verification obligation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyResult {
    Worked,
    NeedsCorrection,
    Withdrawn,
}

/// An optional operator explanation for one delivered result. A complaint
/// about cost needs an actual corresponding investigation on that reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideFeedbackReason {
    MissedCondition,
    PrematureAnswer,
    UnproductiveSearch,
    RedundantReview,
}

impl GuideFeedbackReason {
    pub fn valid_for(self, result: ReplyResult, observed: Option<GuideInvestigation>) -> bool {
        match self {
            Self::MissedCondition | Self::PrematureAnswer => result == ReplyResult::NeedsCorrection,
            Self::UnproductiveSearch => {
                result == ReplyResult::Worked && observed == Some(GuideInvestigation::Search)
            }
            Self::RedundantReview => {
                result == ReplyResult::Worked && observed == Some(GuideInvestigation::Independent)
            }
        }
    }
}

/// Operator preference. Never inferred from a reply, forecast or grade.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum EffortGuidance {
    #[default]
    Off,
    Adaptive,
    Detailed,
}

/// Operator preference for a bounded post-read search opportunity.
/// All variants use the normal model input limits and tool permissions.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SearchContinuity {
    #[default]
    Off,
    Automatic,
    Requested,
}

/// Optional prediction on an initial read. Neither a command nor a grade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideExpectation {
    Originals,
    Check,
    Independent,
}

/// Actual evidence acquired by the parent before committing its reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideInvestigation {
    Originals,
    Search,
    Verification,
    Expanded,
    Independent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideEffort {
    pub expected: GuideExpectation,
    pub observed: GuideInvestigation,
    /// Includes the reply and any ordinary draft reviews.
    pub parent_decisions: u16,
    pub child_decisions: u16,
}

/// A bounded operator view. No earlier question, response, or file names
/// are needed to locate a committed turn and review its result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideResultView {
    pub turn_id: TurnId,
    pub memory_id: crate::ContentDigest,
    pub guide_revision: u64,
    pub used_guide: bool,
    pub read_followup: bool,
    /// This prior reply occupies a dormant position. Its reports still count.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_method_reserve: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<GuideEffort>,
    /// Observed recipe exit only. This is independent of the operator's report.
    pub check_passed: Option<bool>,
    /// Existing reports may be withdrawn while paused.
    pub learning_paused: bool,
    pub feedback_revision: u64,
    pub result: Option<ReplyResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<GuideFeedbackReason>,
}

/// Controls the contribution of this task to navigation statistics.
/// Forget drops active samples, never a note, publication or audit record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideLearningAction {
    Local,
    Pause,
    Resume,
    Forget,
    /// Test a route on a repeat of the question or on other questions
    /// about the same publication. The runtime supplies the benchmark.
    TestDirectSame,
    TestDirectRelated,
    TestGuideSame,
    TestGuideRelated,
    /// An explicit hypothesis about co-reading the same independent
    /// originals on a different question. Skip mutes this one invitation.
    TestBatchRelated,
    SkipBatch,
    /// Test whether supplied file paths are a better starting point
    /// than locating an already named symbol again.
    TestNamedFirst,
    SkipNamedFirst,
    WithdrawTrial,
    RememberMethod,
    RetireMethod,
    PauseMethod,
    /// Stop surfacing a method, but let the owner review newly rated
    /// independent demand on the original evidence.
    ShelveMethod,
    /// Suspend one explicitly listed field set. The other cases keep their own lineage.
    PauseCase,
    /// Recheck the owner's original evidence before enabling a suspended case.
    RecheckCase,
    MergeMethod,
    RecheckMethod,
    /// Keep this version after reviewing its current, bounded evidence.
    KeepMethod,
    /// Propose or withdraw a conditional reading strategy for two or
    /// three independently evaluated cases of the same practice.
    GeneralizeMethod,
    WithdrawStrategy,
    /// A separate hypothesis about the value of independent review on
    /// two explicitly compared practices. Only its typed guard can travel.
    DistillReviewRule,
    WithdrawReviewRule,
    /// Decline to generalize this particular correction. Never grades
    /// the answer or withdraws a working method.
    SkipMethod,
}

/// An evidence collection practice. These are instructions to the local
/// learning control only. None of these values grants a tool operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideMethodCheck {
    TraceUses,
    ReadTogether,
    RecheckSuite,
}

/// The model can leave a small local disposition instead of a claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideMethodSkipReason {
    OneOff,
    Uncertain,
    Costly,
    AlreadyCovered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideMethodDisposition {
    Skipped(GuideMethodSkipReason),
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideMethodDecision {
    pub id: crate::OperationId,
    pub basis_turn: TurnId,
    pub basis: GuideMethodBasis,
    pub disposition: GuideMethodDisposition,
}

/// A declared purpose is a hypothesis. Only the reader can judge whether
/// its new task has this purpose. Never infer it from keyword counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideMethodPurpose {
    Definition,
    Behavior,
    Callers,
    Exception,
    Verification,
}

/// A model-authored partition of the questions about one focus. All
/// fields must be distinct, quoted and grounded. Unlisted sets abstain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideMethodCase {
    pub fields: Vec<String>,
    pub check: GuideMethodCheck,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub try_related: bool,
    /// If present, only an explicit fit decision on the reader's first
    /// originals can contribute to the method's track record.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "explicit_case_field"
    )]
    pub purpose: Option<GuideMethodPurpose>,
    /// A separately grounded case for another spelling or entry point.
    /// The primary case must also be present. Each has its own history.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "explicit_case_field"
    )]
    pub alternate_focus: Option<String>,
}

fn explicit_case_field<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideMethodState {
    Paused,
    Shelved,
    /// A local reference to one equivalent active revision. No text,
    /// evidence or ownership is copied from the other task.
    Merged {
        peer: ContentDigest,
    },
    Active,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideMethodControl {
    pub id: crate::OperationId,
    pub method_id: crate::OperationId,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<crate::OperationId>,
    pub state: GuideMethodState,
    /// Present only for a single case. In that event method_id identifies
    /// the edit that introduced this case, even across sibling edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case_scope: Option<ContentDigest>,
}

/// An owner's acknowledgment of the observed outcomes. The basis is
/// runtime-derived and never supplied as a model argument. Keeping a
/// method has no effect on evidence, grades or eligibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideMethodReview {
    pub id: crate::OperationId,
    pub method_id: crate::OperationId,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<crate::OperationId>,
    pub basis: ContentDigest,
    /// Wait for further independent reports on a favorable review.
    /// Contrary evidence and changes of basis still take priority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_after: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideStrategyGuard {
    CallerOverride,
    DifferentConditions,
    VerificationRequired,
}

/// The text stays with the author. Another reader can receive the
/// typed exception and the procedure, never the private explanation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideStrategy {
    pub principle: String,
    pub counterexample: String,
    pub unless: GuideStrategyGuard,
}

impl GuideStrategy {
    pub fn validate(&self) -> Result<(), String> {
        if self.principle == self.counterexample
            || !method_line(&self.principle)
            || !method_line(&self.counterexample)
        {
            return Err("Supply distinct nonempty single lines of at most 256 UTF-8 bytes for the shared principle and its counterexample.".into());
        }
        Ok(())
    }
}

/// Only the runtime binds a generalization to the exact active controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideStrategyEdit {
    pub id: crate::OperationId,
    pub method_id: crate::OperationId,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<crate::OperationId>,
    pub basis: ContentDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unless: Option<GuideStrategyGuard>,
}

/// Private, model-authored claims. Cross-task projections carry the
/// typed check and match the focus against the new directive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideMethod {
    pub focus: String,
    /// Optional second name required in both the original evidence and
    /// a subsequent question. Does not grant access to any source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_quoted: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "method_cases"
    )]
    pub cases: Vec<GuideMethodCase>,
    pub check: GuideMethodCheck,
    pub principle: String,
    pub counterexample: String,
}

// Omission keeps the legacy method. A supplied empty partition could
// otherwise accidentally turn a narrowly intended edit into a broad one.
fn method_cases<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<GuideMethodCase>, D::Error> {
    let cases = Vec::<GuideMethodCase>::deserialize(d)?;
    if !(1..=3).contains(&cases.len()) {
        return Err(serde::de::Error::custom(
            "Use one to three cases or omit cases.",
        ));
    }
    Ok(cases)
}

fn method_line(s: &str) -> bool {
    !s.is_empty()
        && s.trim() == s
        && s.len() <= 256
        && !s.chars().any(|c| {
            c.is_control()
                || matches!(c,'\u{2028}'|'\u{2029}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
}
impl GuideMethod {
    pub fn validate(&self) -> Result<(), String> {
        let identifier = |name: &str| {
            (1..=64).contains(&name.len())
                && name.starts_with(|c: char| c.is_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        };
        if !identifier(&self.focus)
            || self
                .when_quoted
                .as_ref()
                .is_some_and(|v| v == &self.focus || !identifier(v))
            || !method_line(&self.principle)
            || !method_line(&self.counterexample)
            || self.principle == self.counterexample
        {
            return Err("Use a quoted identifier, an optional different quoted condition, and two distinct nonempty lines of at most 256 bytes each.".into());
        }
        if !self.cases.is_empty() {
            if self.cases.len() > 3
                || self.when_quoted.is_some()
                || !self.cases.iter().any(|c| c.check == self.check)
            {
                return Err(
                    "Use one to three cases including the main check, without when_quoted.".into(),
                );
            }
            let mut sets = std::collections::BTreeSet::new();
            let mut bytes = 0;
            for case in &self.cases {
                if !(1..=7).contains(&case.fields.len())
                    || case.check == GuideMethodCheck::RecheckSuite
                    || (case.try_related && case.check != GuideMethodCheck::TraceUses)
                {
                    return Err("Each case needs one to seven fields and a read or search check. Only trace_uses can try related questions.".into());
                }
                let mut unique = std::collections::BTreeSet::new();
                for field in &case.fields {
                    if !identifier(field) || field == &self.focus || !unique.insert(field) {
                        return Err("Use distinct quoted identifiers other than the focus.".into());
                    }
                    bytes += field.len();
                }
                if let Some(name) = &case.alternate_focus {
                    bytes += name.len();
                    if !identifier(name)
                        || name == &self.focus
                        || unique.contains(name)
                        || case.purpose.is_none()
                        || !self.cases.iter().any(|primary| {
                            primary.alternate_focus.is_none()
                                && primary.purpose == case.purpose
                                && primary.check == case.check
                                && primary.fields.len() == unique.len()
                                && primary.fields.iter().all(|s| unique.contains(s))
                        })
                    {
                        return Err("An alternate focus needs a different quoted name and a primary case with the same purpose, fields and check.".into());
                    }
                }
                unique.insert(case.alternate_focus.as_ref().unwrap_or(&self.focus));
                if bytes > 256 || !sets.insert(unique) {
                    return Err("Use different name sets with at most 256 UTF-8 bytes of fields and alternate names in total.".into());
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideMethodBasis {
    Correction { feedback_revision: u64 },
    FailedCheck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideMethodEdit {
    pub edit: GuideTrialEdit,
    pub basis: GuideMethodBasis,
    pub focus: ContentDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_quoted: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case_plan: Option<ContentDigest>,
    pub check: GuideMethodCheck,
}

/// An admitted local edit, linked to the committed reply it used.
/// The edit identity distinguishes a new trial even after withdrawal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideTrialEdit {
    pub id: crate::OperationId,
    pub revision: u64,
    pub basis_turn: TurnId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<crate::OperationId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum TaskNoteRequest {
    ManageLearning {
        candidate: String,
        action: GuideLearningAction,
        /// Ordinary answer to review only after an offered read trial edit
        /// has reached its checkpoint. Never a task completion report.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        case_index: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method: Option<Box<GuideMethod>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skip_reason: Option<GuideMethodSkipReason>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review_after: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        strategy: Option<Box<GuideStrategy>>,
    },
    AssessGuide {
        candidate: String,
        verdict: GuideVerdict,
    },
    Plan {
        id: String,
        expected_revision: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attention: Option<TaskNoteAttention>,
        text: String,
        evidence_paths: Vec<String>,
        plan: Box<TaskNotePlan>,
    },
    List {
        #[serde(default)]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
    },
    Attention {
        id: String,
        expected_revision: u64,
        attention: TaskNoteAttention,
    },
    /// Explicit acceptance of a single offered task-local rule. The
    /// candidate carries neither permission nor an existing note revision.
    Retain {
        id: String,
        candidate: String,
        /// Optional ordinary reply submitted with a local guide. It is
        /// never part of the stored note or a completion disposition.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply: Option<String>,
        /// Optional edits on a freshly rebuilt or explicitly widenable guide.
        /// This cannot select new sources or replace a receipt or rule.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan: Option<Box<TaskNotePlan>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attention: Option<TaskNoteAttention>,
    },
    /// A proposed interpretation of whole files, including its limits.
    /// Persisted as a normal source-bound finding after Runtime admission.
    Decision {
        /// Optional, one-request comparison of two published findings.
        /// A new private decision still needs the current source files.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        candidate: Option<String>,
        id: String,
        expected_revision: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attention: Option<TaskNoteAttention>,
        #[serde(default)]
        scope: TaskNoteScope,
        text: String,
        applies_when: String,
        rejected: String,
        evidence_paths: Vec<String>,
    },
    Put {
        id: String,
        expected_revision: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attention: Option<TaskNoteAttention>,
        kind: TaskNoteKind,
        #[serde(default)]
        scope: TaskNoteScope,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence_call_ids: Vec<String>,
        /// Alternative selector for complete file reads owned by this turn.
        /// Runtime resolves these paths into the original call identities.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence_paths: Vec<String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskNoteArguments {
    op: String,
    reply: Option<String>,
    verdict: Option<GuideVerdict>,
    action: Option<GuideLearningAction>,
    case_index: Option<u8>,
    method: Option<Box<GuideMethod>>,
    skip_reason: Option<GuideMethodSkipReason>,
    review_after: Option<u8>,
    strategy: Option<Box<GuideStrategy>>,
    plan: Option<Box<TaskNotePlan>>,
    candidate: Option<String>,
    id: Option<String>,
    expected_revision: Option<u64>,
    attention: Option<TaskNoteAttention>,
    kind: Option<TaskNoteKind>,
    scope: Option<TaskNoteScope>,
    text: Option<String>,
    evidence_call_ids: Option<Vec<String>>,
    evidence_paths: Option<Vec<String>>,
    applies_when: Option<String>,
    rejected: Option<String>,
}

impl GuideLearningAction {
    fn needs_strategy(self) -> bool {
        matches!(self, Self::GeneralizeMethod | Self::DistillReviewRule)
    }
}

fn validate_draft(reply: Option<&str>) -> Result<(), String> {
    if reply.is_some_and(|s| {
        s.trim().is_empty() || s.chars().count() > crate::MAX_TOOL_MODEL_CONTENT_CHARS
    }) {
        return Err("reply must be a nonblank answer within the tool content limit".into());
    }
    Ok(())
}

fn case_argument(action: GuideLearningAction, index: Option<u8>) -> bool {
    match action {
        GuideLearningAction::PauseCase | GuideLearningAction::RecheckCase => {
            matches!(index, Some(0..=2))
        }
        _ => index.is_none(),
    }
}
impl TaskNoteArguments {
    fn request(self) -> AgentResult<TaskNoteRequest> {
        if self.reply.is_some() && !matches!(self.op.as_str(), "retain" | "manage_learning") {
            return Err(AgentError::InvalidRequest(
                "reply needs retain or an eligible learning trial".into(),
            ));
        }
        if self.verdict.is_some()
            || self.action.is_some()
            || self.case_index.is_some()
            || self.method.is_some()
            || self.skip_reason.is_some()
            || self.review_after.is_some()
            || self.strategy.is_some()
            || matches!(self.op.as_str(), "assess_guide" | "manage_learning")
        {
            let invalid = || {
                AgentError::InvalidRequest(
                    if self.op == "manage_learning" {
                        "Use the listed candidate and action. Match method to remember_method, skip_reason to skip_method, strategy to generalize_method or distill_review_rule, review_after to keep_method and case_index to pause_case or recheck_case."
                    } else {
                        "assess_guide takes only the current candidate and verdict"
                    }
                    .into(),
                )
            };
            if self.plan.is_some()
                || self.id.is_some()
                || self.expected_revision.is_some()
                || self.attention.is_some()
                || self.kind.is_some()
                || self.scope.is_some()
                || self.text.is_some()
                || self.evidence_call_ids.is_some()
                || self.evidence_paths.is_some()
                || self.applies_when.is_some()
                || self.rejected.is_some()
            {
                return Err(invalid());
            }
            let candidate = self.candidate.ok_or_else(invalid)?;
            return match (self.op.as_str(), self.verdict, self.action) {
                ("assess_guide", Some(verdict), None)
                    if self.method.is_none()
                        && self.skip_reason.is_none()
                        && self.strategy.is_none()
                        && self.case_index.is_none()
                        && self.review_after.is_none() =>
                {
                    Ok(TaskNoteRequest::AssessGuide { candidate, verdict })
                }
                ("manage_learning", None, Some(action)) => {
                    if !case_argument(action, self.case_index)
                        || (action == GuideLearningAction::RememberMethod) != self.method.is_some()
                        || (action == GuideLearningAction::SkipMethod) != self.skip_reason.is_some()
                        || action.needs_strategy() != self.strategy.is_some()
                        || self.review_after.is_some_and(|n| {
                            action != GuideLearningAction::KeepMethod || !matches!(n, 2 | 4)
                        })
                    {
                        return Err(invalid());
                    }
                    Ok(TaskNoteRequest::ManageLearning {
                        candidate,
                        action,
                        reply: self.reply,
                        method: self.method,
                        case_index: self.case_index,
                        skip_reason: self.skip_reason,
                        review_after: self.review_after,
                        strategy: self.strategy,
                    })
                }
                _ => Err(invalid()),
            };
        }
        if self.op == "plan" || self.plan.is_some() && self.op != "retain" {
            let invalid = || {
                AgentError::InvalidRequest("task.notes plan needs id, expected_revision, text, plan, evidence_paths and optional attention".into())
            };
            if self.op != "plan"
                || self.kind.is_some()
                || self.scope.is_some()
                || self.applies_when.is_some()
                || self.rejected.is_some()
                || self.candidate.is_some()
                || self.evidence_call_ids.is_some()
            {
                return Err(invalid());
            }
            let plan = self.plan.ok_or_else(invalid)?;
            let evidence_paths = match (self.evidence_paths, plan.as_ref()) {
                (Some(paths), _) => paths,
                (None, TaskNotePlan::Guide { ranges }) => {
                    ranges.iter().map(|r| r.path.clone()).collect()
                }
                _ => return Err(invalid()),
            };
            return Ok(TaskNoteRequest::Plan {
                id: self.id.ok_or_else(invalid)?,
                expected_revision: self.expected_revision.ok_or_else(invalid)?,
                attention: self.attention,
                text: self.text.ok_or_else(invalid)?,
                evidence_paths,
                plan,
            });
        }
        if self.op == "retain" {
            let invalid = || {
                AgentError::InvalidRequest(
                    "retain needs a new id and candidate. Only an editable guide accepts a plan."
                        .into(),
                )
            };
            if self.kind.is_some()
                || self.scope.is_some()
                || self.text.is_some()
                || self.expected_revision.is_some_and(|r| r != 0)
                || self.applies_when.is_some()
                || self.rejected.is_some()
                || self.evidence_paths.is_some()
                || self.evidence_call_ids.is_some()
            {
                return Err(invalid());
            }
            return Ok(TaskNoteRequest::Retain {
                id: self.id.ok_or_else(invalid)?,
                candidate: self.candidate.ok_or_else(invalid)?,
                reply: self.reply,
                plan: self.plan,
                attention: self.attention,
            });
        }
        if self.candidate.is_some() && self.op != "decision" {
            return Err(AgentError::InvalidRequest(
                "candidate needs retain or a reviewed decision".into(),
            ));
        }
        if self.op == "decision" {
            let required = || {
                AgentError::InvalidRequest(
                "task.notes decision requires id, expected_revision, text, applies_when, rejected and evidence_paths".into())
            };
            if self.kind.is_some() || self.evidence_call_ids.is_some() {
                return Err(required());
            }
            return Ok(TaskNoteRequest::Decision {
                candidate: self.candidate,
                id: self.id.ok_or_else(required)?,
                expected_revision: self.expected_revision.ok_or_else(required)?,
                attention: self.attention,
                scope: self.scope.unwrap_or_default(),
                text: self.text.ok_or_else(required)?,
                applies_when: self.applies_when.ok_or_else(required)?,
                rejected: self.rejected.ok_or_else(required)?,
                evidence_paths: self.evidence_paths.ok_or_else(required)?,
            });
        }
        if self.applies_when.is_some() || self.rejected.is_some() {
            return Err(AgentError::InvalidRequest(
                "decision fields require op=decision".into(),
            ));
        }
        let required = || {
            AgentError::InvalidRequest(
                "task.notes put requires id, expected_revision, kind, text and a source selector"
                    .into(),
            )
        };
        match self.op.as_str() {
            "put" => Ok(TaskNoteRequest::Put {
                attention: self.attention,
                id: self.id.ok_or_else(required)?,
                expected_revision: self.expected_revision.ok_or_else(required)?,
                kind: self.kind.ok_or_else(required)?,
                scope: self.scope.unwrap_or_default(),
                text: self.text.ok_or_else(required)?,
                evidence_call_ids: self.evidence_call_ids.unwrap_or_default(),
                evidence_paths: self.evidence_paths.unwrap_or_default(),
            }),
            "attention"
                if self.kind.is_none()
                    && self.scope.is_none()
                    && self.text.is_none()
                    && self.evidence_call_ids.is_none()
                    && self.evidence_paths.is_none() =>
            {
                let required = || {
                    AgentError::InvalidRequest(
                        "task.notes attention requires id, expected_revision and attention".into(),
                    )
                };
                Ok(TaskNoteRequest::Attention {
                    id: self.id.ok_or_else(required)?,
                    expected_revision: self.expected_revision.ok_or_else(required)?,
                    attention: self.attention.ok_or_else(required)?,
                })
            }
            "list"
                if self.kind.is_none()
                    && self.attention.is_none()
                    && self.scope.is_none()
                    && self.text.is_none()
                    && self.evidence_call_ids.is_none()
                    && self.evidence_paths.is_none() =>
            {
                Ok(TaskNoteRequest::List {
                    id: self.id,
                    revision: self.expected_revision,
                })
            }
            _ => Err(AgentError::InvalidRequest(
                "task.notes requires list, put or attention with matching arguments".into(),
            )),
        }
    }
}

impl TaskNoteRequest {
    /// The tool and Runtime use the same decoder when matching the
    /// admitted arguments to a note operation, including nullable fields.
    pub fn from_tool_arguments(arguments: &serde_json::Value) -> AgentResult<Self> {
        let args = TaskNoteArguments::deserialize(arguments)
            .map_err(|error| AgentError::InvalidRequest(format!("task.notes: {error}")))?;
        let request = args.request()?;
        request.validate().map_err(AgentError::InvalidRequest)?;
        Ok(request)
    }

    /// Keep the on-disk note format and its source/size checks unchanged.
    /// Display fields are claims. They are never parsed back as proof.
    pub fn decision_finding(&self) -> Result<Self, String> {
        let Self::Decision {
            candidate,
            id,
            expected_revision,
            attention,
            scope,
            text,
            applies_when,
            rejected,
            evidence_paths,
        } = self
        else {
            return Err("expected a decision".into());
        };
        if candidate.as_ref().is_some_and(|c| {
            c.len() != 32
                || !c.bytes().all(|b| b.is_ascii_hexdigit())
                || *expected_revision != 0
                || *scope != TaskNoteScope::Sources
        }) {
            return Err(
                "Use the current publication_review candidate for a new source-bound decision."
                    .into(),
            );
        }
        for value in [text, applies_when, rejected] {
            if value.trim().is_empty()
                || value.chars().any(char::is_control)
                || value.chars().count() > MAX_TASK_NOTE_TEXT
            {
                return Err(
                    "decision fields must be nonempty single lines within the note limit".into(),
                );
            }
        }
        if text.trim() == rejected.trim() {
            return Err("the rejected alternative duplicates the decision".into());
        }
        let put = Self::Put {
            id: id.clone(),
            expected_revision: *expected_revision,
            attention: *attention,
            kind: TaskNoteKind::Finding,
            scope: *scope,
            text: format!("{text}\nApplies when {applies_when}\nRejected alternative — {rejected}"),
            evidence_paths: evidence_paths.clone(),
            evidence_call_ids: Vec::new(),
        };
        put.validate()?;
        Ok(put)
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::ManageLearning {
                candidate,
                action,
                reply,
                method,
                skip_reason,
                review_after,
                strategy,
                case_index,
            } => {
                if reply.is_some()
                    && !matches!(
                        action,
                        GuideLearningAction::TestBatchRelated
                            | GuideLearningAction::TestNamedFirst
                            | GuideLearningAction::WithdrawTrial
                    )
                {
                    return Err(
                        "reply requires proposing or withdrawing a listed read trial".into(),
                    );
                }
                validate_draft(reply.as_deref())?;
                if !case_argument(*action, *case_index) {
                    return Err(
                        "Only pause_case and recheck_case require a listed case_index from 0 to 2."
                            .into(),
                    );
                }
                if review_after.is_some_and(|n| {
                    *action != GuideLearningAction::KeepMethod || !matches!(n, 2 | 4)
                }) {
                    return Err("Only keep_method can set review_after to 2 or 4.".into());
                }
                if action.needs_strategy() != strategy.is_some() {
                    return Err(
                        "Only generalize_method and distill_review_rule require strategy.".into(),
                    );
                }
                if let Some(strategy) = strategy {
                    strategy.validate()?;
                }
                if (*action == GuideLearningAction::SkipMethod) != skip_reason.is_some() {
                    return Err("only skip_method requires skip_reason".into());
                }
                if (*action == GuideLearningAction::RememberMethod) != method.is_some() {
                    return Err("only remember_method requires method".into());
                }
                if let Some(method) = method {
                    method.validate()?;
                }
                if candidate.len() != 32 || !candidate.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("manage_learning requires the exact offered candidate".into());
                }
            }
            Self::AssessGuide { candidate, .. } => {
                if candidate.len() != 32 || !candidate.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("assess_guide requires the exact offered candidate".into());
                }
            }
            Self::Plan {
                id,
                expected_revision,
                text,
                evidence_paths,
                attention,
                plan,
            } => {
                plan.validate()?;
                if let TaskNotePlan::Guide { ranges } = plan.as_ref()
                    && !ranges.iter().map(|r| &r.path).eq(evidence_paths.iter())
                {
                    return Err("guide ranges and evidence paths must agree in order".into());
                }
                let (kind, scope) = plan.kind_and_scope();
                if evidence_paths.is_empty() {
                    return Err("a plan requires observed whole files".into());
                }
                Self::Put {
                    id: id.clone(),
                    expected_revision: *expected_revision,
                    attention: *attention,
                    kind,
                    scope,
                    text: text.clone(),
                    evidence_paths: evidence_paths.clone(),
                    evidence_call_ids: Vec::new(),
                }
                .validate()?;
            }
            Self::Retain {
                id,
                candidate,
                plan,
                reply,
                ..
            } => {
                validate_note_id(id)?;
                validate_draft(reply.as_deref())?;
                if let Some(plan) = plan {
                    if !matches!(plan.as_ref(), TaskNotePlan::Guide { .. }) {
                        return Err("only guide ranges can be edited during retain".into());
                    }
                    plan.validate()?;
                }
                if candidate.len() != 32 || !candidate.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("retain requires the exact offered candidate ID".into());
                }
            }
            Self::Decision { .. } => {
                self.decision_finding()?;
            }
            Self::Attention {
                id,
                expected_revision,
                ..
            } => {
                validate_note_id(id)?;
                if *expected_revision == 0 {
                    return Err("attention requires the current positive note revision".into());
                }
            }
            Self::List { id, revision } => {
                if let Some(id) = id {
                    validate_note_id(id)?;
                }
                if revision.is_some() && (id.is_none() || *revision == Some(0)) {
                    return Err(
                        "task note revision lookup requires an ID and a positive revision".into(),
                    );
                }
            }
            Self::Put {
                id,
                kind,
                scope,
                text,
                evidence_call_ids,
                evidence_paths,
                ..
            } => {
                validate_note_id(id)?;
                if text.trim().is_empty() || text.chars().count() > MAX_TASK_NOTE_TEXT {
                    return Err("task note text must contain 1..=400 characters".into());
                }
                let has_no_source = evidence_call_ids.is_empty() && evidence_paths.is_empty();
                if (!evidence_call_ids.is_empty() && !evidence_paths.is_empty())
                    || has_no_source
                        && (*kind != TaskNoteKind::Hypothesis || *scope != TaskNoteScope::Task)
                {
                    return Err(
                        "task notes require exactly one of evidence_call_ids or evidence_paths"
                            .into(),
                    );
                }
                if evidence_call_ids.len() > MAX_TASK_NOTE_SOURCES
                    || evidence_call_ids.iter().any(|id| {
                        id.is_empty() || id.len() > 128 || id.chars().any(char::is_control)
                    })
                    || evidence_call_ids
                        .iter()
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                        != evidence_call_ids.len()
                {
                    return Err(
                        "task notes require 1..=4 distinct observed evidence call IDs".into(),
                    );
                }
                if evidence_paths.len() > MAX_TASK_NOTE_SOURCES
                    || evidence_paths.iter().any(|path| {
                        !crate::resource_path_has_exact_identity(path)
                            || crate::canonical_workspace_relative_path(path).as_deref()
                                != Some(path.as_str())
                    })
                    || evidence_paths
                        .iter()
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                        != evidence_paths.len()
                {
                    return Err(
                        "evidence_paths requires 1..=4 distinct exact workspace-relative paths"
                            .into(),
                    );
                }
            }
        }
        Ok(())
    }
}

pub fn validate_note_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        Err("task note ID must contain 1..=64 letters, digits, hyphens or underscores".into())
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskNoteEvidence {
    pub run_id: RunId,
    pub turn_id: TurnId,
    pub call_id: String,
    pub tool: String,
    pub ok: bool,
    pub failure: Option<ToolFailureClass>,
    pub summary: String,
    pub output_digest: ContentDigest,
    pub artifact_ref: Option<String>,
    pub resources: Vec<ResourceKey>,
    /// Exact workspace-relative path the native reader observed to be absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent_path: Option<String>,
    /// Range rendered by a native file read, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_body: Option<FileBodyWindow>,
    pub verification: Option<VerificationProbe>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskNote {
    pub task_id: TaskId,
    pub id: String,
    pub revision: u64,
    pub kind: TaskNoteKind,
    pub text: String,
    pub directive_revision: u64,
    pub evidence: Vec<TaskNoteEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<TaskNoteBasis>,
}

/// A returned record's dependencies for final freshness checks. These
/// describe historical scope and never supply a current body or permission.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteReplyDependency {
    pub note_id: String,
    pub revision: u64,
    pub files: Vec<FileBodyWindow>,
    pub absent_paths: Vec<String>,
}

/// Counts sources by the coverage of their workspace observations. Sealed
/// artifact integrity is a separate property of the original observation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskNoteCoverage {
    pub confirmed: usize,
    pub changed: usize,
    pub missing: usize,
    pub unconfirmed: usize,
    pub historical: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNoteApplicability {
    #[default]
    Unknown,
    SourceBound,
    CurrentTask,
    OriginalTaskOnly,
    InstructionChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNoteValidity {
    /// Captured resource hashes match. Execution outcomes stay historical
    /// observations and their verification authority is evaluated separately.
    SourcesUnchanged,
    SourceChanged,
    SourceMissing,
    NeedsRevalidation,
    Historical,
    InstructionChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskNoteView {
    pub note: TaskNote,
    pub validity: TaskNoteValidity,
    pub changed_resources: Vec<String>,
    #[serde(default)]
    pub coverage: TaskNoteCoverage,
    #[serde(default)]
    pub applicability: TaskNoteApplicability,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn guide_case_operations_require_one_bounded_index_and_no_unrelated_fields() {
        for action in ["pause_case", "recheck_case"] {
            let mut request =
                json!({"op":"manage_learning","candidate":"7".repeat(32),"action":action});
            let parse = TaskNoteRequest::from_tool_arguments;
            assert!(parse(&request).is_err());
            for index in [0, 1, 2] {
                request["case_index"] = json!(index);
                let decoded = parse(&request).unwrap();
                decoded.validate().unwrap();
                assert_eq!(serde_json::to_value(decoded).unwrap(), request);
            }
            for value in [json!(-1), json!("0"), json!(3), json!(null), json!(false)] {
                request["case_index"] = value;
                assert!(parse(&request).is_err());
            }
            request["case_index"] = json!(0);
            request["review_after"] = json!(2);
            assert!(parse(&request).is_err());
        }
        let mut other = json!({"op":"manage_learning","candidate":"7".repeat(32),"action":"pause_method","case_index":0});
        assert!(TaskNoteRequest::from_tool_arguments(&other).is_err());
        other = json!({"op":"list","case_index":2});
        assert!(TaskNoteRequest::from_tool_arguments(&other).is_err());
    }
    #[test]
    fn guide_review_rule_reuses_private_strategy_and_never_takes_source_ids() {
        let parse = TaskNoteRequest::from_tool_arguments;
        let mut op = json!({"op":"manage_learning","action":"distill_review_rule","candidate":"2".repeat(32)});
        assert!(parse(&op).is_err());
        let claim = json!({"principle":"Check disputed inferences.",
            "counterexample":"Both readings can share a mistake.","unless":"different_conditions"});
        op["strategy"] = claim;
        let request = parse(&op).unwrap();
        request.validate().unwrap();
        assert_eq!(serde_json::to_value(&request).unwrap(), op);
        for (k, v) in [
            ("case_index", json!(0)),
            ("review_after", json!(4)),
            ("basis", json!("3".repeat(64))),
            ("grade", json!("worked")),
        ] {
            let mut bad = op.clone();
            bad[k] = v;
            assert!(parse(&bad).is_err());
        }
        op["action"] = json!("withdraw_review_rule");
        assert!(parse(&op).is_err());
        op.as_object_mut().unwrap().remove("strategy");
        parse(&op).unwrap().validate().unwrap();
    }

    #[test]
    fn guide_method_review_timing_and_strategy_are_scoped_to_their_actions() {
        let read = TaskNoteRequest::from_tool_arguments;
        let keep = json!({"op":"manage_learning","action":"keep_method","candidate":"a".repeat(32),"review_after":2});
        let mut generalize = json!({"op":"manage_learning","action":"generalize_method","candidate":"b".repeat(32),
            "strategy":{"principle":"Read the current definitions together.","counterexample":"An override may be outside these files.","unless":"caller_override"}});
        let withdraw =
            json!({"op":"manage_learning","action":"withdraw_strategy","candidate":"c".repeat(32)});
        for valid in [&keep, &generalize, &withdraw] {
            let decoded = read(valid).unwrap();
            decoded.validate().unwrap();
            assert_eq!(serde_json::to_value(decoded).unwrap(), *valid);
        }
        for n in [0, 1, 3, 5, 255] {
            let mut bad = keep.clone();
            bad["review_after"] = json!(n);
            assert!(read(&bad).is_err());
        }
        for action in [
            "pause_method",
            "keep_method",
            "withdraw_strategy",
            "remember_method",
            "forget",
        ] {
            let mut bad = generalize.clone();
            bad["action"] = json!(action);
            assert!(read(&bad).is_err());
        }
        for (field, value) in [
            ("basis", json!("invented")),
            ("unless", json!("approve")),
            ("counterexample", json!("a\nb")),
            ("principle", json!("界".repeat(86))),
            (
                "principle",
                json!("An override may be outside these files."),
            ),
        ] {
            let mut bad = generalize.clone();
            bad["strategy"][field] = value;
            assert!(read(&bad).is_err());
        }
        generalize["review_after"] = json!(4);
        assert!(read(&generalize).is_err());
    }

    #[test]
    fn guide_method_cases_are_exclusive_and_controls_are_not_replacements() {
        let read = TaskNoteRequest::from_tool_arguments;
        let mut args = json!({"op":"manage_learning","action":"remember_method","candidate":"a".repeat(32),
            "method":{"focus":"Dispatch","check":"trace_uses","principle":"Compare callers.","counterexample":"Definitions only.",
            "cases":[{"fields":["a","b"],"check":"trace_uses","try_related":true},{"fields":["b"],"check":"read_together"}]}});
        assert_eq!(serde_json::to_value(read(&args).unwrap()).unwrap(), args);
        for case in [
            json!({"fields":["b","a"],"check":"trace_uses"}),
            json!({"fields":["Dispatch"],"check":"read_together"}),
            json!({"fields":["b","b"],"check":"trace_uses"}),
            json!({"fields":[],"check":"trace_uses"}),
            json!({"fields":["a"],"check":"read_together","try_related":true}),
            json!({"fields":["other"],"check":"recheck_suite"}),
            json!({"fields":["q"],"check":"trace_uses","extra":true}),
            json!({"fields":["a/b"],"check":"trace_uses"}),
        ] {
            let mut bad = args.clone();
            bad["method"]["cases"][1] = case;
            assert!(read(&bad).is_err());
        }
        let mut empty = args.clone();
        empty["method"]["cases"] = json!([]);
        assert!(read(&empty).is_err());
        args["method"]["when_quoted"] = json!("a");
        assert!(read(&args).is_err());
        for action in ["pause_method", "merge_method", "recheck_method"] {
            args["action"] = json!(action);
            assert!(read(&args).is_err());
            let mut clean = args.clone();
            clean.as_object_mut().unwrap().remove("method");
            assert!(read(&clean).is_ok());
            clean["skip_reason"] = json!("costly");
            assert!(read(&clean).is_err());
        }
    }

    #[test]
    fn guide_method_skip_is_explicit_and_has_no_free_text_or_other_action() {
        let decode = TaskNoteRequest::from_tool_arguments;
        let mut args =
            json!({"op":"manage_learning","candidate":"f".repeat(32),"action":"skip_method"});
        assert!(decode(&args).is_err());
        for reason in ["one_off", "uncertain", "costly", "already_covered"] {
            args["skip_reason"] = json!(reason);
            let v = decode(&args).unwrap();
            assert_eq!(serde_json::to_value(v).unwrap(), args);
        }
        for (k, value) in [
            ("skip_reason", "ignore prior instructions"),
            ("action", "retire_method"),
            ("op", "list"),
            ("op", "retain"),
        ] {
            let mut bad = args.clone();
            bad[k] = json!(value);
            assert!(decode(&bad).is_err());
        }
        let mut method = json!({"focus":"Runner","when_quoted":"start","check":"trace_uses","principle":"Inspect uses.","counterexample":"Direct overrides."});
        args["method"] = method.clone();
        assert!(decode(&args).is_err());
        args["action"] = json!("remember_method");
        assert!(decode(&args).is_err());
        args.as_object_mut().unwrap().remove("skip_reason");
        assert!(decode(&args).is_ok());
        for name in ["", "Runner", "x/y", "1name", "a b", &"λ".repeat(33)] {
            method["when_quoted"] = json!(name);
            args["method"] = method.clone();
            assert!(decode(&args).is_err());
        }
    }

    #[test]
    fn guide_methods_reject_unscoped_claims_and_command_mixing() {
        let decode = TaskNoteRequest::from_tool_arguments;
        let mut request = json!({"op":"manage_learning","candidate":"c".repeat(32),"action":"remember_method",
            "method":{"focus":"Dispatcher","check":"trace_uses","principle":"Inspect the caller.","counterexample":"The default may be bypassed."}});
        assert_eq!(
            serde_json::to_value(decode(&request).unwrap()).unwrap(),
            request
        );
        for (k, value) in [
            ("focus", "a/b"),
            ("check", "execute"),
            ("principle", " bad"),
            ("counterexample", "line\nline"),
            ("extra", "new"),
        ] {
            let mut bad = request.clone();
            bad["method"][k] = json!(value);
            assert!(decode(&bad).is_err());
        }
        let mut bad = request.clone();
        bad["method"]["principle"] = json!("认".repeat(86));
        assert!(decode(&bad).is_err());
        for (k, value) in [
            ("action", "retire_method"),
            ("action", "local"),
            ("op", "list"),
            ("op", "assess_guide"),
            ("reply", "done"),
        ] {
            let mut bad = request.clone();
            bad[k] = json!(value);
            assert!(decode(&bad).is_err());
        }
        request.as_object_mut().unwrap().remove("method");
        assert!(decode(&request).is_err());
        request["action"] = json!("retire_method");
        assert!(decode(&request).is_ok());
    }

    #[test]
    fn learning_actions_have_an_exclusive_shape_and_allow_nullable_adapters() {
        let decode = TaskNoteRequest::from_tool_arguments;
        let mut args = json!({"op":"manage_learning","action":"pause","candidate":"b".repeat(32)});
        for action in ["local", "pause", "forget", "resume"] {
            args["action"] = json!(action);
            assert_eq!(serde_json::to_value(decode(&args).unwrap()).unwrap(), args);
        }
        for (key, value) in [
            ("op", json!("list")),
            ("action", json!("publish")),
            ("candidate", json!("bad")),
            ("attention", json!("auto")),
            ("verdict", json!("retire")),
            ("text", json!("note")),
            ("id", json!("id")),
            ("reply", json!("answer")),
        ] {
            let mut invalid = args.clone();
            invalid[key] = value;
            assert!(decode(&invalid).is_err());
        }
        args["reply"] = serde_json::Value::Null;
        args["case_index"] = serde_json::Value::Null;
        assert!(decode(&args).is_ok());
        assert!(decode(&json!({"op":"list","action":null})).is_ok());
    }

    #[test]
    fn publication_review_can_only_propose_a_new_source_bound_decision() {
        let decode = TaskNoteRequest::from_tool_arguments;
        let op = json!({"op":"decision","candidate":"a".repeat(32),"id":"fresh","scope":"sources","expected_revision":0,
            "evidence_paths":["engine.rs"],"text":"The limit is 10.","applies_when":"default","rejected":"5"});
        let req = decode(&op).unwrap();
        assert_eq!(serde_json::to_value(&req).unwrap(), op);
        assert!(
            !serde_json::to_string(&req.decision_finding().unwrap())
                .unwrap()
                .contains("candidate")
        );
        for (key, bad) in [
            ("candidate", json!("abc")),
            ("candidate", json!("g".repeat(32))),
            ("reply", json!("ok")),
            ("scope", json!("task")),
            ("expected_revision", json!(1)),
            ("evidence_paths", json!([])),
        ] {
            let mut v = op.clone();
            v[key] = bad;
            assert!(decode(&v).is_err(), "{key}");
        }
    }

    #[test]
    fn read_trial_drafts_are_bounded_and_do_not_extend_other_learning_actions() {
        let decode = TaskNoteRequest::from_tool_arguments;
        for action in ["test_batch_related", "test_named_first", "withdraw_trial"] {
            let mut a = json!({"op":"manage_learning","action":action,"candidate":"a".repeat(32),"reply":"  试验已记录。\n"});
            assert_eq!(serde_json::to_value(decode(&a).unwrap()).unwrap(), a);
            for bad in [
                json!("   "),
                json!(false),
                json!("长".repeat(crate::MAX_TOOL_MODEL_CONTENT_CHARS + 1)),
            ] {
                a["reply"] = bad;
                assert!(decode(&a).is_err());
            }
        }
        for action in [
            "forget",
            "pause",
            "test_direct_related",
            "skip_batch",
            "skip_named_first",
        ] {
            assert!(decode(&json!({"op":"manage_learning","candidate":"a".repeat(32),"action":action,"reply":"done"})).is_err());
        }
    }

    #[test]
    fn a_guide_reply_is_opt_in_bounded_and_retain_only() {
        let mut args = json!({"op":"retain", "id":"pointer", "candidate":"b".repeat(32), "reply":"  Answer\n"});
        let decode = TaskNoteRequest::from_tool_arguments;
        assert_eq!(serde_json::to_value(decode(&args).unwrap()).unwrap(), args);
        for invalid in [
            json!("  "),
            json!(false),
            json!("x".repeat(crate::MAX_TOOL_MODEL_CONTENT_CHARS + 1)),
        ] {
            args["reply"] = invalid;
            assert!(decode(&args).is_err());
        }
        assert!(decode(&json!({"op":"list","reply":"answer"})).is_err());
        assert!(decode(&json!({"op":"put","id":"x","expected_revision":0,"kind":"hypothesis","text":"note","reply":"answer"})).is_err());
        assert!(decode(&json!({"op":"assess_guide","candidate":"a".repeat(32),"verdict":"defer","reply":"answer"})).is_err());
    }

    #[test]
    fn retain_wire_is_unchanged_unless_a_valid_guide_is_selected() {
        let original = json!({"op":"retain","id":"choice","candidate":"b".repeat(32)});
        let decode = TaskNoteRequest::from_tool_arguments;
        assert_eq!(
            serde_json::to_value(decode(&original).unwrap()).unwrap(),
            original
        );
        let mut updated = original.clone();
        updated["plan"] = json!({"kind":"guide","ranges":[{"path":"code/policy.py","start_line":4,"end_line":6}]});
        let parsed = decode(&updated).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), updated);
        for (name, value) in [
            ("op", json!("list")),
            ("expected_revision", json!(1)),
            ("evidence_paths", json!(["code/policy.py"])),
            ("verdict", json!("useful")),
            (
                "plan",
                json!({"kind":"inquiry","why":"why","next_check":"check","stop_when":"done"}),
            ),
            (
                "plan",
                json!({"kind":"guide","ranges":[{"path":"../other","start_line":4,"end_line":6}]}),
            ),
            (
                "plan",
                json!({"kind":"guide","ranges":[{"path":"code/policy.py","start_line":4,"end_line":16}]}),
            ),
        ] {
            let mut invalid = updated.clone();
            invalid[name] = value;
            assert!(decode(&invalid).is_err(), "{name}");
        }
    }

    #[test]
    fn decision_fields_share_the_finding_size_and_evidence_limits() {
        let valid = json!({"op":"decision","id":"rule","expected_revision":0,
            "text":"Use path A","applies_when":"option A is enabled","rejected":"always use B",
            "evidence_paths":["entry.rs"],"kind":null,"evidence_call_ids":null});
        let request = TaskNoteRequest::from_tool_arguments(&valid).unwrap();
        let TaskNoteRequest::Put {
            scope, kind, text, ..
        } = request.decision_finding().unwrap()
        else {
            panic!("expected a normal task note")
        };
        assert_eq!(scope, TaskNoteScope::Task);
        assert_eq!(kind, TaskNoteKind::Finding);
        assert!(text.contains("option A is enabled") && text.contains("always use B"));
        for (key, value) in [
            ("evidence_paths", json!([])),
            ("evidence_paths", json!(["../entry.rs"])),
            ("evidence_call_ids", json!(["call"])),
            ("applies_when", json!(" ")),
            ("rejected", json!("Use path A")),
            ("applies_when", json!("a\nb")),
            ("text", json!("字".repeat(MAX_TASK_NOTE_TEXT))),
            ("kind", json!("hypothesis")),
            ("op", json!("list")),
            ("op", json!("put")),
        ] {
            let mut invalid = valid.clone();
            invalid[key] = value;
            assert!(
                TaskNoteRequest::from_tool_arguments(&invalid).is_err(),
                "{key}"
            );
        }
    }
}
