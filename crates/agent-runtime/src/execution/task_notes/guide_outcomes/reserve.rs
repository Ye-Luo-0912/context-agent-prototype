//! Two additional positions for methods that left active use. Keep the
//! chronological index intact: a shelved correction must still veto a
//! shortcut. The tier is derived from committed controls, never a second
//! list of turn IDs which could drift across checkpoints.
use super::{History, Outcome, RETAINED, TurnId, methods::Method};
use agent_contracts::{GuideMethodBasis, GuideMethodDisposition, GuideMethodState};
use serde::{Deserialize, Serialize};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

const RESERVE: usize = 2;

/// Share the private payload across task snapshots, including while
/// parked. A write barrier receives a private copy only on actual edit.
/// Serialize the original value so no pointer, cache or extra source of
/// truth needs restoring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoredMethod(Arc<Method>);

impl From<Method> for StoredMethod {
    fn from(value: Method) -> Self {
        Self(Arc::new(value))
    }
}
impl Deref for StoredMethod {
    type Target = Method;
    fn deref(&self) -> &Method {
        &self.0
    }
}
impl DerefMut for StoredMethod {
    fn deref_mut(&mut self) -> &mut Method {
        Arc::make_mut(&mut self.0)
    }
}
impl Serialize for StoredMethod {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for StoredMethod {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        Method::deserialize(de).map(Self::from)
    }
}

impl Outcome {
    /// Retirement drops the private payload. Keep the author's decision
    /// addressable even at capacity. Changing a report cannot invalidate
    /// storage. An independently pinned trial always needs a live slot.
    pub(super) fn dormant(&self) -> bool {
        self.proposal.is_none()
            && (self
                .method
                .as_ref()
                .and_then(|m| m.control.as_deref())
                .is_some_and(|c| c.state == GuideMethodState::Shelved)
                || self.method_decision.as_ref().is_some_and(|d| {
                    d.disposition == GuideMethodDisposition::Retired
                        && matches!(d.basis, GuideMethodBasis::Correction { .. })
                }))
    }
}

impl History {
    fn reserved(&self, activating: Option<TurnId>) -> impl Iterator<Item = &Outcome> {
        self.0
            .iter()
            .filter(move |r| Some(r.turn) != activating && r.dormant())
            .take(RESERVE)
    }

    pub(crate) fn in_reserve(&self, turn: TurnId) -> bool {
        self.reserved(None).any(|r| r.turn == turn)
    }

    pub(super) fn active_count(&self) -> usize {
        self.0.len() - self.reserved(None).count()
    }

    pub(crate) fn within_capacity(&self) -> bool {
        self.0.len() <= RETAINED + RESERVE && self.active_count() <= RETAINED
    }

    /// Preview exactly the same rollover as the private mutation. Returning
    /// a method can only displace a plain unrated observation, never a
    /// report, a check, an exposure, another method or a trial.
    pub(crate) fn activation_slot(&self, turn: TurnId) -> Option<Option<usize>> {
        if self.0.len() - self.reserved(Some(turn)).count() <= RETAINED {
            return Some(None);
        }
        self.0
            .iter()
            .position(|r| {
                r.turn != turn
                    && r.method.is_none()
                    && r.method_decision.is_none()
                    && r.proposal.is_none()
                    && r.strategy.is_none()
                    && r.feedback.is_none()
                    && r.check.is_none()
                    && r.method_use.is_none()
                    && r.trials.is_empty()
                    && r.suggestion.is_none()
                    && r.extension.is_none()
                    && r.followup.is_none()
                    && r.grounding.as_ref().is_none_or(|g| g.shelf.is_none())
            })
            .map(Some)
    }

    pub(super) fn activate(&mut self, turn: TurnId) -> Option<()> {
        if let Some(index) = self.activation_slot(turn)? {
            self.0.remove(index)?;
        }
        Some(())
    }
}
