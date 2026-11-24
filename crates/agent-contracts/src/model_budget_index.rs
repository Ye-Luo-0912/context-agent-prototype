//! Exact, bounded budget index for one immutably borrowed protocol frame.
//! It cannot outlive a source edit and is never a cache/residency/permission fact.
use crate::tokens::TokenUnits;
use crate::{MAX_TURN_CHECKPOINT_RECEIPTS, ModelMessage, TurnCheckpoint, TurnFrame, TurnFrameStep};
use std::{
    collections::VecDeque,
    io::{self, Write},
};

const MAX_STEPS: usize = 8192;
const MAX_GROUPS: usize = 1024;
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

struct ByteLimit(usize);
impl Write for ByteLimit {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("budget index byte limit"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
struct Boundary {
    step: usize,
    note: Option<TokenUnits>,
}

/// Constant-time costs for complete retained tails after one bounded linear
/// preparation. Opaque or potentially shared read bodies use the old renderer.
/// The source borrow prevents using this derived index after changing the frame.
pub struct TurnFrameBudgetIndex<'a> {
    source: &'a TurnFrame,
    user: TokenUnits,
    prefix: Vec<TokenUnits>,
    boundaries: Vec<Boundary>,
}
impl<'a> TurnFrameBudgetIndex<'a> {
    pub fn new(frame: &'a TurnFrame) -> Option<Self> {
        if frame.steps.len() > MAX_STEPS {
            return None;
        }
        let groups = frame
            .steps
            .iter()
            .filter(|step| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
            .count();
        if groups > MAX_GROUPS
            || frame.steps.iter().any(|step| {
                matches!(
                    step,
                    TurnFrameStep::AssistantToolCalls {
                        response_state: Some(_),
                        ..
                    }
                )
            })
        {
            return None;
        }
        serde_json::to_writer(ByteLimit(MAX_FRAME_BYTES), frame).ok()?;
        if !super::read_projection::tail_independent(&frame.steps) {
            return None;
        }
        let messages = frame.messages();
        if messages.len() != frame.steps.len() + 1 {
            return None;
        }
        let user = super::budget::independent_message_units(&messages[0])?;
        let mut prefix = Vec::with_capacity(frame.steps.len() + 1);
        prefix.push(TokenUnits::default());
        let mut boundaries = Vec::with_capacity(groups + 1);
        let mut recent = VecDeque::<String>::with_capacity(MAX_TURN_CHECKPOINT_RECEIPTS);
        let mut compacted = 0usize;
        for (index, (step, message)) in frame.steps.iter().zip(messages.iter().skip(1)).enumerate()
        {
            if matches!(step, TurnFrameStep::AssistantToolCalls { .. }) {
                boundaries.push(Boundary {
                    step: index,
                    note: note_units(compacted, &recent)?,
                });
                compacted += 1;
            }
            prefix.push(
                prefix
                    .last()?
                    .checked_add(super::budget::independent_message_units(message)?)?,
            );
            if let Some(receipt) = super::checkpoint_receipt(step) {
                if let Some(position) = recent.iter().position(|old| old == &receipt) {
                    recent.remove(position);
                }
                recent.push_back(receipt);
                if recent.len() > MAX_TURN_CHECKPOINT_RECEIPTS {
                    recent.pop_front();
                }
            }
        }
        boundaries.push(Boundary {
            step: frame.steps.len(),
            note: note_units(compacted, &recent)?,
        });
        Some(Self {
            source: frame,
            user,
            prefix,
            boundaries,
        })
    }

    /// Includes array delimiters and commas before applying ASCII rounding,
    /// exactly like the original complete-message serializer.
    pub fn token_cost(&self, keep: usize) -> Option<usize> {
        let groups = self.boundaries.len().checked_sub(1)?;
        let (start, note) = if keep >= groups {
            (0, None)
        } else {
            let boundary = self.boundaries.get(groups - keep)?;
            (boundary.step, boundary.note)
        };
        let tail = self.prefix.last()?.checked_sub(*self.prefix.get(start)?)?;
        let units = self
            .user
            .checked_add(tail)?
            .checked_add(note.unwrap_or_default())?;
        let messages = self
            .source
            .steps
            .len()
            .checked_sub(start)?
            .checked_add(1 + usize::from(note.is_some()))?;
        let framing = 2usize.checked_add(messages.saturating_sub(1))?;
        Some(units.checked_add(TokenUnits::ascii(framing))?.tokens())
    }
}
fn note_units(compacted: usize, recent: &VecDeque<String>) -> Option<Option<TokenUnits>> {
    if compacted == 0 {
        return Some(None);
    }
    let checkpoint = TurnCheckpoint {
        compacted_exchanges: compacted,
        receipts: recent.iter().cloned().collect(),
    };
    super::budget::independent_message_units(&ModelMessage::user(
        crate::turn_checkpoint_note_with_receipts(&checkpoint),
    ))
    .map(Some)
}

#[cfg(test)]
#[path = "model_budget_index/tests.rs"]
mod tests;
