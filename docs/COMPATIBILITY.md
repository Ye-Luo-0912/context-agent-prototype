# Compatibility statement

What a consumer of this repository's artifacts may rely on across
versions, and what is explicitly allowed to change. This is the V1
compatibility declaration; each section names the owning artifact.

## Runtime checkpoints

- Artifact: `.focus-agent/checkpoints/checkpoint-<ms>-<runid>.json`,
  written only by `CheckpointStore` as a
  `runtime-checkpoint-envelope-v1` envelope (header line: format,
  SHA-256, payload length; then the payload).
- The payload carries `version: RUNTIME_CHECKPOINT_VERSION` (currently
  **4**). A different version is rejected with an explicit error;
  automatic migration does not exist and is not planned for V1.
- Non-breaking today: new optional payload fields are serde-defaulted
  (ack debts, event cursor, snapshot sequence, provider profile digest).
- Legacy raw-JSON checkpoints (pre-envelope manual exports) remain
  readable through the legacy decoder, but are never written again.
- Retention covers only real store artifacts; foreign files in the
  directory are never counted or deleted.

## Runtime events

- Artifact: `.focus-agent/traces/*.jsonl` — one
  `RuntimeEventEnvelope` per line, internally serde-tagged by `type`.
- Append-only by construction: new variants may appear; existing
  variants do not change meaning. Consumers (TUI projection, replay,
  eval metrics) must treat unknown variants as ignorable — this is the
  contract that keeps old traces replayable by newer binaries and vice
  versa.
- Deleting a variant or reusing a name with different fields is a
  breaking change and requires a compatibility note here plus a version
  bump of the producing binary.
- `RuntimeEvent::TurnFailed` is an additive durable lifecycle row. It marks a
  failed turn after usage/input/action settlement; it never advances the
  successful commit barrier or authorizes replay. Older consumers may ignore
  it and continue to treat `TurnCompleted`/`TurnCancelled` as their known
  terminals, while newer consumers should wait for this row after a typed
  model failure.

## Provider wire profile

- The key-free serving identity is the `provider_profile_digest`
  (SHA-256 over schema `provider-profile.v1`): base URL, model,
  protocol, context window, max output tokens, and the sampling policy
  (declared provider-default or a pinned temperature). It is printed at
  startup and persisted into every checkpoint's `RunMetadata`.
- Two runs compare operating points by comparing digests; a digest
  change means the measured object changed.
- The digest intentionally excludes the API key and retry/timeout knobs.
- Explicit `responses_explicit` or `chat_keyed` caching adds `prompt_cache_mode` to this identity;
  `provider_default` omits it and preserves the historical digest. The capability
  must be configured, never inferred from a model alias or compatible base URL.
- A pinned `OPENAI_RESPONSES_REASONING_EFFORT` similarly adds
  `responses_reasoning_effort`; its default omits both the wire field and the
  identity field, preserving historical/default digests. This is a serving
  setting, not a change to task permissions or input roles.
- `ModelRequest.metadata.prompt_reuse_boundary` is an optional, versioned,
  request-local performance hint. Older requests need no hint. Consumers must
  validate its message count and prefix/tools digest before use; malformed,
  unknown-version and stale hints are ignored without dropping request content.
  This does not change checkpoint/event formats, evidence ACKs or permissions.

## Shadow Context Frame

- Artifact: `RuntimeEvent::ContextFrameShadow` carrying a bounded JSON
  manifest of schema `context-frame-shadow/v1`.
- Measurement-only: enabling `shadow_context_frame` never changes the
  model input. The manifest schema may grow (new optional fields);
  existing field meanings are frozen.
- `agent-replay --frame-gate` enforces the invariant subset over
  recorded manifests and may be used as a CI gate.

## Tools and effect authority

- ToolSpec is a model-visible schema, not authority. Host tool policies
  bind builtin arguments to EffectIntents; a plugin cannot self-
  authorize. Policy revisions are stamped on authority leases.
- A model `capability.manage load` is a bounded, turn-local surface
  continuity request. The loaded schema may remain visible across non-empty
  decisions in that directive; an empty terminal decision, explicit unload,
  or a new directive releases it. Core surface validation and approval still
  gate execution.
- The change journal (`.focus-agent/changes.jsonl`) records every
  durable workspace mutation with its preparing call — review/revert
  substrate; treat it as append-only.

## Explicitly unstable (may change without notice)

- Anything under `docs/archive/`.
- The TUI transcript rendering (bounded window; the durable transcript
  is the event journal).
- Diagnostic text embedded in warnings and errors (match on typed
  events, never on prose).
- `docs/state.json` field additions (removals/rename are announced).
