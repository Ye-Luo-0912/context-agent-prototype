//! Turn execution and streaming behavior at the actor level: the five-layer
//! model input, the execution stack (Turn Frame) versus the long-term
//! working set (Context Frame), and cancellation of a hanging model round.

mod adaptive_history;
mod authority_exhaustion;
mod combined_cancel;
mod completion;
mod control_durability;
mod directive;
mod directive_capacity;
mod directive_context;
mod directive_edit_races;
mod directive_long;
mod directive_retire;
mod effects;
mod failure_resume;
mod focus;
mod harness;
mod incremental_cancel;
mod ingest_cancel;
mod input_bounds;
mod maintenance;
mod opportunity;
mod policy;
mod prompt_layout;
mod recovery_surface;
mod safepoint;
mod scopes;
mod settlement;
mod stream;
mod summary_reassert;
mod task_progress;
