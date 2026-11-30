//! Live event sink: forwards streamed model deltas to subscribers without
//! journaling them (the final `AssistantMessage` carries the complete content
//! for replay).

use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use agent_contracts::{
    AgentResult, ModelChunk, ModelEventSink, ModelTransportTiming, OperationId, RunId,
    RuntimeEvent, RuntimeEventEnvelope, TurnId,
};
use tokio::sync::broadcast;

pub(crate) struct LiveSink {
    event_tx: broadcast::Sender<RuntimeEventEnvelope>,
    /// Durable cursor of the `ModelStarted` event that opened this stream.
    /// Live deltas repeat it; they never allocate journal sequence numbers.
    journal_cursor: u64,
    run_id: RunId,
    /// The operation this sink belongs to. Every streamed delta carries this
    /// identity so a consumer can drop deltas from a superseded turn.
    turn_id: TurnId,
    operation_id: OperationId,
    generation: u64,
    started_at: Instant,
    first_payload_ms: OnceLock<u64>,
    publish: bool,
    publish_text: bool,
}

impl LiveSink {
    pub(crate) fn new(
        event_tx: broadcast::Sender<RuntimeEventEnvelope>,
        journal_cursor: u64,
        run_id: RunId,
        turn_id: TurnId,
        operation_id: OperationId,
        generation: u64,
    ) -> Self {
        Self {
            event_tx,
            journal_cursor,
            run_id,
            turn_id,
            operation_id,
            generation,
            started_at: Instant::now(),
            first_payload_ms: OnceLock::new(),
            publish: true,
            publish_text: true,
        }
    }

    pub(crate) fn begin_transport(&mut self) {
        self.started_at = Instant::now();
    }

    pub(crate) fn silence(mut self) -> Self {
        self.publish = false;
        self
    }

    pub(crate) fn buffer_text(mut self) -> Self {
        self.publish_text = false;
        self
    }

    pub(crate) fn transport_timing(&self) -> ModelTransportTiming {
        ModelTransportTiming {
            elapsed_ms: self.elapsed_ms(),
            first_payload_ms: self.first_payload_ms.get().copied(),
        }
    }

    fn elapsed_ms(&self) -> u64 {
        self.started_at
            .elapsed()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64
    }

    fn emit_live(&self, event: RuntimeEvent) {
        if !self.publish {
            return;
        }
        let envelope = RuntimeEventEnvelope {
            run_id: self.run_id,
            seq: self.journal_cursor,
            timestamp_ms: now_ms(),
            event,
        };
        let _ = self.event_tx.send(envelope);
    }
}

#[async_trait::async_trait]
impl ModelEventSink for LiveSink {
    fn creates_replay_barrier(&self, chunk: &ModelChunk) -> bool {
        // Tool-call deltas are parsed internally and never reach subscribers;
        // Done carries no content. A malformed tool call can therefore retry
        // safely until a text delta has actually been published.
        self.publish && matches!(chunk, ModelChunk::TextDelta { .. })
    }

    async fn on_chunk(&self, chunk: ModelChunk) -> AgentResult<()> {
        let is_payload = match &chunk {
            ModelChunk::TextDelta { delta } => !delta.is_empty(),
            ModelChunk::ToolCallDelta {
                name,
                arguments_delta,
                ..
            } => name.as_ref().is_some_and(|name| !name.is_empty()) || !arguments_delta.is_empty(),
            _ => false,
        };
        if is_payload {
            self.first_payload_ms.get_or_init(|| self.elapsed_ms());
        }
        match chunk {
            ModelChunk::TextDelta { delta } => {
                if self.publish_text {
                    self.emit_live(RuntimeEvent::ModelDelta {
                        turn_id: self.turn_id,
                        operation_id: self.operation_id,
                        generation: self.generation,
                        delta,
                    });
                }
                Ok(())
            }
            ModelChunk::Retrying { attempt, delay_ms } => {
                self.emit_live(RuntimeEvent::ModelRetrying {
                    turn_id: self.turn_id,
                    operation_id: self.operation_id,
                    generation: self.generation,
                    attempt,
                    delay_ms,
                });
                Ok(())
            }
            // Tool-call argument deltas are internal to the model round; the
            // runtime surfaces tool execution via ToolStarted/ToolFinished.
            ModelChunk::ToolCallDelta { .. } | ModelChunk::Done => Ok(()),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}
