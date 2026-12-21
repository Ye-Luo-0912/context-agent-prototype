use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use std::collections::HashSet;

use crate::{
    AgentError, AgentResult, ContextItemId, Label, OperationId, ScopeId, TaskId, ToolOutput,
    TurnId, model::UsageIdentity,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ContextKind {
    Goal,
    Constraint,
    Decision,
    UserMessage,
    AssistantMessage,
    ToolObservation,
    FileObservation,
    Error,
    Summary,
    Note,
}

impl ContextKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Goal => "goal",
            Self::Constraint => "constraint",
            Self::Decision => "decision",
            Self::UserMessage => "user_message",
            Self::AssistantMessage => "assistant_message",
            Self::ToolObservation => "tool_observation",
            Self::FileObservation => "file_observation",
            Self::Error => "error",
            Self::Summary => "summary",
            Self::Note => "note",
        }
    }
}

/// Cap on structured resource touches in one `WorkingSetSignal`.
pub const MAX_RESOURCE_TOUCHES: usize = 8;
/// Cap on a single resource path (UTF-8 chars) after slash-normalization.
pub const MAX_RESOURCE_PATH_CHARS: usize = 256;

/// A trusted, path-shaped resource the runtime observed. Heating and
/// residency hints consume this, never raw tool stdout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceTouch {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

/// Knowledge-plane answer to "which known resource facts did this
/// operation invalidate?" Orthogonal to [`crate::ToolOutput::may_mutate_workspace`]:
/// a process may be allowed to write the workspace (authority) without
/// proving that every previously observed file identity is dead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutationFootprint {
    /// No workspace write is possible.
    None,
    /// Writes are confined to these stamped touches.
    Known(Vec<ResourceTouch>),
    /// A write is possible but the touched set is unknown (`shell.exec`
    /// without `ResourceTouch`, `__pycache__`, and so on).
    Unknown,
}

/// Freshness of one operational resource fact. Unknown workspace mutation
/// marks known identities `NeedsRevalidation`; it must not drop them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceFreshness {
    #[default]
    Fresh,
    NeedsRevalidation,
    Missing,
}

/// Narrow trusted hash/identity lookup. Workspace implements this;
/// tools never see the context engine. The runtime revalidates pending
/// facts at the BeforeModel safe point (hash only, no file body in the
/// prompt, no extra model round).
#[async_trait]
pub trait ResourceVersionOracle: Send + Sync {
    /// SHA-256 hex of the current workspace bytes, or `None` if the path
    /// is absent. Other I/O errors propagate so the caller can skip.
    async fn revision(&self, key: &str) -> crate::AgentResult<Option<String>>;

    /// A bounded immediate membership check for a directory already observed
    /// by a native search. A backend that cannot check it returns no stamp.
    async fn directory_membership(
        &self,
        _path: &str,
    ) -> crate::AgentResult<Option<crate::ContentDigest>> {
        Ok(None)
    }

    /// Return the current full stamp only if the earlier directory differs
    /// by exactly one new regular file. No listing, contents or permission.
    async fn directory_membership_after_file_added(
        &self,
        _directory: &str,
        _name: &str,
        _prior: crate::ContentDigest,
    ) -> crate::AgentResult<Option<crate::ContentDigest>> {
        Ok(None)
    }
}

/// Slash-normalize a workspace path for identity (`\` → `/`, trim, strip
/// a leading `./`, then cap length). Empty after trim is empty.
pub fn normalize_resource_path(path: &str) -> String {
    let trimmed = path.trim().replace('\\', "/");
    let stripped = trimmed
        .strip_prefix("./")
        .unwrap_or(trimmed.as_str())
        .trim_start_matches('/');
    stripped.chars().take(MAX_RESOURCE_PATH_CHARS).collect()
}

/// Legacy resource display keys trim and cap paths. Never use a possibly
/// lossy display key as proof that the model saw this exact file body.
pub fn resource_path_has_exact_identity(path: &str) -> bool {
    if path.trim() != path {
        return false;
    }
    let slashes = path.replace('\\', "/");
    let normalized = slashes
        .strip_prefix("./")
        .unwrap_or(&slashes)
        .trim_start_matches('/');
    !normalized.is_empty()
        && normalized.trim() == normalized
        && normalized.chars().count() < MAX_RESOURCE_PATH_CHARS
}

/// Exact path or basename mention in a current directive. The needle must
/// sit on a path-token boundary, so `util.py` does not match `utils.py`
/// and `a.rs` does not match `ba.rs`. Not semantic similarity.
pub fn path_exactly_in_directive(directive: &str, path: &str) -> bool {
    let path = normalize_resource_path(path);
    if path.is_empty() {
        return false;
    }
    let directive = directive.replace('\\', "/");
    if contains_as_path_token(&directive, &path) {
        return true;
    }
    std::path::Path::new(&path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && *name != path)
        .is_some_and(|name| contains_as_path_token(&directive, name))
}

/// Byte ranges of exact path mentions, using the same spelling and token
/// boundaries as `path_exactly_in_directive`. Slash normalization preserves
/// the offsets in the original directive.
pub fn path_mentions_in_directive(directive: &str, path: &str) -> Vec<std::ops::Range<usize>> {
    let path = normalize_resource_path(path);
    if path.is_empty() {
        return Vec::new();
    }
    let text = directive.replace('\\', "/");
    let mut ranges: Vec<_> = path_token_mentions(&text, &path).collect();
    if let Some((_, basename)) = path.rsplit_once('/') {
        ranges.extend(path_token_mentions(&text, basename).filter(|span| {
            let prefix = &text[..span.start];
            !prefix.ends_with('/')
                || prefix.strip_suffix("./").is_some_and(|before| {
                    before
                        .chars()
                        .next_back()
                        .is_none_or(|c| c != '/' && is_path_token_boundary_char(c))
                })
        }));
        ranges.sort_unstable_by_key(|range| range.start);
    }
    ranges
}

/// Optional recall for a group the user names, such as "modules" for
/// `module_01.rs` and `module_02.rs`. Only distinct, already observed paths
/// count. A filename, extension or repeated window alone cannot name a group.
/// This is a packing hint and carries no identity or freshness evidence.
pub fn mentioned_file_group_paths<'a>(
    directive: &str,
    observed: impl IntoIterator<Item = &'a str>,
) -> HashSet<&'a str> {
    let mut groups = std::collections::HashMap::<String, HashSet<&str>>::new();
    for path in observed {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        for word in crate::search::tokenize(stem) {
            if word.chars().any(char::is_alphabetic) {
                groups.entry(word).or_default().insert(path);
            }
        }
    }
    let mut matches = HashSet::new();
    if groups.values().any(|paths| paths.len() > 1) {
        // Keep paths and identifiers intact so "open module_01.rs" does
        // not also ask for all its siblings. Sentence-final dots are prose.
        for token in directive
            .split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '_' | '-' | '/' | '\\'))
        {
            let word = token.trim_matches('.').to_lowercase();
            let singular = word.strip_suffix('s').filter(|_| word.is_ascii());
            for key in std::iter::once(word.as_str()).chain(singular) {
                if let Some(paths) = groups.get(key).filter(|paths| paths.len() > 1) {
                    matches.extend(paths.iter().copied());
                }
            }
        }
    }
    matches
}

fn contains_as_path_token(haystack: &str, needle: &str) -> bool {
    path_token_mentions(haystack, needle).next().is_some()
}

fn path_token_mentions<'a>(
    haystack: &'a str,
    needle: &'a str,
) -> impl Iterator<Item = std::ops::Range<usize>> + 'a {
    // Walk char boundaries only. A rejected match used to retry at
    // `abs + 1`, which lands inside a multi-byte CJK scalar such as `笔`
    // and panics (`start byte index … is not a char boundary`).
    let mut search_from = 0;
    std::iter::from_fn(move || {
        while !needle.is_empty() && search_from < haystack.len() {
            let start = search_from + haystack[search_from..].find(needle)?;
            let end = start + needle.len();
            search_from = start + haystack[start..].chars().next()?.len_utf8();
            let before_ok = haystack[..start]
                .chars()
                .next_back()
                .is_none_or(is_path_token_boundary_char);
            let suffix = &haystack[end..];
            let after_ok = suffix
                .chars()
                .next()
                .is_none_or(is_path_token_boundary_char)
                || suffix.strip_prefix('.').is_some_and(|rest| {
                    // A final period can end a sentence. A dotted filename
                    // still continues the path token.
                    rest.chars().next().is_none_or(char::is_whitespace)
                });
            if before_ok && after_ok {
                return Some(start..end);
            }
        }
        None
    })
}

fn is_path_token_boundary_char(ch: char) -> bool {
    if ch.is_ascii() {
        is_path_token_boundary(ch as u8)
    } else {
        // Full-width punctuation (`；` `。` `，`) and other non-letter
        // marks split a path token the same way ASCII `;` does.
        !ch.is_alphanumeric()
    }
}

fn is_path_token_boundary(byte: u8) -> bool {
    matches!(
        byte,
        b'/' | b'\\'
            | b' '
            | b'\t'
            | b'\n'
            | b'\r'
            | b'"'
            | b'\''
            | b'`'
            | b':'
            | b','
            | b';'
            | b'('
            | b')'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'<'
            | b'>'
            | b'?'
            | b'!'
    )
}

/// How this path appeared in the last model prompt, independent of
/// engine residency. Selecting a context item is not the same as packing
/// its file body: a Checked identity may be selected as `path@rev`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileExposure {
    SelectedBody,
    SelectedDescriptor,
    ExternalDescriptor,
    NotSelected,
}

impl FileExposure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SelectedBody => "selected-body",
            Self::SelectedDescriptor => "selected-descriptor",
            Self::ExternalDescriptor => "external-descriptor",
            Self::NotSelected => "not-selected",
        }
    }
}

/// Why this `fs.read` happened, given the engine's current catalog.
/// Mutually exclusive; classified against current residency *and* last
/// prompt exposure, not "item was selected".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FsRereadClass {
    /// File body was packed into the last prompt.
    PreviouslySelected,
    /// Item was selected but packed as `path@rev`, not the body.
    SelectedDescriptor,
    /// Path appeared only as an EXTERNAL CONTEXT `path@rev` ref.
    ExternalDescriptor,
    ResidentUnselected,
    Warm,
    Stored,
    FirstRead,
}

impl FsRereadClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PreviouslySelected => "previously-selected",
            Self::SelectedDescriptor => "selected-descriptor",
            Self::ExternalDescriptor => "external-descriptor",
            Self::ResidentUnselected => "resident-unselected",
            Self::Warm => "warm",
            Self::Stored => "stored",
            Self::FirstRead => "first-read",
        }
    }

    pub fn exposure(self) -> FileExposure {
        match self {
            Self::PreviouslySelected => FileExposure::SelectedBody,
            Self::SelectedDescriptor => FileExposure::SelectedDescriptor,
            Self::ExternalDescriptor => FileExposure::ExternalDescriptor,
            Self::ResidentUnselected | Self::Warm | Self::Stored | Self::FirstRead => {
                FileExposure::NotSelected
            }
        }
    }
}

/// Why the model issued this `fs.read`, combining engine residency with
/// Runtime resource-fact freshness. Mutually exclusive. Engine-only
/// [`FsRereadClass`] remains the GC/residency axis; this is the E2E
/// "why did the model need to re-read?" axis.
///
/// | Motive | Meaning |
/// | `first` | Normal first exploration |
/// | `body-visible-current` | Body was in the last prompt; model trajectory |
/// | `descriptor-only` | Last prompt had identity only; model needed the body |
/// | `protocol-checkpoint-body-missing` | 之前读过、摘要未变，帧里丢了正文 |
/// | `checked-fresh` | Identity known and the body had no clear need |
/// | `needs-revalidation` | Runtime should hash; the model should not `fs.read` |
/// | `warm` | GC moved the body to the eviction buffer |
/// | `stored` | Deeper GC rehydration from the store |
/// | `changed` | Digest actually moved; a reread is justified |
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FsReadMotive {
    /// First exploration of this path.
    First,
    /// File body was actually in the last prompt; the model still re-read.
    BodyVisibleCurrent,
    /// Last prompt only had `path@rev` (selected or external descriptor).
    DescriptorOnly,
    /// 正文此前已被模型消费（来源为真实读取、摘要未变），当前帧却只剩身份：
    /// 轮次/检查点边界丢掉了正文。协议层正文缓存服务的正是这一类。
    ProtocolCheckpointBodyMissing,
    /// Runtime already knew `path@revision` was Fresh.
    CheckedFresh,
    /// Runtime was uncertain; VersionOracle should have settled this.
    NeedsRevalidation,
    /// Body was in the warm eviction buffer (GC-induced rehydration).
    Warm,
    /// Body was in the store (GC-induced rehydration).
    Stored,
    /// File bytes actually changed; a reread is justified.
    Changed,
}

impl FsReadMotive {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::First => "first",
            Self::BodyVisibleCurrent => "body-visible-current",
            Self::DescriptorOnly => "descriptor-only",
            Self::ProtocolCheckpointBodyMissing => "protocol-checkpoint-body-missing",
            Self::CheckedFresh => "checked-fresh",
            Self::NeedsRevalidation => "needs-revalidation",
            Self::Warm => "warm",
            Self::Stored => "stored",
            Self::Changed => "changed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "first" => Some(Self::First),
            "body-visible-current" | "selected-current" => Some(Self::BodyVisibleCurrent),
            "descriptor-only" => Some(Self::DescriptorOnly),
            "protocol-checkpoint-body-missing" => Some(Self::ProtocolCheckpointBodyMissing),
            "checked-fresh" => Some(Self::CheckedFresh),
            "needs-revalidation" => Some(Self::NeedsRevalidation),
            "warm" => Some(Self::Warm),
            "stored" => Some(Self::Stored),
            "changed" => Some(Self::Changed),
            _ => None,
        }
    }

    pub fn gc_induced(self) -> bool {
        matches!(self, Self::Warm | Self::Stored)
    }
}

/// Runtime-stamped `ToolOutput.metadata` key for [`FsReadMotive`].
pub const FS_READ_MOTIVE_KEY: &str = "fs_read_motive";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ContextScope {
    Message,
    Turn,
    Task,
    Session,
    Pinned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextRetention {
    Ephemeral,
    Working,
    Durable,
    Pinned,
}

/// The attention dimension of an item: how present it is in the current
/// working set. Owned by the per-event residency machine (`maintain`), not
/// by GC. Semantic death lives in `SemanticState`, physical placement in
/// `ContextResidency` — attention alone never means an item is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttentionState {
    Active,
    Cooling,
    Archived,
}

/// The semantic dimension of an item: is it still *true* in the run's
/// decision/error history, or has a newer item replaced it? `Live` items can
/// be recalled when attention or GC brings them back; every non-Live state
/// is terminal — the materializer excludes them and Context GC never
/// resurrects them. `Tombstoned` replaces the old `Dropped` overload (which
/// mixed ephemeral attention loss with semantic death).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SemanticState {
    #[default]
    Live,
    /// A newer decision superseded this one.
    Superseded {
        /// The decision that replaced it; `None` only for items migrated
        /// from pre-semantic checkpoints.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<ContextItemId>,
    },
    /// A successful tool result verified the error fixed.
    VerifiedFixed {
        /// The observation that verified it; `None` for migrated items.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<ContextItemId>,
    },
    /// The item's information lifecycle ended (TTL/staleness). Permanently
    /// dead from the runtime's perspective; only Storage GC may delete it.
    Tombstoned,
}

/// 分级检索访问信号。
///
/// search 是最弱的在线相关性证据；inspect/fetch 是更强的故意读取；
/// `admit` 是显式驻留动作；consumption ack 是最强的在线信号。弱信号
/// 不得覆盖强信号，search 循环也不得把 Cold 条目钉死。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessSignal {
    /// 从未打过戳，或来自分级落地前的 checkpoint。
    #[default]
    None,
    /// `context.search` 命中。最弱：更强信号出现前最多一次 Cold 老化延迟，
    /// 且受单条目冷却和相同查询预算约束。
    SearchHit,
    /// `inspect_external` 读了描述符（无 body IO）。
    Inspect,
    /// `fetch_external` 读了 store 中的 body。
    Fetch,
    /// `context.admit` 把条目重新拉进 working set。
    Admit,
    /// 模型在打包后的帧里真正消费了该条目（`ContextConsumptionAck`）。
    ConsumptionAck,
}

impl AccessSignal {
    /// 显式、可解释的等级。fetch 观察到 body，因此强于只读描述符的 inspect。
    pub fn rank(self) -> u8 {
        match self {
            Self::None => 0,
            Self::SearchHit => 1,
            Self::Inspect => 2,
            Self::Fetch => 3,
            Self::Admit => 4,
            Self::ConsumptionAck => 5,
        }
    }
}

impl SemanticState {
    /// Live items can be recalled by attention or GC.
    pub fn is_live(self) -> bool {
        matches!(self, SemanticState::Live)
    }

    /// Superseded, verified-fixed and tombstoned items are semantically dead:
    /// excluded from the model and never resurrected by Context GC.
    pub fn is_dead(self) -> bool {
        !self.is_live()
    }
}

/// Where an item physically lives. `Resident` means the item sits in the
/// model-visible heap; `Warm` means it was moved to the bounded, reversible
/// eviction buffer by GC and can be reactivated when it becomes relevant
/// again; `Cold` means the buffer overflowed and the item's content now
/// lives in the external context store (a lightweight entry with a
/// `ContextRef` stays visible); `External` means the entry has aged out of
/// the working set entirely and only the store retains it. This is the GC
/// dimension, orthogonal to `AttentionState` and `SemanticState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ContextResidency {
    #[default]
    Resident,
    Warm,
    Cold,
    External,
}

/// Named generational stage of an item, derived from how many full GC
/// passes it survived without being a root. Nursery items are young, Stable
/// items have outlived the generational ladder. The underlying pass count
/// stays observable as `ContextItem::gc_generation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Generation {
    Nursery,
    Working,
    Stable,
}

impl Generation {
    pub fn of(passes: u32) -> Self {
        match passes {
            0..=1 => Generation::Nursery,
            2 => Generation::Working,
            _ => Generation::Stable,
        }
    }
}

/// The semantics of one explicit dependency edge. The dependency graph is
/// typed so GC reachability, supersession and future policies can
/// distinguish *why* an item is referenced instead of treating every edge
/// alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DependencyKind {
    /// The item was created with an entity overlap with the target: the
    /// default link edge recorded at ingest (new item -> prior item). This
    /// is weak affinity, not a citation — it ranks and links, but it is
    /// never a permanent-delete guard.
    #[default]
    #[serde(rename = "shares_entities")]
    SharesEntities,
    /// The item is a fact the model derived from the target ref
    /// (`context.derive`): a new item with its own id, explicitly linked
    /// back to the ref it came from, so traceability survives storage GC.
    #[serde(rename = "derived_from")]
    DerivedFrom,
    /// The item is evidence for the target (a test result, a log, a
    /// reproduction that supports a claim about the target).
    #[serde(rename = "evidence_for")]
    EvidenceFor,
    /// The item verified the target (a later success that verified an
    /// earlier error, a check that confirmed a fix).
    #[serde(rename = "verified_by")]
    VerifiedBy,
    /// The target is an artifact this item produced or consumed (a file,
    /// a trace, a report the item references).
    #[serde(rename = "artifact_of")]
    ArtifactOf,
    /// The item continues the target's line of work (an open loop, a
    /// follow-up that extends the target's outcome).
    #[serde(rename = "continuation")]
    Continuation,
}

impl DependencyKind {
    /// Ranking / affinity graph: the target may influence selection score
    /// or working-set clustering. This is not a prompt-inclusion or
    /// residency root. Auto-minted entity overlap (`SharesEntities`) lives
    /// here, along with evidence and continuation affinity.
    pub fn affects_ranking(self) -> bool {
        matches!(
            self,
            DependencyKind::SharesEntities
                | DependencyKind::EvidenceFor
                | DependencyKind::Continuation
        )
    }

    /// Prompt expansion may copy the target's *body* into the materialized
    /// working set. Affinity and provenance are not citations-in-the-prompt:
    /// only a continuation of the same line of work pulls the prior body.
    pub fn requires_prompt_body(self) -> bool {
        matches!(self, DependencyKind::Continuation)
    }

    /// Full-GC mark/reactivate may treat the target as required evidence of
    /// a live root (Warm → Resident, bypassing closed-scope guards).
    /// Provenance (`DerivedFrom`) and weak affinity must not resurrect
    /// compacted or merely-related items.
    pub fn requires_residency(self) -> bool {
        matches!(self, DependencyKind::Continuation)
    }

    /// Storage GC reachability: a deliberate citation that must keep the
    /// target's blob from permanent deletion. Weak affinity never pins
    /// storage. Alias of [`Self::is_strong`].
    pub fn protects_storage(self) -> bool {
        !matches!(self, DependencyKind::SharesEntities)
    }

    /// Whether this edge is a *strong* citation: a deliberate,
    /// content-preserving reference that must survive permanent deletion.
    /// Weak affinity (`SharesEntities`) is auto-minted from entity
    /// overlap at ingest and must not pin terminal records forever.
    ///
    /// This is the storage-GC predicate. Prompt expansion and residency
    /// mark use [`Self::requires_prompt_body`] and
    /// [`Self::requires_residency`] instead — a strong citation is not a
    /// prompt or heap root.
    pub fn is_strong(self) -> bool {
        self.protects_storage()
    }
}

/// One explicit dependency edge: the item depends on `target` for the
/// given reason. Deserializes from both the typed form
/// (`{"target": "...", "kind": "shares_entities"}`) and the pre-typed
/// form (`"<uuid>"`, meaning `SharesEntities`), so checkpoints written
/// before the graph was typed keep loading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DependencyEdge {
    pub target: ContextItemId,
    #[serde(default)]
    pub kind: DependencyKind,
}

impl DependencyEdge {
    pub fn shares(target: ContextItemId) -> Self {
        Self {
            target,
            kind: DependencyKind::SharesEntities,
        }
    }

    pub fn derived_from(target: ContextItemId) -> Self {
        Self {
            target,
            kind: DependencyKind::DerivedFrom,
        }
    }

    pub fn evidence_for(target: ContextItemId) -> Self {
        Self {
            target,
            kind: DependencyKind::EvidenceFor,
        }
    }

    pub fn verified_by(target: ContextItemId) -> Self {
        Self {
            target,
            kind: DependencyKind::VerifiedBy,
        }
    }

    pub fn artifact_of(target: ContextItemId) -> Self {
        Self {
            target,
            kind: DependencyKind::ArtifactOf,
        }
    }

    pub fn continuation(target: ContextItemId) -> Self {
        Self {
            target,
            kind: DependencyKind::Continuation,
        }
    }

    pub fn affects_ranking(self) -> bool {
        self.kind.affects_ranking()
    }

    pub fn requires_prompt_body(self) -> bool {
        self.kind.requires_prompt_body()
    }

    pub fn requires_residency(self) -> bool {
        self.kind.requires_residency()
    }

    pub fn protects_storage(self) -> bool {
        self.kind.protects_storage()
    }
}

impl<'de> Deserialize<'de> for DependencyEdge {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Typed {
                target: ContextItemId,
                #[serde(default)]
                kind: DependencyKind,
            },
            Legacy(ContextItemId),
        }
        match Repr::deserialize(deserializer)? {
            Repr::Typed { target, kind } => Ok(DependencyEdge { target, kind }),
            Repr::Legacy(target) => Ok(DependencyEdge::shares(target)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextItem {
    pub id: ContextItemId,
    pub task_id: Option<TaskId>,
    /// The scope this item was produced in, from the runtime-driven scope
    /// tree. Authoritative membership: a closed scope promotes/evicts the
    /// items carrying its id. `None` only for items created before scope
    /// tracking existed (e.g. restored old checkpoints).
    #[serde(default)]
    pub scope_id: Option<ScopeId>,
    pub content: String,
    pub kind: ContextKind,
    pub scope: ContextScope,
    pub retention: ContextRetention,
    /// Attention state (Active/Cooling/Archived), owned by the residency
    /// machine. `alias = "state"` keeps pre-split checkpoints loadable.
    #[serde(alias = "state")]
    pub attention: AttentionState,
    /// Semantic state (Live/Superseded/VerifiedFixed/Tombstoned): terminal
    /// death is expressed here, never in attention.
    #[serde(default)]
    pub semantic: SemanticState,
    pub importance: f32,
    pub relevance: f32,
    pub created_tick: u64,
    pub last_access_tick: u64,
    pub access_count: u32,
    #[serde(default)]
    pub created_turn: u64,
    #[serde(default)]
    pub last_access_turn: u64,
    /// Last user turn this item was selected into a materialized model
    /// surface, stamped on consumption acknowledgement. Previews are
    /// non-consuming and never stamp it, so merely materializing never
    /// ages an item's recency: recency scoring reads this clock, never the
    /// event sequence.
    #[serde(default)]
    pub last_selected_turn: u64,
    /// Explicit dependency edges to prior items (typed: why the item
    /// references the target).
    #[serde(default)]
    pub dependencies: Vec<DependencyEdge>,
    /// Typed labels: core content labels, lifecycle markers and extension
    /// namespaces. Promotion and GC decide membership by these instead of
    /// raw string matching.
    #[serde(default)]
    pub tags: Vec<crate::label::Label>,
    /// Model/operator-directed GC hint (`context.gc_hint`): while set, the
    /// item is treated as a root by every GC pass until a later directive
    /// clears it.
    #[serde(default)]
    pub keep_alive: bool,
    /// Model/operator-directed lease (`context.lease`): the item is treated
    /// as a GC root until this turn (inclusive); `None` means no lease.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_until_turn: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The host-stamped check whose FAILED run recorded this error. Only a
    /// success in the same task with the same recipe definition and coverage
    /// can finalize it. Source inputs may change during the fix. Legacy
    /// checkpoints carrying only a recipe name load without this association
    /// and remain live; output text cannot recreate the missing proof.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::execution_facts::deserialize_verification_probe"
    )]
    pub verify_recipe: Option<crate::VerificationProbe>,
    /// GC dimension: whether the item is in the model-visible heap or in the
    /// reversible eviction buffer. Set by the GC pass, not by the semantic
    /// residency machine.
    #[serde(default)]
    pub residency: ContextResidency,
    /// How many full GC passes the item survived without being a root. Root
    /// reachability resets it to 0; exceeding the configured cap makes an
    /// unmarked item an eviction candidate. The generational dimension of GC.
    #[serde(default)]
    pub gc_generation: u32,
    /// Tick of the GC pass that moved this item into the reversible eviction
    /// buffer. `None` while resident. Reactivation skips items evicted by
    /// the current pass, so an item cannot bounce out and back in one GC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evicted_at_tick: Option<u64>,
    /// Precomputed entity signature of `content` (the same tokens the
    /// policy, dependency linking, supersession and GC all use), so the hot
    /// paths do not re-parse item content on every pass. The engine keeps it
    /// in sync; `serde(default)` keeps old checkpoints and hand-built items
    /// valid (restore backfills items with an empty signature).
    #[serde(default)]
    pub entities: Vec<String>,
    /// 工作区相对路径：live `fs.read` 从 ToolOutput.metadata.path 盖章，
    /// 不从带行号的 model_content 猜测。缺省兼容旧 checkpoint。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    /// 同一次读取的内容摘要（`fs.read` 的 SHA-256 hex revision）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_revision: Option<String>,
    /// Inclusive 1-indexed window actually returned by `fs.read`. Whole-file
    /// `file_revision` still serves edit CAS; missing range is unknown, never
    /// treated as "the whole file was visible".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_start_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_end_line: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FocusState {
    pub task_id: TaskId,
    pub goal: String,
    pub current_query: String,
    pub phase: String,
    #[serde(default)]
    pub active_entities: Vec<String>,
    pub generation: u64,
}

impl FocusState {
    /// Build a focus for an *existing* task. The task id comes from the
    /// runtime's `TaskManager` — the context engine must never mint a
    /// `TaskId` (task identity is runtime-owned), which is why this is the
    /// only constructor.
    pub fn for_task(task_id: TaskId, goal: impl Into<String>) -> Self {
        let goal = goal.into();
        Self {
            task_id,
            current_query: goal.clone(),
            goal,
            phase: "working".to_string(),
            active_entities: Vec::new(),
            generation: 0,
        }
    }
}

/// Runtime scope entity: a container that owns items for one period of
/// execution. Scopes form a tree — Session -> Task -> Focus -> Tool — and
/// each carries its own lifecycle (open/active/suspended/closed). Closing a
/// scope promotes its durable outcomes to the parent and releases the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeKind {
    Session,
    Task,
    Focus,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeState {
    Open,
    Active,
    Suspended,
    Closed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scope {
    pub id: ScopeId,
    pub parent: Option<ScopeId>,
    pub kind: ScopeKind,
    pub state: ScopeState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    pub opened_tick: u64,
    pub last_active_tick: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_tick: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContextIngress {
    UserMessage {
        content: String,
    },
    AssistantMessage {
        content: String,
    },
    ToolObservation {
        output: ToolOutput,
        /// The tool scope the observation belongs to, opened by the runtime
        /// at tool start. `None` when the caller has no scope tracking
        /// (replay, standalone use).
        #[serde(default)]
        scope_id: Option<ScopeId>,
        /// Typed host-trusted execution facts captured on the dispatch lane
        /// when the result landed. `None` marks producers that predate the
        /// channel — engines fall back to deriving from legacy metadata for
        /// exactly those. Boxed to keep the variant small; serialized only
        /// inside checkpointed frames and service wire traffic.
        #[serde(default)]
        facts: Option<Box<crate::execution_facts::ToolExecutionFacts>>,
    },
    /// A lightweight, bounded mid-turn working-set signal from the runtime.
    /// Heating consumes `resources` (trusted path@revision touches) only.
    /// `content` is a legacy prose field: old JSON still deserializes, but
    /// engines must not extract hot entities from it. No item is created.
    WorkingSetSignal {
        #[serde(default)]
        resources: Vec<ResourceTouch>,
        /// Legacy prose. Ignored for heating.
        #[serde(default)]
        content: String,
    },
    /// A structured context directive from a tool's output (gc hint, tag,
    /// lease). Tools never touch the engine — the runtime routes the
    /// directive here and the engine applies it or ignores it when the
    /// target item is gone.
    ContextDirective {
        action: ContextAction,
    },
    FocusChanged {
        focus: FocusState,
    },
    /// The current focus is cleared: the active task is suspended (not
    /// completed), its scopes stay open for a later resume, and subsequent
    /// turns run without a task until a `FocusChanged` reactivates one.
    FocusCleared,
    Pin {
        content: String,
        kind: ContextKind,
    },
    TaskCompleted {
        task_id: Option<TaskId>,
        summary: String,
    },
}

/// A structured context directive a tool may attach to its output as a
/// `RuntimeDirective` (context control). The runtime routes it to the
/// context engine; the engine applies it or silently ignores it when the
/// target item is gone. Every directive must be explainable in the
/// lifecycle ledger: "item kept alive because ...", "item leased until
/// turn N ...", "item tagged because ...".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContextAction {
    /// Keep an item resident across GC passes until a later directive
    /// clears the hint (`context.gc_hint`).
    GcHint {
        item_id: ContextItemId,
        keep_alive: bool,
    },
    /// Attach an extension tag to an item (`context.tag`).
    Tag { item_id: ContextItemId, tag: String },
    /// Protect an item from GC for the next `turns` turns
    /// (`context.lease`).
    Lease { item_id: ContextItemId, turns: u32 },
    /// Run a full GC pass now (`context.collect`). Handled by the runtime
    /// — it owns the GC pass — not by `ContextIngress::ContextDirective`.
    Collect,
    /// Bring an item back into the working set under its *original* item
    /// id (`context.admit`). Unlike `fetch` (transient read only), admit
    /// produces one lifecycle transition: the item re-enters the heap with
    /// the same id, re-stamped into the current task's scope, so it can be
    /// materialized without a later re-fetch. Terminal items (superseded,
    /// verified-fixed, tombstoned) are refused — semantic death never
    /// resurrects.
    Admit {
        item_id: ContextItemId,
        reason: String,
    },
    /// Persist a fact derived from a ref (`context.derive`): a *new* item
    /// with a new id and an explicit `DerivedFrom` edge to the source ref,
    /// so the derived knowledge is traceable but never confuses the source
    /// ref's identity with a copy.
    Derive {
        item_id: ContextItemId,
        fact: String,
        reason: String,
    },
    /// Replace the whole anchor-root projection (`task.anchor` roots →
    /// context policy). The runtime pushes this whenever the active task's
    /// anchor moves (patch/update/focus change) and before a GC pass, so
    /// GC and materialization see the current root set without the engine
    /// ever owning task authority. Not per-claim add/remove: the anchor is
    /// CAS authority, and this is a bounded replacement of its projection.
    AnchorRoots { roots: Vec<AnchorRootClaim> },
    /// Replace the TaskProgress checked-file projection (`path` /
    /// `path@revision` rows). The runtime pushes this before a GC pass so
    /// file-body auto-reactivation can skip paths the operational cache
    /// already names. Not a model-facing `context.manage` op; not P3.
    CheckedFiles { files: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ContextMaintenanceTrigger {
    #[default]
    UserInput,
    BeforeModel,
    AfterModel,
    AfterTool,
    FocusChanged,
    TaskCompleted,
    Checkpoint,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextQuery {
    pub current_input: String,
    pub budget_tokens: usize,
    #[serde(default)]
    pub hints: ContextHints,
}

impl ContextQuery {
    /// Named files share the same working-set allocation as other evidence.
    /// An older caller can only receive its smaller foreground envelope.
    pub fn foreground_budget_tokens(&self) -> usize {
        self.budget_tokens
            .min(self.hints.foreground_token_limit.unwrap_or(usize::MAX))
    }
}

/// Request-local choice for one matched public reply. A reference carries
/// provenance only. OnDemand may include a bounded preview and Runtime
/// can offer the existing fetch tool subject to normal surface policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriorReplyMode {
    Full,
    Reference,
    OnDemand,
}

/// Runtime knobs for one materialization. Kept open so later policy work can
/// add per-request guidance without breaking the contract.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextHints {
    /// Optional historical dialogue, keyed by the digest of an earlier
    /// user message in this task. Neither a root nor evidence of validity.
    /// Engines without a reversible dialogue buffer may ignore the hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_reply_to: Option<crate::ContentDigest>,
    /// Absent preserves the previous dialogue selection policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_reply_mode: Option<PriorReplyMode>,
    /// Hard cap on how many items the engine may select. Dependency
    /// expansion still respects it; `None` means the budget alone decides.
    pub max_selected_items: Option<usize>,
    /// The active task's typed root claims, projected from its TaskAnchor
    /// by the runtime. `PromptRequired` claims force their item into the
    /// model frame; the engine never sees the anchor itself (task authority
    /// stays with the TaskManager). Bounded by `MAX_ANCHOR_ROOT_CLAIMS`;
    /// terminal semantic state is never resurrected by a claim.
    #[serde(default)]
    pub anchor_roots: Vec<AnchorRootClaim>,
    /// Bounded prompt projection of the active TaskAnchor. The engine must
    /// not copy this onto `MaterializedContext` for prompt rendering; the
    /// runtime assembler receives the view from TaskManager. Engines may
    /// ignore it.
    #[serde(default)]
    pub task: Option<TaskAnchorView>,
    /// Checked `path` / `path@revision` rows from the runtime TaskProgress
    /// projection. This is identity/currentness only: it never proves that
    /// the model-facing request already carries the corresponding body.
    /// Engines must not copy this onto `MaterializedContext` for prompt
    /// rendering.
    #[serde(default)]
    pub checked_files: Vec<String>,
    /// Exact `path@revision` identities whose file bodies are carried by
    /// another low-authority layer of this same model request. **CTX-1/
    /// E01: informational only.** Identity alone can never prove interval
    /// coverage, so engines must not omit or re-price a historical body on
    /// this list alone — use [`Self::visible_body_windows`] with
    /// [`visible_body_windows_cover`]. Kept (serde-defaulted) so older
    /// checkpoints decode and richer consumers can still correlate
    /// identities with extents.
    #[serde(default)]
    pub visible_body_identities: Vec<String>,
    /// Bounded `fs.read` windows (path, revision, exposed line range)
    /// already carried by this same model request. This is the interval-aware
    /// sibling of `visible_body_identities`: a request that read L101–200 of
    /// rev-1 must NOT price a historical L1–100 record of rev-1 as
    /// "exact body already visible" (R09). Engines consume
    /// [`visible_body_windows_cover`] with their record's own range.
    #[serde(default)]
    pub visible_body_windows: Vec<FileBodyWindow>,
    /// Request-local estimates for exact native receipts that Runtime will
    /// project against bodies actually present in this same request. These
    /// estimates affect selection only; engines retain the original text.
    /// They confer no body exposure, permission, verification or completion.
    #[serde(default, deserialize_with = "deserialize_receipt_projection_costs")]
    pub receipt_projection_costs: Vec<ContextReceiptProjectionCost>,
    /// Exact text prices for complete User messages already emitted by
    /// Runtime in this request. No original text or event identity is copied.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_user_text_projection_costs"
    )]
    pub user_text_projection_costs: Vec<ContextUserTextProjectionCost>,
    /// Current-directive exact-mention ∩ ExecutionState known paths.
    /// Engines may transiently project those file bodies for this request
    /// without changing residency (no Warm→Resident, no Stored Admit).
    #[serde(default)]
    pub foreground_resources: Vec<ResourceKey>,
    /// An optional caller bound for foreground bodies. Current hosts encode
    /// None as null to use the query budget. Older hosts omit the field and
    /// validate replies against the original 2,048-token envelope.
    #[serde(default = "legacy_foreground_token_limit")]
    pub foreground_token_limit: Option<usize>,
}

fn legacy_foreground_token_limit() -> Option<usize> {
    Some(MAX_FOREGROUND_TOKENS)
}

pub const MAX_RECEIPT_PROJECTION_COSTS: usize = 64;
pub const MAX_USER_TEXT_PROJECTION_COSTS: usize = 64;
const RECEIPT_PROJECTION_FRAME_RESERVE: usize = 64;

/// Request-local price only: never exposure, source identity or authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextUserTextProjectionCost {
    pub content_sha256: crate::ContentDigest,
    pub original_content_bytes: usize,
    pub original_tokens: usize,
    pub projected_tokens: usize,
}

impl ContextUserTextProjectionCost {
    pub fn for_projection(original: &str, projected: &str) -> Option<Self> {
        let hint = Self {
            content_sha256: crate::ContentDigest::sha256_bytes(original.as_bytes()),
            original_content_bytes: original.len(),
            original_tokens: crate::tokens::approx_tokens(original),
            projected_tokens: crate::tokens::approx_tokens(projected)
                .saturating_add(RECEIPT_PROJECTION_FRAME_RESERVE),
        };
        hint.is_bounded().then_some(hint)
    }
    fn is_bounded(&self) -> bool {
        (1024..=crate::USER_INPUT_MAX_BYTES).contains(&self.original_content_bytes)
            && self.original_tokens > 0
            && self.original_tokens <= self.original_content_bytes
            && self.projected_tokens >= RECEIPT_PROJECTION_FRAME_RESERVE
            && self.projected_tokens < self.original_tokens
    }
}

fn deserialize_user_text_projection_costs<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ContextUserTextProjectionCost>, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = Vec<ContextUserTextProjectionCost>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("at most 64 bounded User text prices")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut hints = Vec::new();
            while let Some(hint) = seq.next_element::<ContextUserTextProjectionCost>()? {
                if hints.len() >= MAX_USER_TEXT_PROJECTION_COSTS || !hint.is_bounded() {
                    return Err(serde::de::Error::custom(
                        "invalid User text projection costs",
                    ));
                }
                hints.push(hint);
            }
            Ok(hints)
        }
    }
    deserializer.deserialize_seq(Visitor)
}

/// Exact bytes and raw accounting must match. Conflicting valid estimates
/// use the largest cost; Runtime independently checks the final witness.
pub fn projected_user_text_tokens(
    costs: &[ContextUserTextProjectionCost],
    content: &str,
) -> Option<usize> {
    if costs.is_empty() || costs.len() > MAX_USER_TEXT_PROJECTION_COSTS {
        return None;
    }
    let raw = crate::tokens::approx_tokens(content);
    let digest = crate::ContentDigest::sha256_bytes(content.as_bytes());
    costs
        .iter()
        .filter(|hint| {
            hint.is_bounded()
                && hint.original_content_bytes == content.len()
                && hint.original_tokens == raw
                && hint.content_sha256 == digest
        })
        .map(|hint| hint.projected_tokens)
        .max()
}

/// An exact-content cost hint generated by Runtime's final receipt renderer.
/// Contains no source body or replacement text and is never durable authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextReceiptProjectionCost {
    pub source: String,
    pub content_sha256: crate::ContentDigest,
    pub original_content_bytes: usize,
    pub original_tokens: usize,
    pub projected_tokens: usize,
}

impl ContextReceiptProjectionCost {
    pub fn for_projection(
        source: impl Into<String>,
        original: &str,
        projected: &str,
    ) -> Option<Self> {
        let hint = Self {
            source: source.into(),
            content_sha256: crate::ContentDigest::sha256_bytes(original.as_bytes()),
            original_content_bytes: original.len(),
            original_tokens: crate::tokens::approx_tokens(original),
            // A heuristic framing reserve, not a wire/tokenizer upper bound.
            // Runtime still applies its actual final-input budget guard.
            projected_tokens: crate::tokens::approx_tokens(projected)
                .saturating_add(RECEIPT_PROJECTION_FRAME_RESERVE),
        };
        hint.is_bounded().then_some(hint)
    }

    fn is_bounded(&self) -> bool {
        self.source.starts_with("tool:")
            && self.source.len() > 5
            && self.source.len() <= 128
            && !self.source.chars().any(char::is_control)
            && self.original_content_bytes > 0
            && self.original_content_bytes <= 256 * 1024
            && self.original_tokens > 0
            && self.original_tokens <= self.original_content_bytes
            && self.projected_tokens >= RECEIPT_PROJECTION_FRAME_RESERVE
            && self.projected_tokens < self.original_tokens
    }
}

fn deserialize_receipt_projection_costs<'de, D>(
    deserializer: D,
) -> Result<Vec<ContextReceiptProjectionCost>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // Stop at the cap rather than first allocating an unbounded Vec from wire.
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = Vec<ContextReceiptProjectionCost>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("at most 64 bounded receipt projection costs")
        }
        fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            let mut hints = Vec::new();
            while let Some(hint) = seq.next_element::<ContextReceiptProjectionCost>()? {
                if hints.len() >= MAX_RECEIPT_PROJECTION_COSTS || !hint.is_bounded() {
                    return Err(serde::de::Error::custom("invalid receipt projection costs"));
                }
                hints.push(hint);
            }
            Ok(hints)
        }
    }
    deserializer.deserialize_seq(Visitor)
}

/// Match the original bytes and exact producer; conflicting valid estimates
/// use the larger cost. Missing/oversized/inconsistent hints retain raw cost.
pub fn projected_receipt_tokens(
    costs: &[ContextReceiptProjectionCost],
    source: Option<&str>,
    content: &str,
) -> Option<usize> {
    if costs.is_empty() || costs.len() > MAX_RECEIPT_PROJECTION_COSTS {
        return None;
    }
    let source = source?;
    let raw = crate::tokens::approx_tokens(content);
    let candidates: Vec<_> = costs
        .iter()
        .filter(|hint| {
            hint.is_bounded()
                && hint.source == source
                && hint.original_content_bytes == content.len()
                && hint.original_tokens == raw
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let digest = crate::ContentDigest::sha256_bytes(content.as_bytes());
    candidates
        .into_iter()
        .filter(|hint| hint.content_sha256 == digest)
        .map(|hint| hint.projected_tokens)
        .max()
}

#[cfg(test)]
mod receipt_projection_cost_tests {
    use super::*;

    fn hint() -> (String, ContextReceiptProjectionCost) {
        let original = "exact native receipt ".repeat(160);
        let hint = ContextReceiptProjectionCost::for_projection(
            "tool:edit.patch",
            &original,
            "body reference",
        )
        .unwrap();
        (original, hint)
    }

    #[test]
    fn receipt_cost_requires_exact_source_bytes_and_raw_accounting() {
        let (original, hint) = hint();
        assert_eq!(
            projected_receipt_tokens(
                std::slice::from_ref(&hint),
                Some("tool:edit.patch"),
                &original
            ),
            Some(hint.projected_tokens)
        );
        assert_eq!(
            projected_receipt_tokens(std::slice::from_ref(&hint), Some("tool:other"), &original),
            None
        );
        let mut changed = original.clone();
        changed.replace_range(0..1, "X");
        assert_eq!(
            projected_receipt_tokens(
                std::slice::from_ref(&hint),
                Some("tool:edit.patch"),
                &changed
            ),
            None
        );
        let mut bad = hint.clone();
        bad.original_tokens += 1;
        assert_eq!(
            projected_receipt_tokens(&[bad], Some("tool:edit.patch"), &original),
            None
        );
        let mut higher = hint.clone();
        higher.projected_tokens += 10;
        assert_eq!(
            projected_receipt_tokens(&[hint, higher.clone()], Some("tool:edit.patch"), &original),
            Some(higher.projected_tokens)
        );
    }

    #[test]
    fn receipt_cost_wire_and_in_process_bounds_fail_closed() {
        let (original, hint) = hint();
        let mut hints = ContextHints {
            receipt_projection_costs: vec![hint.clone(); MAX_RECEIPT_PROJECTION_COSTS],
            ..Default::default()
        };
        let wire = serde_json::to_value(&hints).unwrap();
        assert!(serde_json::from_value::<ContextHints>(wire).is_ok());
        hints.receipt_projection_costs.push(hint);
        assert_eq!(
            projected_receipt_tokens(
                &hints.receipt_projection_costs,
                Some("tool:edit.patch"),
                &original
            ),
            None
        );
        assert!(
            serde_json::from_value::<ContextHints>(serde_json::to_value(hints).unwrap()).is_err()
        );
        assert!(
            ContextReceiptProjectionCost::for_projection("system", &original, "reference")
                .is_none()
        );
        assert!(
            ContextReceiptProjectionCost::for_projection("tool:edit.patch", "short", "reference")
                .is_none()
        );
    }

    #[test]
    fn old_context_hints_have_no_receipt_discount() {
        let mut wire = serde_json::to_value(ContextHints::default()).unwrap();
        wire.as_object_mut()
            .unwrap()
            .remove("receipt_projection_costs");
        let restored: ContextHints = serde_json::from_value(wire).unwrap();
        assert!(restored.receipt_projection_costs.is_empty());
        assert_eq!(
            projected_receipt_tokens(
                &restored.receipt_projection_costs,
                Some("tool:edit.patch"),
                "body"
            ),
            None
        );
    }
}

/// Workspace path identity used by prompt hints. Not a GC residency key.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResourceKey {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

/// Hard cap on the anchor-root projection the runtime pushes into one
/// materialization or GC pass. The model cannot grow the root set without
/// bound through anchor patches.
pub const MAX_ANCHOR_ROOT_CLAIMS: usize = 64;

/// Hard cap on the checked-file projection the runtime pushes into one
/// GC pass. Matches the ResumePoint file cache; extra rows are dropped
/// from the front (oldest) so the engine never sees an unbounded set.
pub const MAX_CHECKED_FILE_HINTS: usize = 32;

/// Hard cap on exact body-presence hints for one materialization. The
/// runtime currently contributes at most the retained turn exchanges plus
/// the bounded checkpoint spill, but implementations must not rely on a
/// caller respecting that smaller product limit.
pub const MAX_VISIBLE_BODY_HINTS: usize = 16;

/// Max file bodies in one CURRENT FOREGROUND EVIDENCE projection.
pub const MAX_FOREGROUND_RESOURCES: usize = 2;

/// Foreground envelope understood by callers predating query-sized replies.
pub const MAX_FOREGROUND_TOKENS: usize = 2048;

/// Bounded prompt projection of a `TaskAnchor`. Raw refs and bodies stay
/// out: the assembler renders this contract in the focus frame, while
/// `anchor_roots` carry the independent prompt/residency/storage claims.
/// The engine must not own, score, or patch this view.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct TaskAnchorView {
    /// Validated original user directions owned by Runtime, not Context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_directives: Option<Box<UserDirectiveHistoryView>>,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub validation_checks: Vec<crate::ValidationCheckProposal>,
    pub original_goal: String,
    pub current_interpretation: String,
    pub constraints: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub plan_progress: Vec<String>,
    pub open_loops: Vec<String>,
    /// `task.manage` 提交的单一可替换下一步指引。它是提示，
    /// 不是 planner：模型仍自主决定下一次调用。
    #[serde(default)]
    pub next_action: String,
    /// Runtime projection of accepted workspace and verification observations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<Box<TaskContinuationView>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskContinuationView {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comparison_failures: Vec<crate::ComparisonObservation>,
    #[serde(default)]
    pub additional_comparison_cases: usize,
    pub workspace_revision: u64,
    pub next_action_needs_review: bool,
    pub recent_edits: Vec<ContinuationEdit>,
    pub verification: Option<ContinuationVerification>,
    pub verification_due: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContinuationEdit {
    pub path: String,
    pub revision: String,
    pub freshness: ResourceFreshness,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContinuationVerification {
    pub tool: String,
    pub call_id: String,
    pub observed_world: u64,
    pub process: Option<crate::ExecutionProcessOutcome>,
    pub host_verification: bool,
    pub recipe_outcome: Option<String>,
    pub evidence_ref: Option<String>,
}

impl TaskAnchorView {
    pub fn is_empty(&self) -> bool {
        self.original_goal.is_empty()
            && self.current_interpretation.is_empty()
            && self.constraints.is_empty()
            && self.acceptance_criteria.is_empty()
            && self.plan_progress.is_empty()
            && self.open_loops.is_empty()
            && self.next_action.is_empty()
            && self.validation_checks.is_empty()
            && self.continuation.is_none()
    }

    /// Context needs coverage metadata to avoid duplicate dialogue, not a
    /// second copy of the task-owned user bodies on every selection pass.
    pub fn context_hint(&self) -> Self {
        Self {
            user_directives: self.user_directives.as_ref().map(|history| {
                Box::new(UserDirectiveHistoryView {
                    committed_reply_ids: Vec::new(),
                    task_id: history.task_id,
                    complete: history.complete,
                    explicitly_edited: history.explicitly_edited,
                    prior: Vec::new(),
                })
            }),
            revision: self.revision,
            validation_checks: self.validation_checks.clone(),
            original_goal: self.original_goal.clone(),
            current_interpretation: self.current_interpretation.clone(),
            constraints: self.constraints.clone(),
            acceptance_criteria: self.acceptance_criteria.clone(),
            plan_progress: self.plan_progress.clone(),
            open_loops: self.open_loops.clone(),
            next_action: self.next_action.clone(),
            continuation: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserDirectiveView {
    pub input_id: crate::RuntimeInputId,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserDirectiveHistoryView {
    /// Runtime-rendered historical facts. Never completion or a waiver.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub committed_reply_ids: Vec<crate::RuntimeInputId>,
    pub task_id: TaskId,
    pub complete: bool,
    #[serde(default)]
    pub explicitly_edited: bool,
    pub prior: Vec<UserDirectiveView>,
}

/// 证据前沿的一轮确定性分类。只陈述世界能证明改变了什么，不是 planner。
/// 只有 [`FrontierDelta::advances_frontier`] 为真的三种清停滞与收敛债务；
/// Unknown 失效只是"世界可能变了"，不等于可证明的世界进展。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrontierDelta {
    /// 已知足迹的成功 mutation：世界确实变了。
    ObservedWorldChange,
    /// 未知足迹：世界可能变了但不可证明。不清停滞、不清收敛债务。
    WorldInvalidatedUnknown,
    /// 世界未变而知识改进：新事实、新验证行或新前沿证据。
    EvidenceAdvanced,
    /// New observation whose relevance to the current task is unconfirmed.
    ExploratoryEvidence,
    /// 失效后的同一语义证据重新被证明为当前。它修复 currentness，
    /// 但没有增加新知识，因此不清除收敛债务。
    EvidenceReconfirmed,
    /// 一条未满足义务解除（失败清除等）且无新证据。
    ObligationResolved,
    /// 同 world revision 下重复了已知证据或结果。
    RedundantEvidence,
    #[default]
    NoProgress,
}

/// 派生任务结算标签：证据驱动的动态状态（决策边界，不是自动停止）。
/// 从 Execution Frontier、义务账本与验证基础推导；任何新的 accepted
/// mutation、新用户约束、失效/失败验证或未解义务把任务推回
/// `Working`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettlementLabel {
    /// 有未解义务或未修复失败，验证也未覆盖当前世界。
    #[default]
    Working,
    /// 一次适用的 accepted mutation 使证明失效：验证欠。
    VerificationDue,
    /// 可信验证基础覆盖了该变更，但仍有无未解义务/失败。
    VerifiedCurrent,
    /// 无未解约束、义务、失败或 in-flight 操作：当前工作已结算。
    /// 模型仍自主选择 ordinary final、`task.complete` 或具体续做。
    SettledCandidate,
}

impl FrontierDelta {
    /// 是否为可证明的前沿推进。只有推进轮清停滞签名、失败聚类与
    /// 收敛债务；其余 delta 只累计债务。
    pub fn advances_frontier(self) -> bool {
        matches!(
            self,
            Self::ObservedWorldChange | Self::EvidenceAdvanced | Self::ObligationResolved
        )
    }

    /// 提示行里的紧凑记号，供 recent-deltas 摘要使用。
    pub fn token(self) -> &'static str {
        match self {
            Self::ObservedWorldChange => "world",
            Self::WorldInvalidatedUnknown => "unknown",
            Self::EvidenceAdvanced => "evidence",
            Self::ExploratoryEvidence => "explored",
            Self::EvidenceReconfirmed => "reconfirmed",
            Self::ObligationResolved => "obligation",
            Self::RedundantEvidence => "redundant",
            Self::NoProgress => "none",
        }
    }
}

/// 一条前沿证据的有效域。决定它在没有新观察时何时自然失效：
/// `Turn` 只在当轮可信；`WorkspaceRevision` 绑定世界版本，版本推进即
/// 过期；`Resource` 绑定 path@digest 身份，身份不变则持续为真。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceValidity {
    Turn,
    WorkspaceRevision(u64),
    Resource { path: String, digest: String },
}

/// 最小操作事实词汇：一条成功只读观察（或成功命令运行）的有界记录。
/// raw body 永不入内——正文留在 user-role / artifact 层。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ExecutionEvidence {
    pub key: String,
    pub outcome: String,
    pub observed_world_revision: u64,
    pub validity: EvidenceValidity,
    pub argument_digest: String,
    /// Digest of the bounded semantic result (or sealed artifact bytes).
    /// Kept separate from the human-readable summary so revalidation can
    /// distinguish currentness repair from genuinely new evidence.
    #[serde(default)]
    pub outcome_digest: String,
    /// Proven duplicate observations retained across intervening targets.
    /// Historical repetition is not proof of a currently visible body.
    #[serde(default)]
    pub repeated_observations: u32,
    /// Whether this row is currently valid. Invalidated rows remain in the
    /// same bounded table as dormant semantic fingerprints; prompt
    /// projection still requires this flag plus the validity binding.
    #[serde(default = "default_execution_evidence_current")]
    pub current: bool,
    #[serde(default)]
    pub turn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_ref: Option<String>,
    /// Bounded fs.read coverage carried by this semantic row. A path-level
    /// key can represent multiple disjoint windows of the same revision;
    /// retaining the windows prevents A→B→A→B reads from looking novel just
    /// because the last read replaced the previous range.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coverage: Vec<FileBodyWindow>,
}

fn default_execution_evidence_current() -> bool {
    true
}

/// Read-only projection of Runtime's existing verification validity.
/// This does not declare a recipe, its coverage, or task completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationProgressState {
    #[default]
    NotRun,
    Pending,
    Current,
    Stale,
    Failed,
}

impl VerificationProgressState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRun => "not_run",
            Self::Pending => "pending",
            Self::Current => "current",
            Self::Stale => "stale",
            Self::Failed => "failed",
        }
    }
}

/// Current evidence availability, derived by the Runtime rather than proposed
/// by a tool or model. An exact host PASS remains scoped to its verification
/// identity and basis; this projection cannot establish acceptance coverage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VerificationProgressView {
    pub state: VerificationProgressState,
    #[serde(default)]
    pub current_exact_pass: bool,
}

/// Current evidence for one host-declared acceptance criterion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriterionVerificationView {
    pub index: u32,
    pub domain: String,
    pub state: VerificationProgressState,
}

/// Advisory relationship of a named host recipe to the current directive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeVerificationRole {
    #[default]
    Unbound,
    Requested,
    Supplementary,
    Conditional,
    Withdrawn,
}

impl RecipeVerificationRole {
    fn is_unbound(&self) -> bool {
        *self == Self::Unbound
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unbound => "unbound",
            Self::Requested => "requested",
            Self::Supplementary => "supplementary",
            Self::Conditional => "conditional",
            Self::Withdrawn => "withdrawn",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeCondition {
    pub prerequisite: String,
    pub on_pass: bool,
    pub applies: Option<bool>,
}

/// A named check or the latest observed result for one host recipe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeVerificationView {
    pub recipe_id: String,
    pub revision: String,
    pub purpose: Option<String>,
    pub domain: Option<String>,
    pub state: VerificationProgressState,
    #[serde(default, skip_serializing_if = "RecipeVerificationRole::is_unbound")]
    pub role: RecipeVerificationRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<RecipeCondition>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub current_exact_pass: bool,
}

/// Runtime's bounded join of host criteria and native recipe observations.
/// Recipe roles are advisory and cannot supply host-declared acceptance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskVerificationView {
    pub criteria: Vec<CriterionVerificationView>,
    pub recipes: Vec<RecipeVerificationView>,
}

impl TaskVerificationView {
    pub fn requested_recipes(&self) -> impl Iterator<Item = &RecipeVerificationView> {
        self.recipes.iter().filter(|row| {
            row.role == RecipeVerificationRole::Requested
                || (row.role == RecipeVerificationRole::Conditional
                    && row
                        .condition
                        .as_ref()
                        .and_then(|condition| condition.applies)
                        == Some(true))
        })
    }

    pub fn has_deferred_recipe_scope(&self) -> bool {
        self.recipes.iter().any(|row| {
            matches!(
                row.role,
                RecipeVerificationRole::Conditional | RecipeVerificationRole::Withdrawn
            )
        })
    }
}

/// Host-observed invocation evidence, never a requirement PASS. Source
/// epochs refer to Runtime observations, not an external service's loaded code.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ValidationObservationView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation: Option<crate::NativeInvocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_scope: Option<crate::ValidationScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<crate::ExecutionProcessOutcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_versions: Vec<ResourceKey>,
    pub call_id: String,
    pub tool_name: String,
    pub ok: bool,
    pub observed_world_revision: u64,
    pub observation_window_ms: (u64, u64),
    pub source_basis: Vec<String>,
    pub host_verification: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_context: Option<crate::ExecutionLaunchContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<crate::ReportedValidation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_ref: Option<String>,
    /// Exact bounded suffix of the delivered tool text, always user-role data.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output_tail: String,
    #[serde(default)]
    pub output_tail_partial: bool,
    /// Exact prefix and suffix share the existing 512-character envelope.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output_head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_snapshot: Option<crate::ValidationOutputSnapshot>,
}

/// Execution observations and planning proposals have distinct lifetimes.
/// This projection is advisory data, never acceptance or effect authority.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DecisionResultView {
    pub call_id: String,
    pub tool: String,
    pub ok: bool,
    pub failure: Option<crate::ToolFailureClass>,
    pub targets: Vec<String>,
    pub observed_round: u64,
    pub observed_world: u64,
    pub evidence_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExecutionDecisionView {
    pub reported_plan_round: Option<u64>,
    pub reported_plan_world: Option<u64>,
    pub observation_round: u64,
    pub last_result: Option<DecisionResultView>,
    pub unapplied_edits: Vec<DecisionResultView>,
}

/// Bounded prompt projection of an `ExecutionState`. Operational cache only:
/// checked resources, revision-bound verification facts, failed operations.
/// Goal/blockers/next-actions belong to `TaskAnchor`. Bodies stay in storage.
/// Prompt projection is hard-capped by [`MAX_TASK_PROGRESS_PROMPT_CHARS`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct TaskProgressView {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_notes: Vec<crate::TaskNoteView>,
    /// Present only for an explicitly enabled autonomous execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autonomous_execution: Option<Box<crate::AutonomousExecutionView>>,
    /// Runtime-derived control scope, not a grant, loaded target or PASS.
    /// Absent in old views means unknown; prose is never parsed as authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_repair_scope: Option<CompletionRepairScope>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub validation_checks: Vec<crate::ValidationCheckView>,
    /// Native evidence exceeded the bounded node association capacity.
    /// Journals retain the call; missing coverage stays unknown.
    #[serde(default)]
    pub validation_association_overflow: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_sources: Vec<ResourceKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argument_repairs: Vec<crate::ArgumentRepairView>,
    pub anchor_revision: u64,
    #[serde(default)]
    pub workspace_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_state: Option<ExecutionDecisionView>,
    /// Live actor budget for this decision, not durable task state. Never a
    /// completion claim; a resumed turn derives a new budget from its host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_budget: Option<ModelDecisionBudget>,
    /// Live attempted-search count, owned by RuntimeActor. Observational,
    /// never a per-turn admission limit or proof of successful queries.
    /// Absence in older views means unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_searches_used: Option<u32>,
    /// Ephemeral host handle inventory; last observations are not current
    /// process progress or acceptance proof.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_sessions: Option<crate::ProcessSessionInventory>,
    /// Bounded no-effect argument correction; not a completion blocker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_role_repair: Option<String>,
    pub checked_files: Vec<String>,
    /// Previously observed paths whose last workspace check confirmed absence.
    /// An omitted path alone says nothing about its present version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_files: Vec<String>,
    pub verifications: Vec<String>,
    /// Empty verification lists do not distinguish never-run, stale, pending
    /// or failed evidence. Old serialized views have no status and remain
    /// unknown; readers must not manufacture a NotRun fact for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_status: Option<VerificationProgressView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_verification: Option<Box<TaskVerificationView>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub validation_observations: Vec<ValidationObservationView>,
    /// One still-open native execution incident retained across diagnostic
    /// churn. An attention projection, never verification or retry authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair_observation: Option<ValidationObservationView>,
    pub failed_commands: Vec<String>,
    /// Last deferred `task.complete` terminal-commit failure. This is a
    /// bounded runtime fact, not a transcript retry instruction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_commit_failure: Option<String>,
    /// Current Runtime-derived repair stage after a refused durable
    /// completion. Recomputed from current task/world authority each model
    /// decision; never copied from transcript history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_repair: Option<String>,
    /// 类型化操作证据行（身份/digest/计数），最新在前、有界。只含
    /// key + 结果 + world 版本，不含任何工具正文。
    #[serde(default)]
    pub operational_evidence: Vec<String>,
    /// 未解析执行 blocker 的有界警告行（≤2）。每行对应一个
    /// 由 typed 失效事实开出的义务；无关推进不清除它们。
    #[serde(default)]
    pub unresolved_blockers: Vec<String>,
    /// Deterministic stall signal: the same operation
    /// signature has produced no world progress for consecutive rounds.
    /// Advisory prompt line, never an execution block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_warning: Option<String>,
    /// 收敛软提示：连续多轮无可证明前沿推进时的 advisory 行，
    /// 不阻断执行。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frontier_warning: Option<String>,
    /// 交付停滞软提示：连续多轮没有产物变更、通过的验证或义务解除时的
    /// advisory 行。只读知识更新（包括反复读到被外部控制器改写的外部反馈
    /// 文件）不解除它。不阻断执行，也不是完成或权限声明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_warning: Option<String>,
    /// LONG-TASK advisory: one bounded statement that the whole task may
    /// now be closed, projected only while a derived completion-opportunity
    /// lease is outstanding for this decision. Never an execution block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_opportunity: Option<String>,
    /// Derived settlement decision boundary: one bounded, neutral statement
    /// projected by the actor only when the task-aware join has risen to
    /// `SettledCandidate` and the projection switch is on. Not an
    /// instruction to stop; the model keeps the choice of ordinary final,
    /// durable `task.complete` or concrete continuation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement: Option<String>,
}

/// Hard cap on the assembled TASK PROGRESS prompt block. List-length caps
/// on ResumePoint are not enough: 32 × 200-char rows still overflow.
pub const MAX_TASK_PROGRESS_PROMPT_CHARS: usize = 2_048;

/// The part of execution affected by current completion-repair state. This
/// observation does not waive any Core approval, recovery or budget boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionRepairScope {
    #[serde(rename = "durable_task_closure")]
    DurableClosure,
    Turn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelDecisionBudget {
    pub current_round: usize,
    pub max_rounds: usize,
}

impl TaskProgressView {
    pub fn is_empty(&self) -> bool {
        self.autonomous_execution.is_none()
            && self.completion_repair_scope.is_none()
            && self.checked_files.is_empty()
            && self.missing_files.is_empty()
            && self.validation_checks.is_empty()
            && self.related_sources.is_empty()
            && !self.validation_association_overflow
            && self.argument_repairs.is_empty()
            && self.argument_role_repair.is_none()
            && self.process_sessions.is_none()
            && self.decision_budget.is_none()
            && self.decision_state.is_none()
            && self.discovery_searches_used.is_none()
            && self.verifications.is_empty()
            && self.task_verification.is_none()
            && self.validation_observations.is_empty()
            && self.repair_observation.is_none()
            && self.failed_commands.is_empty()
            && self.completion_commit_failure.is_none()
            && self.completion_repair.is_none()
            && self.operational_evidence.is_empty()
            && self.unresolved_blockers.is_empty()
            && self.stall_warning.is_none()
            && self.frontier_warning.is_none()
            && self.delivery_warning.is_none()
            && self.completion_opportunity.is_none()
            && self.settlement.is_none()
    }

    /// Whether `Checked` already names this workspace path (`path` or
    /// `path@revision`). Slash-normalized; a prefix cousin (`src/a.rs.bak`)
    /// is not a hit.
    pub fn covers_path(&self, path: &str) -> bool {
        checked_files_cover_path(&self.checked_files, path)
    }
}

/// Whether a TaskProgress `Checked` row already names `path` (`path` or
/// `path@revision`). Shared by the assembler and engine packing.
pub fn checked_files_cover_path(checked_files: &[String], path: &str) -> bool {
    let path = crate::normalize_resource_path(path);
    if path.is_empty() {
        return false;
    }
    let prefix = format!("{path}@");
    checked_files.iter().any(|row| {
        let row = crate::normalize_resource_path(row);
        row == path || row.starts_with(&prefix)
    })
}

/// Canonical exact identity for a model-visible file body. Empty paths or
/// revisions cannot prove body equivalence and therefore return `None`.
pub fn file_body_identity(path: &str, revision: &str) -> Option<String> {
    let path = crate::normalize_resource_path(path);
    let revision = revision.trim();
    if path.is_empty() || revision.is_empty() {
        return None;
    }
    Some(format!("{path}@{revision}"))
}

/// Whether the current request already carries the exact body identity.
/// Matching is exact after slash normalization; path-only rows and another
/// revision never cover a body. This identity-level check cannot prove
/// *interval* coverage: two fs.read windows of the same revision are
/// distinct bodies, so callers that know ranges must use
/// [`visible_body_windows_cover`] instead.
pub fn visible_body_identities_cover(
    visible_body_identities: &[String],
    path: &str,
    revision: Option<&str>,
) -> bool {
    let Some(identity) = revision.and_then(|revision| file_body_identity(path, revision)) else {
        return false;
    };
    visible_body_identities
        .iter()
        .take(MAX_VISIBLE_BODY_HINTS)
        .any(|row| crate::normalize_resource_path(row) == identity)
}

/// One model-visible `fs.read` window of a file version. The file revision
/// identifies the *version*; `start_line`/`end_line` (inclusive, 1-indexed)
/// bound the interval this read actually exposed. A whole-file read reports
/// `covers_file`, which subsumes any interval. Unknown ranges are never a
/// coverage proof: a window without bounds covers nothing beyond itself.
///
/// `complete` distinguishes "the tool exposed this interval" from "the
/// interval survived into the request". A body that the broker or a
/// checkpoint clipped after the fact must set `complete = false`: the
/// declared range is then an upper bound of what was captured, not proof
/// that the model saw it (F01). Partial windows never upgrade to whole-file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileBodyWindow {
    /// Normalized workspace-relative path.
    pub path: String,
    /// Content revision of the version these lines came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Inclusive 1-indexed first line exposed by the read, when bounded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    /// Inclusive 1-indexed last line exposed by the read, when bounded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    /// The read exposed the whole file (covers every interval).
    #[serde(default)]
    pub covers_file: bool,
    /// Whether the captured body still spans the declared range in full.
    /// `false` means a later stage truncated the body: the window can no
    /// longer prove coverage of the interval it names. Defaults to `true`
    /// so pre-existing callers that only ever build unclipped windows keep
    /// their old meaning.
    #[serde(default = "default_true")]
    pub complete: bool,
}

/// Serde default for [`FileBodyWindow::complete`]. Unclipped windows are the
/// only shape older serialized hints can carry, so decoding them as complete
/// preserves the previous semantics instead of silently weakening coverage.
fn default_true() -> bool {
    true
}

/// Cap on `FileBodyWindow` hints in one request, mirroring
/// [`MAX_VISIBLE_BODY_HINTS`] so the two hints stay comparably priced.
pub const MAX_VISIBLE_BODY_WINDOWS: usize = MAX_VISIBLE_BODY_HINTS;

/// Whether the current request already carries the file body *interval*
/// that a historical record spans. The rule the prompt dedup, the Context
/// descriptor and the required-miss judgment all consume:
///
/// ```text
/// same(path, revision) ∧ historical_interval ⊆ union(visible_intervals)
/// ```
///
/// Coverage is strict: a matching window that reports an unknown range
/// covers nothing (an unbounded window is not a whole-file proof), and a
/// historical record with an unknown range cannot be declared covered
/// (`covers_file` windows are the only way an unbounded record is covered).
/// Windows with a different revision never cover the record. A window that
/// was clipped after the read (`complete = false`) proves nothing about the
/// interval it names — the declared range is only an upper bound (F01).
pub fn visible_body_windows_cover(
    visible_windows: &[FileBodyWindow],
    path: &str,
    revision: Option<&str>,
    record_start_line: Option<u32>,
    record_end_line: Option<u32>,
) -> bool {
    if !resource_path_has_exact_identity(path) {
        return false;
    }
    let Some(revision) = revision.map(str::trim).filter(|r| !r.is_empty()) else {
        return false;
    };
    let path = crate::normalize_resource_path(path);
    // Windows are bounded; too many hints means the caller exceeded the
    // price and the answer must stay conservative (no coverage proof).
    let mut covering: Vec<(u32, u32)> = Vec::new();
    for window in visible_windows.iter().take(MAX_VISIBLE_BODY_WINDOWS) {
        if !resource_path_has_exact_identity(&window.path)
            || window.revision.as_deref().is_none_or(|r| r != revision)
            || crate::normalize_resource_path(&window.path) != path
        {
            continue;
        }
        // A clipped body cannot prove it carried the range it claims: the
        // interval is an upper bound, not an exposure. Conservative only —
        // never a coverage proof.
        if !window.complete {
            continue;
        }
        if window.covers_file {
            return true;
        }
        let (Some(start), Some(end)) = (window.start_line, window.end_line) else {
            continue; // unknown window range: no interval to contribute
        };
        covering.push((start, end));
    }
    // A record with an unknown range is only provably covered by a
    // covers_file window (handled above); merge the known intervals and
    // check containment of the record's own known range.
    let (Some(record_start), Some(record_end)) = (record_start_line, record_end_line) else {
        return false;
    };
    covering.sort_unstable();
    // At least one window must actually cover the record's start.
    let filtered: Vec<(u32, u32)> = covering
        .into_iter()
        .filter(|(start, end)| start <= &record_end && record_start <= *end)
        .collect();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (start, end) in filtered {
        if merged
            .last()
            .is_some_and(|(_, prev_end)| prev_end + 1 >= start)
        {
            let (ms, me) = merged.pop().unwrap();
            merged.push((ms, me.max(end)));
        } else {
            merged.push((start, end));
        }
    }
    merged
        .iter()
        .any(|(start, end)| *start <= record_start && record_end <= *end)
}

/// Why a record is a root. Independent of `AnchorRootStrength` (how strongly
/// to hold it) so prompt, residency, and storage decisions stay separate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootReason {
    #[default]
    TaskAnchor,
    CurrentEpisode,
    OpenLoop,
    HardConstraint,
    ActiveError,
    CompletionPending,
    CompletionEvidence,
    StrongDependency,
    ExplicitLease,
    AuditPin,
}

/// One typed root claim projected from a `TaskAnchor` into the context
/// policy. The ref names a context item id, `context://run/<id>` uri, or an
/// exact entity signature; the strength says how strongly the policy must
/// hold it. The anchor itself lives with the runtime — this is a bounded
/// projection, never a copy of task authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AnchorRootClaim {
    /// The referenced item: an item id string, a `context://run/<id>` uri,
    /// or an exact entity signature.
    pub item_ref: String,
    /// How strongly the context policy must hold the claim.
    pub strength: AnchorRootStrength,
    /// Which anchor field the claim came from (provenance/audit).
    pub source_field_id: String,
    /// Anchor revision this claim was projected from.
    #[serde(default)]
    pub anchor_revision: u64,
    /// Why this claim is a root. Independent of `strength`.
    #[serde(default)]
    pub reason: RootReason,
}

impl Default for AnchorRootClaim {
    fn default() -> Self {
        Self {
            item_ref: String::new(),
            strength: AnchorRootStrength::Recallable,
            source_field_id: String::new(),
            anchor_revision: 0,
            reason: RootReason::TaskAnchor,
        }
    }
}

/// How strongly the context policy must hold one anchor root claim.
/// The three protections are independent decisions: prompt membership,
/// online residency, and storage retention. PromptRequired implies
/// residency only because a body must be available to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorRootStrength {
    /// The item must be in the model prompt for this task.
    PromptRequired,
    /// The item must stay resident in the working set (a GC root).
    ResidentRequired,
    /// The item must survive in storage (never permanently deleted).
    StorageRequired,
    /// The item is recallable on demand; no residency guarantee.
    Recallable,
}

impl AnchorRootStrength {
    /// Mandatory materialization: force the item into the next model frame.
    pub fn requires_prompt(self) -> bool {
        matches!(self, Self::PromptRequired)
    }

    /// Online residency: keep or recall the body in the fast working set.
    /// PromptRequired implies residency because rendering needs the body.
    pub fn requires_residency(self) -> bool {
        matches!(self, Self::PromptRequired | Self::ResidentRequired)
    }

    /// Storage retention: forbid permanent deletion while the claim stands.
    /// Does not by itself keep the body resident or in the prompt.
    pub fn requires_storage(self) -> bool {
        matches!(self, Self::StorageRequired)
    }
}

/// One explainable root protection applied this GC/storage-GC pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AnchorRootProtection {
    pub item_ref: String,
    pub strength: AnchorRootStrength,
    pub source_field_id: String,
    pub anchor_revision: u64,
    pub reason: RootReason,
}

impl From<&AnchorRootClaim> for AnchorRootProtection {
    fn from(claim: &AnchorRootClaim) -> Self {
        Self {
            item_ref: claim.item_ref.clone(),
            strength: claim.strength,
            source_field_id: claim.source_field_id.clone(),
            anchor_revision: claim.anchor_revision,
            reason: claim.reason,
        }
    }
}

/// Hard bound on full working-set item ids carried by one consumption
/// acknowledgement. The runtime applies the same cap to materialization, so
/// the audit/event payload cannot grow with the history length.
pub const CONTEXT_CONSUMPTION_ACK_ITEM_CAP: usize = 256;

/// Maximum visible chars in one selection reason. Explanatory text about
/// why an item entered the frame must stay out of the prompt-adjacent
/// durable event surface; 512 chars keeps real engine reasons intact while
/// bounding hostile adapters.
pub const CONTEXT_SELECTION_REASON_CHARS: usize = 512;

/// Exact, bounded acknowledgement of the context frame a successful model
/// operation consumed. `materialize` is a non-consuming preview; only this
/// commit may reinforce access/recency. Refused, failed, cancelled or stale
/// operations never send an acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextConsumptionAck {
    pub turn_id: TurnId,
    pub operation_id: OperationId,
    pub model_round: usize,
    /// Opaque id returned by the exact `materialize` preview used to build
    /// the provider request.
    pub materialization_id: u64,
    /// Full context bodies actually rendered into the final request.
    pub item_ids: Vec<ContextItemId>,
    /// Lightweight external descriptors actually rendered into the final
    /// request. These are ids, not copied summaries/bodies.
    #[serde(default)]
    pub external_item_ids: Vec<ContextItemId>,
    /// Foreground evidence bodies the prompt actually rendered
    /// (`MaterializedContext.foreground`): transient rehydration the model
    /// saw even though it never changed residency. Observability only —
    /// engines record it as a weak access signal and must not Admit,
    /// reinforce scoring, or change residency from it.
    #[serde(default)]
    pub foreground_item_ids: Vec<ContextItemId>,
    /// Exact complete file intervals present in the FINAL successful request,
    /// including retained/restored protocol bodies. Preview hints are not an ack.
    #[serde(default)]
    pub file_body_windows: Vec<FileBodyWindow>,
}

impl ContextConsumptionAck {
    pub fn validate(&self) -> AgentResult<()> {
        if self.file_body_windows.len() > MAX_VISIBLE_BODY_WINDOWS {
            return Err(AgentError::InvalidRequest(
                "context consumption file windows exceed the cap".into(),
            ));
        }
        for window in &self.file_body_windows {
            if !resource_path_has_exact_identity(&window.path)
                || window.path.len() > 1024
                || window
                    .revision
                    .as_ref()
                    .is_none_or(|revision| revision.is_empty() || revision.len() > 256)
                || !window.complete
                || (!window.covers_file
                    && !matches!((window.start_line, window.end_line), (Some(start), Some(end)) if start > 0 && end >= start))
            {
                return Err(AgentError::InvalidRequest(
                    "context consumption file window is not exact complete exposure".into(),
                ));
            }
        }
        if self.item_ids.len() > CONTEXT_CONSUMPTION_ACK_ITEM_CAP {
            return Err(AgentError::InvalidRequest(format!(
                "context consumption ack carries {} item ids, above the {} cap",
                self.item_ids.len(),
                CONTEXT_CONSUMPTION_ACK_ITEM_CAP
            )));
        }
        if self.external_item_ids.len() > CONTEXT_MAP_VIEW_CAP {
            return Err(AgentError::InvalidRequest(format!(
                "context consumption ack carries {} external ids, above the {} cap",
                self.external_item_ids.len(),
                CONTEXT_MAP_VIEW_CAP
            )));
        }
        let mut seen = HashSet::with_capacity(self.item_ids.len() + self.external_item_ids.len());
        if self.item_ids.iter().any(|id| !seen.insert(*id)) {
            return Err(AgentError::InvalidRequest(
                "context consumption ack contains duplicate item ids".into(),
            ));
        }
        if self.external_item_ids.iter().any(|id| !seen.insert(*id)) {
            return Err(AgentError::InvalidRequest(
                "context consumption ack contains a duplicate item identity".into(),
            ));
        }
        // Foreground identities only need distinctness among themselves:
        // the same body may legitimately be both selected and foreground
        // rehydrated in one frame, and that overlap is not an error.
        if self.foreground_item_ids.len() > CONTEXT_CONSUMPTION_ACK_ITEM_CAP {
            return Err(AgentError::InvalidRequest(format!(
                "context consumption ack carries {} foreground ids, above the {} cap",
                self.foreground_item_ids.len(),
                CONTEXT_CONSUMPTION_ACK_ITEM_CAP
            )));
        }
        let mut foreground_seen = HashSet::with_capacity(self.foreground_item_ids.len());
        if self
            .foreground_item_ids
            .iter()
            .any(|id| !foreground_seen.insert(*id))
        {
            return Err(AgentError::InvalidRequest(
                "context consumption ack contains duplicate foreground identities".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScoreBreakdown {
    pub importance: f32,
    pub focus_match: f32,
    pub recency: f32,
    pub access: f32,
    pub scope_bonus: f32,
    pub retention_bonus: f32,
    /// Reward for an item whose entities are hot in the current working
    /// set (user message + recent structured resource touches).
    #[serde(default)]
    pub entity_affinity: f32,
    pub total: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ContextSelection {
    pub item_id: ContextItemId,
    pub score: f32,
    pub approx_tokens: usize,
    pub reason: String,
    #[serde(default)]
    pub breakdown: ScoreBreakdown,
    /// Structured kind of the selected item. Measurement only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ContextKind>,
    /// Producer / source stamp (`user`, `tool:fs.read`, …). Measurement only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// True when this id has a reactivation trace this engine segment.
    #[serde(default)]
    pub reactivated: bool,
}

/// Hard cap on materialization misses returned by one context preview.
/// The omitted counter preserves the fact that degradation exceeded the
/// sample without allowing a large catalog or hostile adapter to grow the
/// runtime event/prompt surface.
pub const CONTEXT_MATERIALIZATION_MISS_CAP: usize = 64;
/// Maximum visible chars in a materialization-miss identity. Longer stable
/// refs retain a readable prefix plus a SHA-256 suffix, so the event stays
/// small without making two long refs indistinguishable.
pub const CONTEXT_MATERIALIZATION_IDENTITY_CHARS: usize = 256;
/// Maximum visible chars in the bounded provenance field of a miss.
pub const CONTEXT_MATERIALIZATION_SOURCE_CHARS: usize = 128;

/// Stable, body-free identity of material that a context preview could not
/// supply. `item_ref` is the anchor ref, canonical context uri, or normalized
/// resource identity that requested the body; `item_id` is present when the
/// catalog resolved that ref before the failure occurred.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextMaterializationIdentity {
    pub item_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<ContextItemId>,
    /// Anchor field that supplied the requirement, or a bounded runtime
    /// source such as `retention:pinned` / `foreground_resources`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_field_id: String,
    /// Anchor revision that supplied the requirement. Zero means the source
    /// is not an anchor claim.
    #[serde(default)]
    pub anchor_revision: u64,
}

impl ContextMaterializationIdentity {
    pub fn new(
        item_ref: impl Into<String>,
        item_id: Option<ContextItemId>,
        source_field_id: impl Into<String>,
        anchor_revision: u64,
    ) -> Self {
        let item_ref = item_ref.into();
        let item_ref = if item_ref.trim().is_empty() {
            "context://unresolved-empty-ref".to_string()
        } else {
            bounded_stable_identity(&item_ref, CONTEXT_MATERIALIZATION_IDENTITY_CHARS)
        };
        Self {
            item_ref,
            item_id,
            source_field_id: bounded_stable_identity(
                &source_field_id.into(),
                CONTEXT_MATERIALIZATION_SOURCE_CHARS,
            ),
            anchor_revision,
        }
    }

    fn validate(&self) -> AgentResult<()> {
        let item_ref_chars = self.item_ref.chars().count();
        if self.item_ref.trim().is_empty()
            || item_ref_chars > CONTEXT_MATERIALIZATION_IDENTITY_CHARS
        {
            return Err(AgentError::InvalidRequest(format!(
                "context miss identity has {item_ref_chars} chars (allowed 1..={CONTEXT_MATERIALIZATION_IDENTITY_CHARS})"
            )));
        }
        let source_chars = self.source_field_id.chars().count();
        if source_chars > CONTEXT_MATERIALIZATION_SOURCE_CHARS {
            return Err(AgentError::InvalidRequest(format!(
                "context miss source has {source_chars} chars, above the {CONTEXT_MATERIALIZATION_SOURCE_CHARS} cap"
            )));
        }
        Ok(())
    }
}

fn bounded_stable_identity(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let digest = crate::ContentDigest::sha256_bytes(value.as_bytes()).to_string();
    let suffix = format!("#sha256:{digest}");
    let prefix_chars = max_chars.saturating_sub(suffix.chars().count());
    let mut bounded: String = value.chars().take(prefix_chars).collect();
    bounded.push_str(&suffix);
    bounded
}

/// Why a required or optional context body was unavailable to the final
/// materialized frame. This is a correctness classification, not a scoring
/// signal; changing it must never retune Context selection or GC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextMaterializationMissReason {
    /// No catalog/body owner matched the stable requirement identity, or a
    /// known store blob was absent.
    #[default]
    Missing,
    /// A blob existed but could not be decoded or did not match its catalog
    /// identity/checksum.
    Corrupt,
    /// The filesystem failed for a reason other than absence.
    IoFailed,
    /// The body was available but could not fit the bounded model frame or
    /// item-count cap (including Runtime's final rendered-input guard).
    BudgetExcluded,
    /// The target exists but its terminal/excluded lifecycle state forbids
    /// projection. Required claims never resurrect terminal information.
    PolicyExcluded,
    /// W1 (V2): the requirement identity matched nothing in the loaded
    /// indexes and the bounded cold-directory resolution left pending spill
    /// pages unexamined — absence is *not proven*. The target may still be
    /// pageable (by id, or after further hydration); this is a resumable
    /// coverage gap, never a statement that the body does not exist.
    UnreadColdPage,
}

/// One body-free materialization degradation row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextMaterializationMiss {
    pub identity: ContextMaterializationIdentity,
    pub reason: ContextMaterializationMissReason,
}

/// A bounded list of materialization misses plus a saturating count of
/// omitted observations.
/// Producers add through [`ContextMaterializationMisses::push`]; wire input
/// above the cap is rejected instead of silently allocating an unbounded
/// event payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ContextMaterializationMisses {
    entries: Vec<ContextMaterializationMiss>,
    omitted: u32,
}

impl ContextMaterializationMisses {
    pub fn push(&mut self, miss: ContextMaterializationMiss) {
        if self.entries.contains(&miss) {
            return;
        }
        if self.entries.len() < CONTEXT_MATERIALIZATION_MISS_CAP {
            self.entries.push(miss);
        } else {
            self.omitted = self.omitted.saturating_add(1);
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.omitted == 0
    }

    pub fn total(&self) -> u32 {
        (self.entries.len() as u32).saturating_add(self.omitted)
    }

    pub fn omitted(&self) -> u32 {
        self.omitted
    }

    pub fn iter(&self) -> std::slice::Iter<'_, ContextMaterializationMiss> {
        self.entries.iter()
    }

    pub fn as_slice(&self) -> &[ContextMaterializationMiss] {
        &self.entries
    }

    pub fn validate(&self) -> AgentResult<()> {
        if self.entries.len() > CONTEXT_MATERIALIZATION_MISS_CAP {
            return Err(AgentError::InvalidRequest(format!(
                "context materialization carries {} misses, above the {CONTEXT_MATERIALIZATION_MISS_CAP} cap",
                self.entries.len()
            )));
        }
        for miss in &self.entries {
            miss.identity.validate()?;
        }
        Ok(())
    }
}

impl<'a> IntoIterator for &'a ContextMaterializationMisses {
    type Item = &'a ContextMaterializationMiss;
    type IntoIter = std::slice::Iter<'a, ContextMaterializationMiss>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

impl<'de> Deserialize<'de> for ContextMaterializationMisses {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(default)]
            entries: Vec<ContextMaterializationMiss>,
            #[serde(default)]
            omitted: u32,
        }

        let wire = Wire::deserialize(deserializer)?;
        if wire.entries.len() > CONTEXT_MATERIALIZATION_MISS_CAP {
            return Err(serde::de::Error::custom(format!(
                "context materialization carries {} misses, above the {CONTEXT_MATERIALIZATION_MISS_CAP} cap",
                wire.entries.len()
            )));
        }
        let misses = Self {
            entries: wire.entries,
            omitted: wire.omitted,
        };
        misses.validate().map_err(serde::de::Error::custom)?;
        Ok(misses)
    }
}

/// A single observed lifecycle state transition produced by one maintenance pass.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextStateTransition {
    pub item_id: ContextItemId,
    pub kind: ContextKind,
    pub scope: ContextScope,
    pub from: AttentionState,
    pub to: AttentionState,
    pub turn: u64,
    pub reason: String,
}

/// Which lifecycle dimension a ledger row changed. The three orthogonal GC
/// dimensions (attention, semantic, residency) plus the GC pass itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleAxis {
    Attention,
    Semantic,
    Residency,
    Gc,
}

/// One row of the artifact-backed lifecycle ledger: a single item's
/// transition on one axis, with the cause and the clock it happened on.
/// Written into a bounded in-engine buffer and exported as a JSONL artifact
/// on demand (export is never on the context hot path). Every row answers
/// one of the acceptance questions: entered / selected / cooled-archived /
/// evicted-reactivated / consumed because of this, at turn N, triggered by X.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextLifecycleRecord {
    pub item_id: ContextItemId,
    /// Per-item revision: how many ledger rows this item has accumulated.
    pub revision: u64,
    pub axis: LifecycleAxis,
    /// State the item left ("" for the first row on an axis).
    pub from: String,
    /// State the item entered.
    pub to: String,
    /// Why (mirrors the transition/eviction reason).
    pub cause: String,
    /// What triggered the change: a maintenance trigger name, "gc",
    /// "scope_close", "directive" or "ingest".
    pub trigger: String,
    /// User turn the change happened in.
    pub turn: u64,
    /// Related item when the change references one (superseded-by,
    /// derived-from, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_id: Option<ContextItemId>,
    /// Event-sequence clock value at the change (orders the ledger).
    pub event_seq: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextDiagnostics {
    pub total_items: usize,
    pub active_items: usize,
    pub cooling_items: usize,
    pub archived_items: usize,
    /// Items whose semantic lifecycle ended (TTL/staleness): permanently
    /// dead, never resurrected by Context GC.
    #[serde(default)]
    pub tombstoned_items: usize,
    pub approx_active_tokens: usize,
    pub focus_generation: u64,
    /// Engine-owned focused task. Used for restore alignment. Production
    /// engines leave `MaterializedContext.focus` empty; this is the
    /// implementation-agnostic read of engine focus authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_task_id: Option<TaskId>,
    #[serde(default)]
    pub turn: u64,
    /// Monotonic event-sequence clock: advances on every state-changing
    /// engine operation (ingest/maintain/GC/ack/scope ops), never on
    /// materialize. TTL rules name their clock explicitly; this one orders
    /// events and measures event-distance, not age.
    #[serde(default)]
    pub event_seq: u64,
    #[serde(default)]
    pub tool_round: u64,
    #[serde(default)]
    pub open_scopes: usize,
    #[serde(default)]
    pub active_scopes: usize,
    #[serde(default)]
    pub suspended_scopes: usize,
    #[serde(default)]
    pub closed_scopes: usize,
    /// GC dimension: items currently in the model-visible heap.
    #[serde(default)]
    pub resident_items: usize,
    /// UTF-8 bytes of Resident heap bodies. Item counts hide large vs small
    /// entries; this is the boundedness axis prompt size cannot substitute.
    #[serde(default)]
    pub resident_bytes: usize,
    /// GC dimension: items sitting in the reversible eviction buffer.
    #[serde(default)]
    pub warm_items: usize,
    /// CTX-8 (R2-06): items in the externalize-retry list (store write
    /// failed / deferred). They own full in-memory bodies — the honest
    /// backpressure axis of a failing store, not derivable from
    /// `warm_items < cap`.
    #[serde(default)]
    pub pending_items: usize,
    /// CTX-8: UTF-8 bytes of the retry-list bodies (`pending_items`'s
    /// weight). Bounded by the engine's pending cap × max item chars.
    #[serde(default)]
    pub pending_bytes: u64,
    /// CTX-9: number of retired-scope fact notes currently retained (the
    /// bounded retirement ring). The scope tree itself stops growing with
    /// finished work; these notes are its explicit, bounded remainder.
    #[serde(default)]
    pub retired_scope_notes: usize,
    /// GC dimension: items externalized to the context store, still tracked
    /// in memory with a lightweight entry (`Cold`, content in the store).
    #[serde(default)]
    pub cold_items: usize,
    /// GC dimension: externalized entries that aged out of the working set;
    /// only the store retains them (`External`).
    #[serde(default)]
    pub external_items: usize,
    /// Cumulative evictions / reactivations / externalizations since the
    /// engine started, so a run's GC behavior is explainable without
    /// replaying every report.
    #[serde(default)]
    pub gc_evicted_total: u64,
    #[serde(default)]
    pub gc_reactivated_total: u64,
    #[serde(default)]
    pub gc_externalized_total: u64,
    #[serde(default)]
    pub gc_storage_deleted_total: u64,
    /// Cumulative graded retrieval stamps this run.
    /// Search-hit is the weakest; consumption ack the strongest. These
    /// count applied stamps, not descriptor rows returned.
    #[serde(default)]
    pub access_search_hits: u64,
    #[serde(default)]
    pub access_inspects: u64,
    #[serde(default)]
    pub access_fetches: u64,
    #[serde(default)]
    pub access_admits: u64,
    #[serde(default)]
    pub access_consumption_acks: u64,
    /// Foreground bodies consumed by successful model rounds (weak
    /// observational signal; never reinforces access or changes residency).
    #[serde(default)]
    pub foreground_consumed_acks: u64,
    /// Hot-reactivation utility: reactivated items later selected into a
    /// materialized frame. Measurement only; does not change GC policy.
    #[serde(default)]
    pub reactivation_selected: u64,
    #[serde(default)]
    pub reactivation_consumed: u64,
    #[serde(default)]
    pub reactivation_selected_tokens: u64,
    #[serde(default)]
    pub reactivation_consumed_tokens: u64,
    /// Engine-local reactivation *events* this segment (a later GC pass on
    /// the same id counts again). Zeroed on restore; eval sums `ContextGc`
    /// events for the run-global count.
    #[serde(default)]
    pub reactivation_events: u64,
    /// Distinct ids that entered a reactivation trace this engine segment.
    /// Zeroed on restore; eval unions `ContextGc` reactivation ids.
    #[serde(default)]
    pub unique_reactivated: u64,
    #[serde(default)]
    pub reactivated_tokens: u64,
    #[serde(default)]
    pub reactivation_tool_observation_selected: u64,
    #[serde(default)]
    pub reactivation_tool_observation_consumed: u64,
    #[serde(default)]
    pub reactivation_file_observation_selected: u64,
    #[serde(default)]
    pub reactivation_file_observation_consumed: u64,
    /// 有界压缩器（B 折叠 / C 派生）累计的 provider 输入 token。
    #[serde(default)]
    pub compaction_input_tokens: u64,
    /// 有界压缩器累计的 provider 输出 token。
    #[serde(default)]
    pub compaction_output_tokens: u64,
    /// Cumulative `fs.read` classifications this engine segment.
    /// `warm` + `stored` approximate GC-caused rereads; `previously-selected`
    /// is body-in-last-prompt only (not descriptorized `path@rev`).
    #[serde(default)]
    pub reread_previously_selected: u64,
    #[serde(default)]
    pub reread_selected_descriptor: u64,
    #[serde(default)]
    pub reread_external_descriptor: u64,
    #[serde(default)]
    pub reread_resident_unselected: u64,
    #[serde(default)]
    pub reread_warm: u64,
    #[serde(default)]
    pub reread_stored: u64,
    #[serde(default)]
    pub reread_first_read: u64,
}

/// One structured entry of the materialized working set. The engine returns
/// content, never rendered prompt text; the runtime's prompt assembler
/// decides how the entry is presented to the model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterializedItem {
    pub item_id: ContextItemId,
    pub kind: ContextKind,
    pub scope: ContextScope,
    pub attention: AttentionState,
    #[serde(default)]
    pub semantic: SemanticState,
    /// Retention is exposed so the runtime's final budget guard can keep
    /// pinned items while trimming the context frame, and so the model can
    /// see which entries are durable.
    #[serde(default = "default_retention")]
    pub retention: ContextRetention,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// 选中条目若是文件正文观察，装配器用它标路径，不从 content 猜。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    /// Stamped content revision for `file_path`. Prompt identity is
    /// `path@revision`; the assembler must not parse it out of `content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_revision: Option<String>,
    /// Inclusive 1-indexed `fs.read` window of this historical body, when
    /// known (mirrors `ContextItem`). The runtime's own body-dedup rule
    /// (R09) needs the interval, not just the identity: an item that read
    /// L1–100 must not be marked "already visible" because the request
    /// carried L101–200 of the same revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_start_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_end_line: Option<u32>,
    /// True when the body was clipped to a token budget: it is a partial
    /// projection and must never stand in for the full revision in
    /// required-body claims, consumption ledgers, or reread attribution.
    #[serde(default)]
    pub partial_body: bool,
}

/// Missing `retention` on old wire/checkpoint data means a normal working
/// item, not a pinned one.
fn default_retention() -> ContextRetention {
    ContextRetention::Working
}

/// The structured result of one `ContextEngine::materialize` call: the
/// selected historical working set, the lightweight external context map
/// (externalized items visible only by `ContextRef`) and the
/// selections/diagnostics. Prompt rendering is the runtime assembler's job.
/// `focus` / `task` remain on the wire for older snapshots but engines must
/// leave them empty — CURRENT FOCUS and TaskAnchor are runtime-owned.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MaterializedContext {
    /// Opaque identity of this preview. It is echoed by
    /// `ContextConsumptionAck` only after the final provider request succeeds.
    #[serde(default)]
    pub materialization_id: u64,
    /// Engine-internal snapshot leftover. PromptAssembler must not read this;
    /// production engines leave it empty.
    pub focus: Option<FocusState>,
    /// Engine-internal snapshot leftover. PromptAssembler must not read this;
    /// production engines leave it empty.
    #[serde(default)]
    pub task: Option<TaskAnchorView>,
    pub items: Vec<MaterializedItem>,
    /// The lightweight context map: externalized items the model can only
    /// see as references (`context://...`), never as full content. The
    /// view is bounded by [`CONTEXT_MAP_VIEW_CAP`].
    #[serde(default)]
    pub external: ContextMapView,
    pub selected: Vec<ContextSelection>,
    pub approx_tokens: usize,
    pub diagnostics: ContextDiagnostics,
    /// Transient CURRENT FOREGROUND EVIDENCE bodies. Not a residency
    /// change: Warm stays Warm, Stored is not Admitted, and consumption
    /// ack must not stamp these ids.
    #[serde(default)]
    pub foreground: Vec<MaterializedItem>,
    /// Exact full-body ids that the engine classified as mandatory in this
    /// preview (Pinned retention or PromptRequired anchor roots). Runtime's
    /// final rendered-input guard uses this bounded set so it can report a
    /// hard miss if it must remove one after engine packing.
    #[serde(default)]
    pub required_item_ids: Vec<ContextItemId>,
    /// Hard misses: the current task required these bodies in the model
    /// frame. Runtime completion readiness must treat a non-empty value as a
    /// semantic blocker for model-proposed completion.
    #[serde(default)]
    pub required_misses: ContextMaterializationMisses,
    /// Best-effort/foreground misses. They are published for observability
    /// but never block completion.
    #[serde(default)]
    pub optional_misses: ContextMaterializationMisses,
}

impl MaterializedContext {
    /// Validate the bounded requirement/degradation surface at the Runtime
    /// trust boundary. In-process and test engines do not pass through serde,
    /// so Runtime must call this before cloning rows into durable events.
    pub fn validate_requirement_status(&self) -> AgentResult<()> {
        if self.required_item_ids.len() > CONTEXT_CONSUMPTION_ACK_ITEM_CAP {
            return Err(AgentError::InvalidRequest(format!(
                "context materialization carries {} required item ids, above the {} cap",
                self.required_item_ids.len(),
                CONTEXT_CONSUMPTION_ACK_ITEM_CAP
            )));
        }
        let mut seen = HashSet::with_capacity(self.required_item_ids.len());
        if self.required_item_ids.iter().any(|id| !seen.insert(*id)) {
            return Err(AgentError::InvalidRequest(
                "context materialization contains duplicate required item ids".into(),
            ));
        }
        self.required_misses.validate()?;
        self.optional_misses.validate()?;
        Ok(())
    }

    /// Validate a reply without an originating query, using the legacy
    /// foreground envelope. Request-aware consumers use
    /// [`Self::validate_materialization_for_budget`] before publication.
    pub fn validate_materialization(&self) -> AgentResult<()> {
        self.validate_materialization_for_budget(MAX_FOREGROUND_TOKENS)
    }

    /// Validate against the budget actually offered by the caller. Small
    /// requests still accept the legacy bounded preview: the final packer
    /// can evict optional evidence returned by older adapters. This bound
    /// validates a preview and never increases the provider send window.
    pub fn validate_materialization_for_budget(&self, foreground_budget: usize) -> AgentResult<()> {
        self.validate_requirement_status()?;
        if self.items.len() > CONTEXT_CONSUMPTION_ACK_ITEM_CAP {
            return Err(AgentError::InvalidRequest(format!(
                "context materialization carries {} items, above the {} cap",
                self.items.len(),
                CONTEXT_CONSUMPTION_ACK_ITEM_CAP
            )));
        }
        if self.selected.len() > CONTEXT_CONSUMPTION_ACK_ITEM_CAP {
            return Err(AgentError::InvalidRequest(format!(
                "context materialization selects {} items, above the {} cap",
                self.selected.len(),
                CONTEXT_CONSUMPTION_ACK_ITEM_CAP
            )));
        }
        if self.foreground.len() > CONTEXT_CONSUMPTION_ACK_ITEM_CAP {
            return Err(AgentError::InvalidRequest(format!(
                "context materialization carries {} foreground items, above the {} cap",
                self.foreground.len(),
                CONTEXT_CONSUMPTION_ACK_ITEM_CAP
            )));
        }
        if self.external.len() > CONTEXT_MAP_VIEW_CAP {
            return Err(AgentError::InvalidRequest(format!(
                "context materialization carries {} external refs, above the {} cap",
                self.external.len(),
                CONTEXT_MAP_VIEW_CAP
            )));
        }

        let mut item_ids = HashSet::with_capacity(self.items.len());
        for item in &self.items {
            if !item_ids.insert(item.item_id) {
                return Err(AgentError::InvalidRequest(format!(
                    "context materialization contains duplicate item id {}",
                    item.item_id
                )));
            }
        }
        let mut selected_ids = HashSet::with_capacity(self.selected.len());
        for selection in &self.selected {
            if !selected_ids.insert(selection.item_id) {
                return Err(AgentError::InvalidRequest(format!(
                    "context materialization selects duplicate item id {}",
                    selection.item_id
                )));
            }
            if !selection.score.is_finite() {
                return Err(AgentError::InvalidRequest(format!(
                    "context selection for {} carries a non-finite score",
                    selection.item_id
                )));
            }
            if selection.reason.len() > CONTEXT_SELECTION_REASON_CHARS {
                return Err(AgentError::InvalidRequest(format!(
                    "context selection reason for {} exceeds {} chars",
                    selection.item_id, CONTEXT_SELECTION_REASON_CHARS
                )));
            }
            let owned = self
                .items
                .iter()
                .find(|item| item.item_id == selection.item_id);
            match owned {
                Some(item) => {
                    if !item.semantic.is_live() {
                        return Err(AgentError::InvalidRequest(format!(
                            "context selection {} references a semantically dead item",
                            selection.item_id
                        )));
                    }
                }
                None => {
                    return Err(AgentError::InvalidRequest(format!(
                        "context selection {} is not owned by the materialized items",
                        selection.item_id
                    )));
                }
            }
        }

        let mut foreground_ids = HashSet::with_capacity(self.foreground.len());
        let mut foreground_tokens: usize = 0;
        for item in &self.foreground {
            if !foreground_ids.insert(item.item_id) {
                return Err(AgentError::InvalidRequest(format!(
                    "context materialization carries duplicate foreground id {}",
                    item.item_id
                )));
            }
            if !item.semantic.is_live() {
                return Err(AgentError::InvalidRequest(format!(
                    "foreground item {} is not semantically live",
                    item.item_id
                )));
            }
            foreground_tokens =
                foreground_tokens.saturating_add(crate::tokens::approx_tokens(&item.content));
        }
        let envelope = foreground_budget.max(MAX_FOREGROUND_TOKENS);
        if foreground_tokens > envelope {
            return Err(AgentError::InvalidRequest(format!(
                "context materialization foreground bodies cost ~{foreground_tokens} tokens, above the {envelope} cap"
            )));
        }

        // Every required identity must actually be present in the final
        // frame; a required body that could not fit is reported as a miss,
        // never silently dropped from both the id list and the body list.
        for id in &self.required_item_ids {
            let present = self.items.iter().any(|item| item.item_id == *id)
                || self.foreground.iter().any(|item| item.item_id == *id);
            if !present {
                return Err(AgentError::InvalidRequest(format!(
                    "required item {} is missing from the final materialized frame",
                    id
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextMaintenanceReport {
    pub promoted: usize,
    pub cooled: usize,
    pub archived: usize,
    /// Items whose semantic lifecycle ended this pass (TTL/staleness).
    #[serde(default)]
    pub tombstoned: usize,
    #[serde(default)]
    pub turn: u64,
    /// Explainable state transitions, capped to a bounded row budget: a
    /// pass that changes more rows reports the authoritative aggregate
    /// counters above and the number of omitted rows here.
    #[serde(default)]
    pub transitions: Vec<ContextStateTransition>,
    /// Rows omitted from [`Self::transitions`] because the pass exceeded
    /// the bounded report budget.
    #[serde(default)]
    pub transitions_truncated: usize,
    pub diagnostics: ContextDiagnostics,
    /// 本轮维护里压缩器花费的 provider 输入 token（脚本化实现为 0）。
    #[serde(default)]
    pub compaction_input_tokens: u64,
    /// 本轮维护里压缩器花费的 provider 输出 token。
    #[serde(default)]
    pub compaction_output_tokens: u64,
    /// Explicit compaction passes drained this maintain (ingest-time episode
    /// rotation plus in-pass folds). Eval sums [`crate::RuntimeEvent::ContextCompacted`].
    #[serde(default)]
    pub compactions: Vec<ContextCompaction>,
    /// Rows omitted from [`Self::compactions`] past the bounded budget.
    #[serde(default)]
    pub compactions_truncated: usize,
    /// Records still awaiting a fold when this maintain stopped — the pass
    /// budget was exhausted (or the fold was not possible this pass) while
    /// the working set still exceeds its threshold. Zero means the pass
    /// consumed every fold candidate it could form. Deferral is visible
    /// state, not a silent shortfall: the next maintain continues.
    #[serde(default)]
    pub deferred_folds: usize,
    /// COST-4: true when THIS pass stopped because the configured
    /// cumulative compactor token budget ran out (the opt-in
    /// `max_compactor_tokens_per_maintain`). The remaining folds are
    /// deferred, never silently dropped; default false keeps legacy rows
    /// and unlimited budgets indistinguishable from "consumed everything".
    #[serde(default)]
    pub compaction_budget_exhausted: bool,
    /// Sources for which Dynamic withheld optional episode distillation since
    /// the previous maintenance report. Raw sources retain their normal
    /// lifecycle; this does not queue an automatic retry or claim coverage.
    #[serde(default, skip_serializing_if = "episode_count_is_zero")]
    pub episode_distill_deferred_sources: usize,
    /// Dynamic call/token admission was exhausted (including uncertain usage
    /// under a finite token ceiling). Separate from Rolling's fold accounting.
    #[serde(default, skip_serializing_if = "episode_flag_is_false")]
    pub episode_distill_budget_exhausted: bool,
}

fn episode_count_is_zero(value: &usize) -> bool {
    *value == 0
}
fn episode_flag_is_false(value: &bool) -> bool {
    !*value
}

/// Why a bounded compaction pass ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionReason {
    EpisodeRotation,
    TaskCompleted,
    RollingFold,
}

/// One bounded compaction pass. Token fields are the compressor call itself.
/// `usage_identity` carries the call's evidence class (CORE-4): observed =
/// provider-reported or no model call (zero is a fact); estimated = runtime
/// approximation; unknown = the call failed and its cost is unknowable.
/// Legacy rows default to unknown. Sums over mixed rows must keep the
/// classes apart; `unknown` is never counted as consumed zeros.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCompaction {
    pub reason: CompactionReason,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub source_items: usize,
    #[serde(default = "crate::event::unknown_usage_identity")]
    pub usage_identity: UsageIdentity,
    /// COST-2 (E05.4)/COST-7 (R2-11): the compressor call's cache-read
    /// counter. `None` (also the legacy default) when the provider did not
    /// report one — a missing report is never an observed zero; COST-2-era
    /// rows that flattened an unreported counter to 0 keep their historical
    /// `Some(0)` bytes on decode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    /// COST-7 (R2-11): the compressor call's explicit cache-write and
    /// cache-miss counters — same rule, unreported stays off the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_miss_input_tokens: Option<u64>,
    /// COST-2 (E05.4): the transport's attempt/retry accounting for the
    /// compressor call. Legacy rows default to 0 (unknown, not "one").
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub retries: u32,
}

/// One reversible eviction produced by a full GC pass: the item left the
/// model-visible heap for the bounded eviction buffer, with the reason.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextEviction {
    pub item_id: ContextItemId,
    pub kind: ContextKind,
    pub scope: ContextScope,
    /// How many GC passes the item survived without being a root.
    pub generation: u32,
    pub evicted_at_tick: u64,
    /// Why this item was evicted (not reachable from roots, semantically
    /// dropped, stale, ...) — every eviction must be explainable.
    pub reason: String,
}

/// One reactivation produced by a full GC pass: an evicted item became
/// relevant again (hot entities, focus match, pin, task) and re-entered the
/// heap, with the reason.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextReactivation {
    pub item_id: ContextItemId,
    pub kind: ContextKind,
    pub scope: ContextScope,
    pub reactivated_at_tick: u64,
    /// Why this item came back — every reactivation must be explainable.
    pub reason: String,
}

/// The result of one full `ContextEngine::gc` pass: mark roots, sweep
/// unmarked items into the reversible eviction buffer, reactivate items
/// that became relevant again. Context GC never deletes information: buffer
/// overflow *externalizes* items to the context store (`Cold`), and only
/// the separate, conservative Storage GC may delete store files.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextGcReport {
    /// Items marked as roots this pass (pins, active scopes, hot entities,
    /// reachable dependencies).
    pub marked_roots: usize,
    /// Items left in the model-visible heap after the pass.
    pub resident: usize,
    /// Items moved to the reversible eviction buffer this pass.
    pub evicted: usize,
    /// Items moved back from the buffer into the heap this pass.
    pub reactivated: usize,
    /// Items moved from the buffer to the external context store this pass
    /// (buffer overflow). Their content is not deleted — it lives on under
    /// a `ContextRef`, visible through the lightweight context map.
    #[serde(default)]
    pub externalized: usize,
    /// Item ids externalized this pass. Bounded by `externalized`; used by
    /// Found-after-forgotten accounting. Empty on pre-field reports.
    #[serde(default)]
    pub externalized_ids: Vec<ContextItemId>,
    /// Warm -> Cold aging in the other direction: externalized entries that
    /// became `External` this pass (only the store retains them).
    #[serde(default)]
    pub aged_external: usize,
    /// Resident items this pass kept in the heap by an anchor root claim
    /// (the working set slice the active task's TaskAnchor protects).
    #[serde(default)]
    pub anchor_roots_protected: usize,
    /// Bounded per-claim explanations for those protections
    /// (`anchor_revision + source_field + RootReason`).
    #[serde(default)]
    pub anchor_root_protections: Vec<AnchorRootProtection>,
    /// CTX-5 (R2-03): residency-strength claims (`ResidentRequired` /
    /// `PromptRequired`) of the current projection that matched **no live
    /// item in any body location** this pass. Bounded by
    /// `MAX_ANCHOR_ROOT_CLAIMS`: every unsatisfied holding obligation is
    /// explicitly reported, never silently dropped. Empty on pre-field
    /// reports.
    #[serde(default)]
    pub anchor_root_misses: Vec<AnchorRootProtection>,
    /// CTX-8 (R2-06): overflow items left in the eviction buffer this pass
    /// because the retry list was at its item cap. They stay owned (never
    /// dropped); the count is the honest size of the store outage's debt.
    #[serde(default)]
    pub externalize_deferred: u64,
    /// CTX-8: true when this pass hit the retry-list cap and deferred
    /// overflow — the typed backpressure signal a runtime consumes to stop
    /// feeding the engine before memory grows without bound.
    #[serde(default)]
    pub externalize_backpressure: bool,
    /// S3: true when this pass ended with the resident external-metadata
    /// directory still over the hot cap because no demotable entry remained
    /// (pinned or card-less). Owners are never dropped to enforce the cap,
    /// so this is the honest "hot residency over budget, nothing safe to
    /// demote" backpressure fact — not a silent success.
    #[serde(default)]
    pub hot_metadata_backpressure: bool,
    /// CTX-8: store writes and recall reads that failed this pass. A failed
    /// write keeps its item owned in the retry list; a failed read leaves
    /// its entry in the map. Neither is silently swallowed any more.
    #[serde(default)]
    pub store_io_failures: u64,
    /// CTX-9 (R2-07): closed, fully unreferenced scope nodes retired this
    /// pass — their historical metadata left the tree, memory and
    /// checkpoint; a bounded fact note (id/kind/task/completion) remains.
    #[serde(default)]
    pub scopes_retired: u64,
    /// W1 (V1): true when this pass deferred scope retirement because the
    /// pending cold directory could not be examined whole (budget, deadline
    /// or transiently unreadable rows) — closed scope nodes stay in the
    /// tree until a later pass proves no unread card references them. An
    /// honest, typed deferral; never a silent skip, and never a license to
    /// retire a scope an unread page may still reference.
    #[serde(default)]
    pub scope_retirement_deferred: bool,
    #[serde(default)]
    pub evictions: Vec<ContextEviction>,
    /// Rows omitted from [`Self::evictions`] because the pass exceeded the
    /// bounded report budget; [`Self::evicted`] remains the authoritative
    /// total.
    #[serde(default)]
    pub evictions_truncated: usize,
    #[serde(default)]
    pub reactivations: Vec<ContextReactivation>,
    /// Store blob deletions that failed after a successful recall commit
    /// (real filesystem errors). The recalled content is resident, so this
    /// never loses information — the leftover blob is re-owned or deleted
    /// by the next startup reconcile.
    #[serde(default)]
    pub store_blob_delete_errors: usize,
    /// Bytes written to the external context store this pass (full
    /// externalization bodies). Store I/O accounting for the baseline report.
    #[serde(default)]
    pub store_write_bytes: u64,
    /// Bytes read back from the external context store this pass (recall
    /// bodies).
    #[serde(default)]
    pub store_read_bytes: u64,
    /// Items recalled from the external context store this pass
    /// (full-body reads).
    #[serde(default)]
    pub store_recalled_items: u64,
    pub diagnostics: ContextDiagnostics,
}

/// A reference to an externalized item in the context store. The model only
/// ever sees these lightweight references for `Cold`/`External` items, never
/// their full content — reading an externalized item back is a deliberate
/// operation (e.g. a future context tool), not a passive materialization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextRef {
    /// Stable, addressable uri, e.g. `context://run/<item-id>`.
    pub uri: String,
    pub item_id: ContextItemId,
    pub kind: ContextKind,
    pub scope: ContextScope,
    /// Bounded summary (content truncated at externalization time).
    pub summary: String,
    pub created_tick: u64,
}

/// One entry of the external context map: a lightweight record of an item
/// whose content lives in the context store. `Cold` entries can still be
/// recalled by hot-entity matches (the store is read back); `External`
/// entries only exist as references until a future context tool pulls them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalizedContext {
    pub item_id: ContextItemId,
    /// Task the item belonged to when it was externalized, kept so
    /// deterministic retrieval can filter by task without reading the file.
    #[serde(default)]
    pub task_id: Option<TaskId>,
    /// Scope the item belonged to when it was externalized. Kept so a
    /// scope close can re-stamp the membership of external entries exactly
    /// like resident and warm bodies — the scope-close promotion must not
    /// lose items whose content already left the engine. `None` for
    /// entries externalized before the stamp existed (or by runtimes that
    /// do not use scopes); task closes fall back to `task_id`.
    #[serde(default)]
    pub scope_id: Option<ScopeId>,
    pub kind: ContextKind,
    pub scope: ContextScope,
    pub retention: ContextRetention,
    pub attention: AttentionState,
    pub semantic: SemanticState,
    pub context_ref: ContextRef,
    pub externalized_at_tick: u64,
    pub last_access_tick: u64,
    pub residency: ContextResidency,
    /// Entity signature captured at externalize time. Recall filters on this
    /// in memory first, so a Cold-recall pass reads only the store files
    /// whose entities actually match — not every externalized entry.
    #[serde(default)]
    pub entities: Vec<String>,
    /// Tags captured at externalize time, so the materialized external view
    /// and future context retrieval can rank by open-loop/decision labels
    /// without reading the store file.
    #[serde(default)]
    pub tags: Vec<Label>,
    /// Dependency edges captured at externalize time, so the Storage GC can
    /// run a reachability closure over resident *and* external entries
    /// instead of checking only single incoming edges from the heap.
    #[serde(default)]
    pub dependencies: Vec<DependencyEdge>,
    /// Model/operator-directed protection captured at externalize time.
    /// A protected item is normally a GC root and never leaves the heap, so
    /// these are almost always the default; they exist so stored metadata
    /// can *represent* every directive field (a protection survives a
    /// buffer-overflow externalize of a hint that arrived just before the
    /// pass, and a completed task clears them in every body location).
    #[serde(default)]
    pub keep_alive: bool,
    #[serde(default)]
    pub lease_until_turn: Option<u64>,
    /// The `State::gc_epoch` at which this entry was last accessed. Aging
    /// Cold -> External compares *generations* (only full GC increments the
    /// epoch), never ticks — ingest/maintain/materialize also advance the
    /// tick counter and would make a pass-based TTL meaningless. `None` for
    /// entries restored from pre-epoch checkpoints: they are treated as
    /// accessed at the current epoch instead of aging out instantly.
    #[serde(default)]
    pub last_access_gc_epoch: Option<u64>,
    /// Checksum of the stored blob this entry owns, captured at write time.
    /// Fetch/materialization and reconcile verify it. New SHA-256 values
    /// select immutable body versions; legacy FNV values retain the legacy
    /// locator and verifier. `None` predates checksums and still requires
    /// parsing + id validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_checksum: Option<String>,
    /// Source authority captured at externalize time: which producer
    /// (user/tool/model/artifact) the item originally came from. Kept on
    /// the entry so `inspect` and the future fetch/admit authority checks
    /// can see where an externalized item came from without reading the
    /// store file. `None` for entries externalized before the field
    /// existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The trusted verification recipe association captured at externalize
    /// time (see [`ContextItem::verify_recipe`]). Kept on the entry so an
    /// externalized error can still be finalized only by a later success
    /// of its own recipe (M17-B3/F08). `None` for entries externalized
    /// before the field existed.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::execution_facts::deserialize_verification_probe"
    )]
    pub verify_recipe: Option<crate::VerificationProbe>,
    /// 外部化时的打分权重（importance/relevance），随条目保留：inspect
    /// 能如实反映外部条目的候选价值，而不是固定 0.0。这是 ContextCatalog
    /// 统一权威元数据的前置——外部化不得把权威降级。
    #[serde(default)]
    pub importance: f32,
    #[serde(default)]
    pub relevance: f32,
    /// 真实创建时钟，随条目保留。inspect 排序据此用真实创建时间，
    /// 不再以 `externalized_at_tick` 近似。
    #[serde(default)]
    pub created_tick: u64,
    #[serde(default)]
    pub created_turn: u64,
    #[serde(default)]
    pub last_access_turn: u64,
    #[serde(default)]
    pub last_selected_turn: u64,
    #[serde(default)]
    pub access_count: u32,
    /// 最近一次刷新访问时钟的信号等级。弱信号不得覆盖强信号；旧
    /// checkpoint 缺省为 `None`。
    #[serde(default)]
    pub last_access_signal: AccessSignal,
    /// 自上次更强信号以来，search 已刷新 Cold 老化锚点的次数。饱和后
    /// search 只能动 ranking 时钟，不能再推迟 Cold -> External。
    #[serde(default)]
    pub search_reinforce_count: u32,
    /// 外部化时的 GC 世代，随条目保留（recall 后从原世代继续，而非清零）。
    #[serde(default)]
    pub gc_generation: u32,
    /// 进入 warm 缓冲的 tick，随条目保留。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evicted_at_tick: Option<u64>,
    /// 外部化时的文件身份，inspect/search 不必读 store body。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_revision: Option<String>,
    /// Inclusive 1-indexed `fs.read` window, when known. Old store maps omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_start_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_end_line: Option<u32>,
}

/// Cap on the external refs surfaced in one materialized context. The
/// prompt renders refs only, so the bound is about prompt cost: the model
/// should see a handful of pullable refs, not the whole external history.
pub const CONTEXT_MAP_VIEW_CAP: usize = 32;

/// Default task policy, shared by live Runtime and replay. It describes
/// outcomes and authority without prescribing a domain or a fixed workflow.
pub const DEFAULT_AGENT_SYSTEM_PROMPT: &str = include_str!("default-agent-policy.md");

/// Source-compatible name retained for callers of the former domain-specific
/// policy. Both names resolve to the same general task contract.
pub const DEFAULT_CODING_AGENT_SYSTEM_PROMPT: &str = DEFAULT_AGENT_SYSTEM_PROMPT;

/// The bounded, model-facing view of the external context map. The engine
/// selects at most [`CONTEXT_MAP_VIEW_CAP`] refs per materialization; the
/// type enforces that bound, so a producer that forgets the cap fails
/// loudly at the type boundary instead of silently growing the prompt.
/// Newtype-serializes transparently as the inner refs, so the wire shape
/// is unchanged from the raw `Vec`.
#[derive(Debug, Clone, Default)]
pub struct ContextMapView(Vec<ExternalizedContext>);

impl ContextMapView {
    /// Build a view from a bounded selection. Panics when `entries`
    /// exceeds [`CONTEXT_MAP_VIEW_CAP`]: the engine's selection policy is
    /// the only local producer and is itself bounded, so an over-cap input
    /// is an internal invariant violation, not a runtime condition.
    pub fn new(entries: Vec<ExternalizedContext>) -> Self {
        assert!(
            entries.len() <= CONTEXT_MAP_VIEW_CAP,
            "external context map view of {} refs exceeds the cap of {CONTEXT_MAP_VIEW_CAP}",
            entries.len()
        );
        Self(entries)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, ExternalizedContext> {
        self.0.iter()
    }

    pub fn as_slice(&self) -> &[ExternalizedContext] {
        &self.0
    }
}

impl std::ops::Deref for ContextMapView {
    type Target = [ExternalizedContext];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<'a> IntoIterator for &'a ContextMapView {
    type Item = &'a ExternalizedContext;
    type IntoIter = std::slice::Iter<'a, ExternalizedContext>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl Serialize for ContextMapView {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ContextMapView {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let entries = Vec::<ExternalizedContext>::deserialize(deserializer)?;
        if entries.len() > CONTEXT_MAP_VIEW_CAP {
            return Err(serde::de::Error::custom(format!(
                "external context map view of {} refs exceeds the cap of {CONTEXT_MAP_VIEW_CAP}",
                entries.len()
            )));
        }
        Ok(Self(entries))
    }
}

/// Deterministic search over the catalog — no vectors.
/// Implemented dimensions: identity substring search over entity/label/path;
/// exact-token search over summaries and semantic context bodies; direct
/// resolution of a full context ref; and
/// residual verification for short/CJK queries whose word boundaries the index
/// cannot represent (short ASCII runs stay exact; CJK runs use substring).
/// Kind/scope/task/label filters and recency-aware ranking
/// are supported. Raw Tool/File observation bodies are intentionally Fetch-only.
/// Hits may be Resident, Warm, Cold, or External. Candidate generation uses
/// the engine's `ContextCatalog` indexes (not a full-history scan) when a
/// filter or an entity/label key can bound the set.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextSearchQuery {
    /// Free-text query matched case-insensitively. Entity/label/path identity
    /// supports substring lookup. Summaries and semantic bodies require every
    /// exact word token; a full context ref resolves directly. Short fragments
    /// and CJK text use an explicit bounded residual because the word-token
    /// index cannot soundly bound them: short ASCII runs remain exact tokens,
    /// while CJK runs use substring verification. Tool/File observation bodies are excluded; their
    /// path/revision identity remains searchable and Fetch recovers the body.
    pub query: String,
    /// Optional kind filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ContextKind>,
    /// Optional scope filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ContextScope>,
    /// Optional task filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    /// Optional label filter, matched case-insensitively against
    /// `ExternalizedContext::tags` (`Label::as_str`). This is a real
    /// catalog index dimension, not a residual scan predicate. Normalization
    /// applies the same character ceiling as the free-text query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Cap on returned refs. `0` means the engine default (16).
    pub limit: usize,
}

/// Store-body I/O spent on the most recent catalog search. Zeros mean the
/// catalog answered without a cold read. Observation only: it never changes
/// completeness, ranking, or residency.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSearchObservation {
    pub cold_reads: u32,
    pub cold_read_bytes: u64,
    pub cold_read_ms: u64,
}

/// Why one search's candidate coverage over the cold external tail stopped
/// short. `Complete` is the only value that means "every candidate region was
/// visible to this pass"; every other value means the hit list is a ranked
/// result over a *partial* view, never a claim about the whole catalog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextSearchCoverageStop {
    /// The whole external set was in memory for this pass.
    #[default]
    Complete,
    /// The operation's items budget or wall-clock deadline was spent between
    /// read batches. This is also the stop a paged engine reports when the
    /// search chain itself hit its covered-id ceiling: the chain closes with
    /// no continuation token and the caller restarts with a fresh search.
    Budget,
    /// A single cold read was cancelled at the deadline boundary; its page
    /// stays pending.
    Deadline,
    /// The resident-metadata cap (entries or estimated bytes) is reached.
    HotCap,
    /// Every remaining cold page hit a transient read failure this pass.
    Unreadable,
    /// W2 (V3): this boundary never observed a pass to describe — the
    /// caller asked for side-channel facts where none exist (no search has
    /// run, or a process-boundary peer did not negotiate the capability).
    /// Explicitly NOT a claim of completeness: an engine that can prove its
    /// whole catalog was visible self-certifies `Complete` instead.
    Unknown,
}

impl std::fmt::Display for ContextSearchCoverageStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Complete => "complete",
            Self::Budget => "budget",
            Self::Deadline => "deadline",
            Self::HotCap => "hot-cap",
            Self::Unreadable => "unreadable",
            Self::Unknown => "unknown",
        };
        f.write_str(name)
    }
}

/// S3: typed candidate-coverage facts for the most recent
/// [`ContextEngine::search_external`]. Distinct from "result capped at
/// limit": a cap means ranked Top-K truncation over the visible region,
/// while an incomplete coverage means some candidate pages were never
/// examined at all. `continuation` carries the opaque token the caller can
/// pass back (a repeated search with the same query plus that token) to
/// advance the cold-page window; it is bound to the query that produced it
/// and is only issued while pages remain unread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSearchCoverage {
    /// True only when no candidate region was left unexamined.
    pub complete: bool,
    /// Cold pages (pending spill rows) that were not readable in memory for
    /// this pass.
    pub unread_pages: usize,
    pub stop: ContextSearchCoverageStop,
    /// Opaque token for the next page, issued by the engine that served the
    /// search. `None` when the coverage is complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
}

impl ContextSearchCoverage {
    pub fn complete() -> Self {
        Self {
            complete: true,
            unread_pages: 0,
            stop: ContextSearchCoverageStop::Complete,
            continuation: None,
        }
    }
}

impl Default for ContextSearchCoverage {
    fn default() -> Self {
        Self::complete()
    }
}

/// W2 (V3): one catalog search pass's ATOMIC result — the hit list and the
/// facts describing exactly the pass that produced it, delivered together so
/// no caller has to read a mutable "last search" side channel afterwards
/// (across a process boundary that read races, loses or fabricates the
/// facts). `hits` and `coverage` always describe the same pass;
/// `coverage.continuation` is the opaque cursor identity (query- and
/// restore-generation-bound at the serving engine) for the next page, and
/// `observation` is the pass's store-body I/O.
///
/// Error semantics match the underlying search: an empty hit list over an
/// unread region still fails closed (an `Err`), so an `Ok` result with empty
/// `hits` means a proven zero-match over complete coverage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextSearchResult {
    pub hits: Vec<ExternalizedContext>,
    pub coverage: ContextSearchCoverage,
    /// Store-body I/O spent by this pass. Zeros mean the catalog answered
    /// without a cold read.
    #[serde(default)]
    pub observation: ContextSearchObservation,
}

impl ContextSearchQuery {
    pub fn new(query: impl Into<String>, limit: usize) -> Self {
        Self {
            query: query.into(),
            kind: None,
            scope: None,
            task_id: None,
            label: None,
            limit,
        }
    }

    /// Apply the authoritative execution bounds shared by Core, in-process
    /// engines and process adapters. `limit=0` remains the engine-default
    /// sentinel; every non-zero value is capped.
    pub fn normalized(mut self) -> Self {
        self.query = self
            .query
            .chars()
            .take(crate::CONTEXT_SEARCH_MAX_QUERY_CHARS)
            .collect();
        self.label = self.label.map(|label| {
            label
                .chars()
                .take(crate::CONTEXT_SEARCH_MAX_QUERY_CHARS)
                .collect()
        });
        self.limit = self.limit.min(crate::CONTEXT_SEARCH_MAX_LIMIT);
        self
    }
}

/// The result of one `ContextEngine::storage_gc` pass. Storage GC is the
/// only place information is permanently deleted, and it is deliberately
/// conservative: nothing is deleted while a resident/warm item still
/// depends on it, pinned/durable items are never touched, and only items
/// whose semantic lifecycle ended are candidates.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StorageGcReport {
    pub scanned: usize,
    pub deleted: usize,
    /// Entries kept this pass because an anchor root claim (`StorageRequired`)
    /// protects them — the active task's evidence must never be permanently
    /// deleted while the claim stands.
    #[serde(default)]
    pub anchor_roots_protected: usize,
    /// Bounded per-claim explanations for those storage protections.
    #[serde(default)]
    pub anchor_root_protections: Vec<AnchorRootProtection>,
    /// Store entries that could not be touched because the filesystem
    /// returned a real error (permission, disk). Those entries are *kept* —
    /// an IO failure must never be mistaken for "the file is already gone".
    #[serde(default)]
    pub io_errors: usize,
    /// Per-entry deletion/keep explanations, capped to a bounded row
    /// budget; [`Self::deleted`] and [`Self::io_errors`] remain the
    /// authoritative totals.
    #[serde(default)]
    pub reasons: Vec<String>,
    /// Rows omitted from [`Self::reasons`] past the bounded budget.
    #[serde(default)]
    pub reasons_truncated: usize,
}

/// The outcome of a store reconcile pass: the on-disk blob directory is
/// brought back in line with the external map, so every formal blob has
/// exactly one owner and every stored record has one readable blob.
/// Uncertain state is quarantined (moved aside, evidence preserved), never
/// silently ignored.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoreReconcileReport {
    /// Formal blobs (`<id>.json`) inspected.
    pub scanned: usize,
    /// Orphan blobs rebuilt into external-map entries (the file was valid
    /// and nothing else owned the id) — the conservative choice: context
    /// GC never purges, so a reachable file becomes a reference again.
    #[serde(default)]
    pub rebuilt: usize,
    /// Orphan blobs deleted because the same id was already live in the
    /// heap or warm buffer (the file was a stale duplicate of resident
    /// content).
    #[serde(default)]
    pub deleted_stale: usize,
    /// Unreadable / id-mismatched / checksum-mismatched blobs moved to the
    /// `quarantine/` subdirectory instead of being treated as deleted.
    #[serde(default)]
    pub quarantined: usize,
    /// Of the quarantined blobs, how many had a live external-map owner.
    /// Reconcile atomically retires those owner entries too, so the map
    /// never advertises a blob that no longer exists.
    #[serde(default)]
    pub owner_quarantined: usize,
    /// Abandoned temp files (`*.tmp` from an interrupted atomic write)
    /// removed.
    #[serde(default)]
    pub temp_cleaned: usize,
    /// CTX-9 残余：清理的孤儿外置元数据卡片（`cards/` 下的 `.card`
    /// 文件，其 id 既不在当前 external map 也不在任何保护根）——已删除
    /// 条目或元数据已更替的旧哈希卡片。
    #[serde(default)]
    pub external_cards_removed: usize,
    /// Real filesystem errors (permission, disk): the blob was left in
    /// place and surfaced, not guessed at.
    #[serde(default)]
    pub io_errors: usize,
    /// Per-blob outcomes, capped to a bounded row budget; the typed
    /// counters above remain the authoritative totals.
    #[serde(default)]
    pub reasons: Vec<String>,
    /// Rows omitted from [`Self::reasons`] past the bounded budget.
    #[serde(default)]
    pub reasons_truncated: usize,
}

/// A bounded, UI/replay-friendly projection of one context item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextItemSummary {
    pub id: ContextItemId,
    pub kind: ContextKind,
    pub scope: ContextScope,
    #[serde(default)]
    pub scope_id: Option<ScopeId>,
    pub attention: AttentionState,
    #[serde(default)]
    pub semantic: SemanticState,
    pub importance: f32,
    pub relevance: f32,
    pub created_tick: u64,
    pub created_turn: u64,
    pub last_access_turn: u64,
    /// Last user turn the item was selected into a materialized model
    /// surface (see `ContextItem::last_selected_turn`).
    #[serde(default)]
    pub last_selected_turn: u64,
    pub access_count: u32,
    /// Ids of prior items this item explicitly depends on (shared entities).
    #[serde(default)]
    pub dependencies: Vec<ContextItemId>,
    /// Model/operator-directed GC hint (see `ContextItem::keep_alive`).
    #[serde(default)]
    pub keep_alive: bool,
    /// Model/operator-directed lease (see `ContextItem::lease_until_turn`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_until_turn: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// PLATFORM-2: where the item's body lives right now — resident in the
    /// working set, warm in the reversible buffer, or cold/external in the
    /// store (a reader without a fetch sees the summary pointer only).
    /// Legacy summaries default to `Resident`.
    #[serde(default)]
    pub residency: ContextResidency,
    /// PLATFORM-2: the item's body was selected into the most recent
    /// materialized model surface of the current turn — "actually sent",
    /// not merely resident. Legacy summaries default to `false`.
    #[serde(default)]
    pub selected_current_turn: bool,
}

/// Storage supplied by a trusted composition root for immutable engine checkpoint bodies.
/// The engine owns the format, verifies content identity, and bounds every read.
/// Implementations publish the complete file durably before returning success.
pub trait ContextCheckpointBlobStore: Send + Sync {
    fn put(&self, digest: crate::ContentDigest, body: &[u8]) -> AgentResult<()>;
    fn get(&self, digest: crate::ContentDigest, size: usize) -> AgentResult<Vec<u8>>;
}

#[async_trait]
pub trait ContextEngine: Send + Sync {
    /// Runtime may drop UserMessage ingestion and restore its captured
    /// checkpoint before admitting the input. Release state guards on drop;
    /// a successful restore must fence any abandoned mutation, including
    /// remote work. If that cannot be established, restore must fail so
    /// Runtime can require recovery instead of acknowledging rollback.
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()>;

    /// Runtime may drop this future when cancelling maintenance. An engine
    /// must retain/restore any source records temporarily removed for an
    /// unfinished fold and release its state guards on drop. This does not
    /// roll back earlier ingress or already completed maintenance writes;
    /// Runtime owns the enclosing transaction and its recovery boundary.
    async fn maintain(
        &self,
        trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport>;

    /// Run a full GC pass: mark roots (pins, active scopes, hot entities,
    /// reachable dependencies), sweep unmarked items into the bounded
    /// reversible eviction buffer and reactivate items that became relevant
    /// again. The report explains every eviction and reactivation. The
    /// default implementation does nothing, so engines without a GC pass
    /// (baselines, adapters) keep working unchanged.
    async fn gc(&self) -> AgentResult<ContextGcReport> {
        Ok(ContextGcReport::default())
    }

    /// Materialize the working set for one model request: score, budget-pack
    /// and expand the selection, returning structured items. The runtime
    /// turns them into prompt text via its prompt assembler. Foreground
    /// bodies spend the same allocation after required evidence is reserved.
    async fn materialize(&self, query: ContextQuery) -> AgentResult<MaterializedContext>;

    /// Commit the exact subset of a materialization preview that a successful
    /// model operation consumed. Engines without reinforcement state may keep
    /// the validated default no-op; stateful engines must reject stale ids or
    /// ids that were not part of the referenced preview.
    async fn acknowledge_consumption(&self, ack: ContextConsumptionAck) -> AgentResult<()> {
        ack.validate()
    }

    /// Open a fresh scope under `parent` (or the current active scope when
    /// `parent` is `None`) and make it the active scope. The runtime drives
    /// tool scopes this way — a scope opens when its tool starts, not when
    /// the observation is later persisted. Items created while the scope is
    /// active carry its id.
    async fn open_scope(&self, kind: ScopeKind, parent: Option<ScopeId>) -> AgentResult<ScopeId>;

    /// Close a scope: mark it closed, promote its durable members to the
    /// nearest open ancestor, reactivate the parent, and record the
    /// transitions the close produced.
    async fn close_scope(&self, scope_id: ScopeId) -> AgentResult<Vec<ContextStateTransition>>;

    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics>;

    /// Where a workspace path currently lives, for `fs.read` attribution.
    /// Read-only. Default treats the path as a first read so engines without
    /// a catalog cannot pretend they measured GC-caused rereads.
    async fn fs_read_residency(&self, path: &str) -> AgentResult<FsRereadClass> {
        let _ = path;
        Ok(FsRereadClass::FirstRead)
    }

    /// Attribute this exact read, not any earlier window of the same path.
    /// Compatibility engines retain physical residency but cannot claim exact
    /// current-body visibility without implementing interval-aware attribution.
    async fn fs_read_residency_for(
        &self,
        path: &str,
        revision: Option<&str>,
        range: Option<(u32, u32)>,
    ) -> AgentResult<FsRereadClass> {
        let _ = (revision, range);
        Ok(match self.fs_read_residency(path).await? {
            FsRereadClass::PreviouslySelected => FsRereadClass::ResidentUnselected,
            other => other,
        })
    }

    /// Run the conservative Storage GC: permanently delete context-store
    /// entries whose semantic lifecycle ended and that nothing references
    /// anymore. This is the *only* place information is deleted — Context
    /// GC externalizes, it never purges. Default implementation does
    /// nothing, so engines without a store (baselines, adapters) keep
    /// working unchanged.
    async fn storage_gc(&self) -> AgentResult<StorageGcReport> {
        Ok(StorageGcReport::default())
    }

    /// W03: Storage GC under the same retained-root invariant reconcile
    /// already obeys: `Delete ∩ Reach_strong(CurrentRoots ∪
    /// RetainedCheckpointRoots) = ∅` holds at every physical deletion
    /// entry, not only at restore-time cleanup. `protected_recovery_roots`
    /// are the item ids retained checkpoints still reference;
    /// `roots_complete` is false when enumerating those checkpoints failed
    /// (list/read/decode) — an incomplete root set cannot prove there is
    /// no retained owner, so the pass must defer every deletion instead of
    /// wrapping a read failure into an empty set. Default runs the plain
    /// pass only when the root set is known complete and empty; otherwise
    /// it defers (engines that cannot honor protection must not delete).
    async fn storage_gc_protecting(
        &self,
        protected_recovery_roots: &[ContextItemId],
        roots_complete: bool,
    ) -> AgentResult<StorageGcReport> {
        #[allow(unused_variables)]
        if roots_complete && protected_recovery_roots.is_empty() {
            self.storage_gc().await
        } else {
            let mut report = StorageGcReport::default();
            report.reasons.push(
                "deletion deferred: retained-checkpoint recovery roots are incomplete or \
                 unprotected by this engine"
                    .into(),
            );
            Ok(report)
        }
    }

    /// Bring the store back in line with the external map after a crash or
    /// an interrupted IO phase: every formal blob gets exactly one owner
    /// (rebuilt entry or deleted as a stale duplicate of resident content),
    /// corrupt/id-mismatched blobs are quarantined, and abandoned temp
    /// files are removed. The composition root calls this at startup after
    /// restoring the checkpoint. Default implementation does nothing, so
    /// engines without a store keep working unchanged.
    async fn reconcile_store(&self) -> AgentResult<StoreReconcileReport> {
        Ok(StoreReconcileReport::default())
    }

    /// Reconcile the store while treating `protected` item ids as strong
    /// recovery roots that must never be deleted: blobs a still-retained,
    /// still-restorable checkpoint references survive even when the current
    /// view sees the same id as resident (a newer snapshot must not end the
    /// older checkpoint's restore promise). `roots_complete` is false when
    /// the retained-checkpoint enumeration failed or was truncated — an
    /// incomplete root set cannot prove there is no retained owner, so the
    /// stale-duplicate deletion branch defers instead of treating a read
    /// failure as "nothing is retained" (W03). Default forwards to
    /// [`Self::reconcile_store`] only when the root set is known complete
    /// and empty; otherwise it defers.
    #[allow(unused_variables)]
    async fn reconcile_store_protecting(
        &self,
        protected: &[ContextItemId],
        roots_complete: bool,
    ) -> AgentResult<StoreReconcileReport> {
        if roots_complete && protected.is_empty() {
            self.reconcile_store().await
        } else {
            let mut report = StoreReconcileReport::default();
            report.reasons.push(
                "deletion deferred: retained-checkpoint recovery roots are incomplete or \
                 unprotected by this engine"
                    .into(),
            );
            Ok(report)
        }
    }

    /// The item ids a stored context checkpoint references as external
    /// blobs — the strong recovery roots a later reconcile must not delete
    /// as long as the checkpoint is retained and allowed to restore. The
    /// runtime calls this for every retained checkpoint after a restore,
    /// unions the results, and passes them to
    /// [`Self::reconcile_store_protecting`]. Engines without a checkpoint
    /// byte format return an empty list. EXEC-9 (R3-01): the call is async
    /// and fallible so a process-boundary engine can parse with the real
    /// (versioned) implementation behind the wire — a parse/enumeration
    /// failure is an `Err`, which the runtime reports as an INCOMPLETE root
    /// set (physical deletion deferred) instead of an empty set that reads
    /// as "nothing retained".
    #[allow(unused_variables)]
    async fn checkpoint_recovery_item_ids(
        &self,
        checkpoint: &serde_json::Value,
    ) -> AgentResult<Vec<ContextItemId>> {
        Ok(Vec::new())
    }

    /// Bounded projection of live items, oldest first, capped at `limit`.
    async fn inspect(&self, limit: usize) -> AgentResult<Vec<ContextItemSummary>>;

    /// Deterministic catalog search: matches the query against entity
    /// signatures, semantic bodies, kind/scope/task/label filters and
    /// recency, capped at `query.limit`. Raw Tool/File bodies remain
    /// Fetch-only. Hits may be Resident, Warm, Cold, or External so a live
    /// catalog file is not an empty miss. Catalog residency is not the
    /// selected working set. The
    /// default implementation returns nothing, so engines without a catalog
    /// (baselines) keep working unchanged.
    async fn search_external(
        &self,
        query: ContextSearchQuery,
    ) -> AgentResult<Vec<ExternalizedContext>> {
        let _ = query;
        Ok(Vec::new())
    }

    /// Store-body I/O from the most recent `search_external` on this engine.
    /// Call immediately after that search. Engines that never cold-read keep
    /// the zero default.
    fn last_search_observation(&self) -> ContextSearchObservation {
        ContextSearchObservation::default()
    }

    /// S3: typed candidate coverage of the most recent `search_external` /
    /// `search_external_continuation` on this engine. Call immediately after
    /// that search; the facts describe exactly that pass. Engines that always
    /// see their whole catalog keep the complete default — an incomplete
    /// coverage must never be invented by a caller.
    fn last_search_coverage(&self) -> ContextSearchCoverage {
        ContextSearchCoverage::complete()
    }

    /// S3: the same bounded catalog search, resumed at the cold-page window a
    /// previous incomplete pass named with its coverage `continuation` token.
    /// The token is bound to the query that produced it: an engine may treat a
    /// stale, mismatched or unknown token as a fresh search rather than an
    /// error (rotation is reversible; the coverage facts stay authoritative).
    /// Default ignores the token and forwards to [`Self::search_external`] —
    /// correct for engines whose catalog is always fully in memory.
    async fn search_external_continuation(
        &self,
        query: ContextSearchQuery,
        continuation: &str,
    ) -> AgentResult<Vec<ExternalizedContext>> {
        let _ = continuation;
        self.search_external(query).await
    }

    /// W2 (V3): one search — fresh (`continuation` absent) or resumed at a
    /// previously issued token — returning the hits AND the coverage /
    /// observation facts of exactly that pass in one atomic value. This is
    /// the channel Core uses; the `last_search_coverage` /
    /// `search_external_continuation` side-channel pair remains for existing
    /// in-process callers but a process-boundary adapter must NOT satisfy
    /// this method by re-reading it — it forwards the serving engine's real
    /// answer, and reports `Unsupported` when its peer did not negotiate the
    /// capability rather than defaulting to `complete`.
    ///
    /// The default composes the legacy methods for engines whose side
    /// channel is trustworthy in-process (baselines self-certify `Complete`;
    /// paged in-process engines already maintain the channel).
    async fn search_external_report(
        &self,
        query: ContextSearchQuery,
        continuation: Option<&str>,
    ) -> AgentResult<ContextSearchResult> {
        let hits = match continuation {
            Some(token) => self.search_external_continuation(query, token).await?,
            None => self.search_external(query).await?,
        };
        Ok(ContextSearchResult {
            hits,
            coverage: self.last_search_coverage(),
            observation: self.last_search_observation(),
        })
    }

    /// One catalog entry's metadata by item id. Resident/Warm projections
    /// need no store read; stored entries use the map descriptor. Default
    /// returns nothing.
    async fn inspect_external(
        &self,
        item_id: ContextItemId,
    ) -> AgentResult<Option<ExternalizedContext>> {
        let _ = item_id;
        Ok(None)
    }

    /// Pull one catalog item's full content. Resident/Warm bodies come from
    /// the in-memory catalog; Cold/External bodies come from the store. The
    /// item stays at its current residency — this is a stamped read, not a
    /// reactivation. Catalog residency is not the selected working set.
    async fn fetch_external(&self, item_id: ContextItemId) -> AgentResult<Option<ContextItem>> {
        let _ = item_id;
        Ok(None)
    }

    /// Export the current runtime state (separate from the event journal).
    async fn checkpoint(&self) -> AgentResult<serde_json::Value>;

    /// Replace runtime state from a previously exported checkpoint.
    async fn restore(&self, data: serde_json::Value) -> AgentResult<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_search_normalization_preserves_default_and_caps_direct_calls() {
        let default = ContextSearchQuery::new("query", 0).normalized();
        assert_eq!(default.limit, 0);

        let mut input = ContextSearchQuery::new(
            "x".repeat(crate::CONTEXT_SEARCH_MAX_QUERY_CHARS + 10),
            usize::MAX,
        );
        input.label = Some("y".repeat(crate::CONTEXT_SEARCH_MAX_QUERY_CHARS + 10));
        let bounded = input.normalized();
        assert_eq!(
            bounded.query.chars().count(),
            crate::CONTEXT_SEARCH_MAX_QUERY_CHARS
        );
        assert_eq!(
            bounded.label.as_deref().unwrap().chars().count(),
            crate::CONTEXT_SEARCH_MAX_QUERY_CHARS
        );
        assert_eq!(bounded.limit, crate::CONTEXT_SEARCH_MAX_LIMIT);
    }

    #[test]
    fn anchor_root_strengths_are_independent_protections() {
        assert!(AnchorRootStrength::PromptRequired.requires_prompt());
        assert!(AnchorRootStrength::PromptRequired.requires_residency());
        assert!(!AnchorRootStrength::PromptRequired.requires_storage());

        assert!(!AnchorRootStrength::ResidentRequired.requires_prompt());
        assert!(AnchorRootStrength::ResidentRequired.requires_residency());
        assert!(!AnchorRootStrength::ResidentRequired.requires_storage());

        assert!(!AnchorRootStrength::StorageRequired.requires_prompt());
        assert!(!AnchorRootStrength::StorageRequired.requires_residency());
        assert!(AnchorRootStrength::StorageRequired.requires_storage());

        assert!(!AnchorRootStrength::Recallable.requires_prompt());
        assert!(!AnchorRootStrength::Recallable.requires_residency());
        assert!(!AnchorRootStrength::Recallable.requires_storage());
    }

    fn ref_entry() -> ExternalizedContext {
        ExternalizedContext {
            item_id: ContextItemId::new(),
            task_id: None,
            scope_id: None,
            kind: ContextKind::Note,
            scope: ContextScope::Task,
            retention: ContextRetention::Working,
            attention: AttentionState::Archived,
            semantic: SemanticState::Live,
            context_ref: ContextRef {
                uri: "context://run/x".into(),
                item_id: ContextItemId::new(),
                kind: ContextKind::Note,
                scope: ContextScope::Task,
                summary: "x".into(),
                created_tick: 0,
            },
            externalized_at_tick: 0,
            last_access_tick: 0,
            residency: ContextResidency::Cold,
            entities: Vec::new(),
            tags: Vec::new(),
            dependencies: Vec::new(),
            keep_alive: false,
            lease_until_turn: None,
            last_access_gc_epoch: Some(0),
            blob_checksum: None,
            source: None,
            verify_recipe: None,
            importance: 0.0,
            relevance: 0.0,
            created_tick: 0,
            created_turn: 0,
            last_access_turn: 0,
            last_selected_turn: 0,
            access_count: 0,
            last_access_signal: AccessSignal::None,
            search_reinforce_count: 0,
            gc_generation: 0,
            evicted_at_tick: None,
            file_path: None,
            file_revision: None,
            file_start_line: None,
            file_end_line: None,
        }
    }

    #[test]
    fn legacy_recipe_id_loads_without_becoming_a_verification_probe() {
        let mut legacy = serde_json::to_value(ref_entry()).unwrap();
        legacy["verify_recipe"] = serde_json::json!("auth.tests");
        let entry: ExternalizedContext = serde_json::from_value(legacy).unwrap();
        assert!(entry.verify_recipe.is_none());
    }

    #[test]
    fn externalized_entry_without_the_new_authority_fields_still_loads() {
        // 权威元数据字段全部带 serde(default)：旧 checkpoint / 旧 wire
        // 数据（没有 importance/created_tick/... ）必须能反序列化为默认值，
        // 而不是拒绝加载。
        let legacy = serde_json::json!({
            "item_id": ContextItemId::new(),
            "kind": "Note",
            "scope": "Task",
            "retention": "Working",
            "attention": "Archived",
            "semantic": "Live",
            "context_ref": {
                "uri": "context://run/x",
                "item_id": ContextItemId::new(),
                "kind": "Note",
                "scope": "Task",
                "summary": "legacy",
                "created_tick": 0
            },
            "externalized_at_tick": 0,
            "last_access_tick": 0,
            "residency": "Cold",
            "entities": [],
            "tags": [],
            "dependencies": [],
            "keep_alive": false,
            "lease_until_turn": null,
            "last_access_gc_epoch": 0,
            "blob_checksum": null
        });
        let entry: ExternalizedContext = serde_json::from_value(legacy).unwrap();
        assert_eq!(entry.importance, 0.0);
        assert_eq!(entry.relevance, 0.0);
        assert_eq!(entry.created_tick, 0);
        assert_eq!(entry.created_turn, 0);
        assert_eq!(entry.last_access_turn, 0);
        assert_eq!(entry.last_selected_turn, 0);
        assert_eq!(entry.access_count, 0);
        assert_eq!(entry.last_access_signal, AccessSignal::None);
        assert_eq!(entry.search_reinforce_count, 0);
        assert_eq!(entry.gc_generation, 0);
        assert_eq!(entry.evicted_at_tick, None);
        assert_eq!(entry.source, None);
    }

    #[test]
    fn context_map_view_caps_at_the_contract_bound() {
        let entries: Vec<ExternalizedContext> =
            (0..CONTEXT_MAP_VIEW_CAP).map(|_| ref_entry()).collect();
        let view = ContextMapView::new(entries);
        assert_eq!(view.len(), CONTEXT_MAP_VIEW_CAP);
        assert_eq!(view.iter().count(), CONTEXT_MAP_VIEW_CAP);
        assert_eq!(view.as_slice().len(), CONTEXT_MAP_VIEW_CAP);
    }

    #[test]
    #[should_panic(expected = "exceeds the cap")]
    fn context_map_view_rejects_an_over_cap_build() {
        let entries: Vec<ExternalizedContext> =
            (0..CONTEXT_MAP_VIEW_CAP + 1).map(|_| ref_entry()).collect();
        let _ = ContextMapView::new(entries);
    }

    #[test]
    fn context_map_view_serializes_transparently_and_validates_wire_data() {
        let mut entries: Vec<ExternalizedContext> =
            (0..CONTEXT_MAP_VIEW_CAP).map(|_| ref_entry()).collect();
        entries.push(ref_entry());
        // Over-cap wire data is rejected by deserialization (the bound is
        // enforced on both sides of the service boundary), while the local
        // constructor's invariant keeps the in-process shape honest.
        let bytes = serde_json::to_vec(&entries).unwrap();
        let err = serde_json::from_slice::<ContextMapView>(&bytes).unwrap_err();
        assert!(err.to_string().contains("exceeds the cap"));
    }

    #[test]
    fn context_consumption_ack_enforces_bounded_unique_id_sets() {
        let valid = ContextConsumptionAck {
            file_body_windows: Vec::new(),
            turn_id: TurnId::new(),
            operation_id: OperationId::new(),
            model_round: 0,
            materialization_id: 1,
            item_ids: vec![ContextItemId::new()],
            external_item_ids: vec![ContextItemId::new()],
            foreground_item_ids: vec![ContextItemId::new()],
        };
        valid.validate().unwrap();

        let duplicate = ContextItemId::new();
        let mut invalid = valid.clone();
        invalid.item_ids = vec![duplicate, duplicate];
        assert!(
            invalid
                .validate()
                .unwrap_err()
                .to_string()
                .contains("duplicate item ids")
        );

        invalid.item_ids = (0..=CONTEXT_CONSUMPTION_ACK_ITEM_CAP)
            .map(|_| ContextItemId::new())
            .collect();
        assert!(invalid.validate().unwrap_err().to_string().contains("cap"));

        invalid.item_ids = vec![duplicate];
        invalid.external_item_ids = vec![duplicate];
        assert!(
            invalid
                .validate()
                .unwrap_err()
                .to_string()
                .contains("duplicate item identity")
        );

        // Duplicate foreground identities are rejected; an overlap between
        // a foreground body and a selected item is not (the same body can
        // legitimately appear in both roles in one frame).
        let foreground_duplicate = ContextItemId::new();
        invalid.item_ids.clear();
        invalid.external_item_ids.clear();
        invalid.foreground_item_ids = vec![foreground_duplicate, foreground_duplicate];
        assert!(
            invalid
                .validate()
                .unwrap_err()
                .to_string()
                .contains("duplicate foreground")
        );
        invalid.foreground_item_ids = vec![duplicate];
        invalid.item_ids = vec![duplicate];
        assert!(invalid.validate().is_ok());

        invalid.item_ids.clear();
        invalid.foreground_item_ids.clear();
        invalid.external_item_ids = (0..=CONTEXT_MAP_VIEW_CAP)
            .map(|_| ContextItemId::new())
            .collect();
        assert!(invalid.validate().unwrap_err().to_string().contains("cap"));
    }

    #[test]
    fn dependency_edge_roundtrips_and_accepts_the_legacy_id_form() {
        let target = ContextItemId::new();
        let edge = DependencyEdge::shares(target);

        // The typed wire form carries the edge kind...
        let json = serde_json::to_string(&edge).unwrap();
        assert!(json.contains("shares_entities"), "{json}");
        let back: DependencyEdge = serde_json::from_str(&json).unwrap();
        assert_eq!(back, edge);

        // ...and the pre-typed form (a bare id string, as written by old
        // checkpoints) still deserializes as a SharesEntities edge.
        let legacy: DependencyEdge = serde_json::from_str(&format!("\"{target}\"")).unwrap();
        assert_eq!(legacy, DependencyEdge::shares(target));
    }

    #[test]
    fn legacy_dependency_arrays_in_checkpoints_still_load() {
        let target = ContextItemId::new();
        let legacy: Vec<DependencyEdge> = serde_json::from_str(&format!("[\"{target}\"]")).unwrap();
        assert_eq!(legacy, vec![DependencyEdge::shares(target)]);
    }

    #[test]
    fn dependency_kind_consumers_keep_affinity_citation_prompt_and_residency_orthogonal() {
        use DependencyKind::*;
        let kinds = [
            SharesEntities,
            DerivedFrom,
            EvidenceFor,
            VerifiedBy,
            ArtifactOf,
            Continuation,
        ];
        for kind in kinds {
            assert_eq!(
                kind.is_strong(),
                kind.protects_storage(),
                "{kind:?}: is_strong is the storage-citation alias"
            );
            if kind == SharesEntities {
                assert!(!kind.requires_prompt_body());
                assert!(!kind.requires_residency());
                assert!(!kind.protects_storage());
            }
        }
        assert!(SharesEntities.affects_ranking() && !SharesEntities.requires_prompt_body());
        assert!(SharesEntities.affects_ranking() && !SharesEntities.requires_residency());
        assert!(!SharesEntities.protects_storage());

        assert!(!DerivedFrom.affects_ranking());
        assert!(!DerivedFrom.requires_prompt_body());
        assert!(!DerivedFrom.requires_residency());
        assert!(DerivedFrom.protects_storage());

        assert!(EvidenceFor.affects_ranking());
        assert!(!EvidenceFor.requires_prompt_body());
        assert!(!EvidenceFor.requires_residency());
        assert!(EvidenceFor.protects_storage());

        assert!(!VerifiedBy.requires_prompt_body() && !VerifiedBy.requires_residency());
        assert!(VerifiedBy.protects_storage());
        assert!(!ArtifactOf.requires_prompt_body() && !ArtifactOf.requires_residency());
        assert!(ArtifactOf.protects_storage());

        assert!(Continuation.affects_ranking());
        assert!(Continuation.requires_prompt_body());
        assert!(Continuation.requires_residency());
        assert!(Continuation.protects_storage());
    }

    #[test]
    fn default_agent_prompt_keeps_discussion_and_execution_in_scope() {
        let prompt = DEFAULT_AGENT_SYSTEM_PROMPT;
        assert_eq!(DEFAULT_CODING_AGENT_SYSTEM_PROMPT, prompt);
        assert!(prompt.contains("autonomous agent"));
        assert!(!prompt.contains("coding agent"));
        for required in [
            "asks for your view",
            "asks you to act",
            "current working set",
            "earlier observations",
            "through its normal entry point",
        ] {
            assert!(
                prompt.contains(required),
                "missing task guidance {required:?}"
            );
        }
        assert!(
            !prompt.contains("JSON"),
            "wire syntax is not prompt policy: {prompt}"
        );
        assert!(
            !prompt.contains("bounded cache"),
            "calling the working set a cache made the model re-read it"
        );
        assert!(
            !prompt.contains("Use context.manage") && !prompt.contains("prefer Live"),
            "the contract names surfaces, not retrieval steps: {prompt}"
        );
        assert!(
            prompt.len() <= 1600,
            "keep the shared policy compact, got {} bytes",
            prompt.len()
        );
    }

    #[test]
    fn a_group_mention_selects_distinct_observed_filenames_without_expanding_an_exact_path() {
        let paths = [
            "src/ledger-in.csv",
            "src/ledger-out.csv",
            "data/balance.csv",
        ];
        let ledgers = HashSet::from([paths[0], paths[1]]);
        assert_eq!(
            mentioned_file_group_paths("Recheck the ledgers.", paths),
            ledgers
        );
        assert_eq!(
            mentioned_file_group_paths("Look at LEDGER entries", paths),
            ledgers
        );
        assert!(mentioned_file_group_paths("read src/ledger-in.csv", paths).is_empty());
        assert!(mentioned_file_group_paths("look up csv, balance and pledgers", paths).is_empty());
        assert!(mentioned_file_group_paths("review ledgers", [paths[0], paths[0]]).is_empty());
        assert_eq!(
            mentioned_file_group_paths("对照「账本」。", ["旧/账本-甲.csv", "新/账本-乙.csv"])
                .len(),
            2
        );
    }

    #[test]
    fn path_exactly_in_directive_is_a_path_token_not_a_substring() {
        assert!(path_exactly_in_directive(
            "Append to src/scratch.md: HDMI is in drawer 3",
            "src/scratch.md"
        ));
        assert!(path_exactly_in_directive(
            "Append to `src/scratch.md`",
            "src/scratch.md"
        ));
        assert!(path_exactly_in_directive(
            "edit scratch.md please",
            "src/scratch.md"
        ));
        assert!(!path_exactly_in_directive(
            "look at src/utils.py",
            "src/util.py"
        ));
        assert!(!path_exactly_in_directive(
            "look at src/util.py",
            "src/utils.py"
        ));
        assert!(!path_exactly_in_directive("open ba.rs", "a.rs"));
        assert!(!path_exactly_in_directive(
            "file.rs.bak is stale",
            "file.rs"
        ));
        assert!(path_exactly_in_directive(
            "Check src/file.rs.",
            "src/file.rs"
        ));
        assert!(path_exactly_in_directive(
            "Check file.rs. Then stop.",
            "src/file.rs"
        ));
        assert!(path_exactly_in_directive(
            "What handler is in src/file.rs?",
            "src/file.rs"
        ));
        assert!(path_exactly_in_directive(
            "Check src/file.rs!",
            "src/file.rs"
        ));
        for directive in [
            "Check src/file.rs.bak.",
            "Check file.rs../alt",
            "Check file.rs./sub",
        ] {
            assert!(
                !path_exactly_in_directive(directive, "src/file.rs"),
                "{directive}"
            );
        }
    }

    #[test]
    fn path_token_scan_survives_cjk_filename_followed_by_fullwidth_punct() {
        // Full-width `；` sits immediately after a CJK basename. A byte-wise
        // `start + 1` retry used to panic inside `笔` (`start byte index … is
        // not a char boundary`). The same mark must still count as a token
        // boundary, matching ASCII `;`.
        assert!(path_exactly_in_directive("笔记.md；", "笔记.md"));
        assert!(path_exactly_in_directive(
            "打开 笔记.md；并列出目录",
            "笔记.md"
        ));
        assert!(path_exactly_in_directive("打开 笔记.md。", "笔记.md"));
        assert!(path_exactly_in_directive("见 `笔记.md`", "笔记.md"));
        // Rejected match that still has to walk past `笔` without panicking.
        assert!(
            !path_exactly_in_directive("请看长笔记.md；", "笔记.md"),
            "CJK text before the basename is still a token character, not a boundary"
        );
    }

    #[test]
    fn visible_body_identity_requires_the_exact_revision() {
        let visible = vec![r"src\auth.rs@abc".to_string()];
        assert!(visible_body_identities_cover(
            &visible,
            "src/auth.rs",
            Some("abc")
        ));
        assert!(!visible_body_identities_cover(
            &visible,
            "src/auth.rs",
            Some("def")
        ));
        assert!(!visible_body_identities_cover(
            &["src/auth.rs".into()],
            "src/auth.rs",
            Some("abc")
        ));
        assert!(!visible_body_identities_cover(
            &visible,
            "src/auth.rs",
            None
        ));
    }

    #[test]
    fn window_cover_requires_same_revision_and_interval_containment() {
        let win = |start: u32, end: u32| FileBodyWindow {
            path: "src/auth.rs".into(),
            revision: Some("abc".into()),
            start_line: Some(start),
            end_line: Some(end),
            covers_file: false,
            complete: true,
        };
        let windows = vec![win(101, 200)];
        // Same revision, contained interval: covered.
        assert!(visible_body_windows_cover(
            &windows,
            "src/auth.rs",
            Some("abc"),
            Some(120),
            Some(150)
        ));
        // Same revision but a disjoint historical interval: NOT covered
        // (the exact scenario the audit probe exposed — L1–100 vs L101–200).
        assert!(!visible_body_windows_cover(
            &windows,
            "src/auth.rs",
            Some("abc"),
            Some(1),
            Some(100)
        ));
        assert!(!visible_body_windows_cover(
            &windows,
            "src/auth.rs",
            Some("abc"),
            Some(150),
            Some(250)
        ));
        // Different revision: never covered.
        assert!(!visible_body_windows_cover(
            &windows,
            "src/auth.rs",
            Some("def"),
            Some(120),
            Some(150)
        ));
        // A whole-file window covers an unbounded record too.
        let covers = vec![FileBodyWindow {
            path: "src/auth.rs".into(),
            revision: Some("abc".into()),
            start_line: None,
            end_line: None,
            covers_file: true,
            complete: true,
        }];
        assert!(visible_body_windows_cover(
            &covers,
            "src/auth.rs",
            Some("abc"),
            None,
            None
        ));
        // An unknown-range window covers nothing for a bounded record.
        let unknown = vec![FileBodyWindow {
            path: "src/auth.rs".into(),
            revision: Some("abc".into()),
            start_line: None,
            end_line: None,
            covers_file: false,
            complete: true,
        }];
        assert!(!visible_body_windows_cover(
            &unknown,
            "src/auth.rs",
            Some("abc"),
            Some(1),
            Some(100)
        ));
        // Two adjacent windows merge into full coverage.
        let merged = vec![win(1, 100), win(101, 200)];
        assert!(visible_body_windows_cover(
            &merged,
            "src/auth.rs",
            Some("abc"),
            Some(50),
            Some(150)
        ));
    }

    #[test]
    fn lossy_resource_display_keys_never_prove_exact_file_exposure() {
        let prefix = "p".repeat(MAX_RESOURCE_PATH_CHARS);
        for path in [
            format!("{prefix}/a.rs"),
            "src/a.rs ".into(),
            " ./src/a.rs".into(),
            "./ a.rs".into(),
        ] {
            assert!(!resource_path_has_exact_identity(&path));
            let window = FileBodyWindow {
                path: path.clone(),
                revision: Some("same".into()),
                start_line: Some(1),
                end_line: Some(2),
                covers_file: true,
                complete: true,
            };
            assert!(!visible_body_windows_cover(
                &[window],
                &path,
                Some("same"),
                Some(1),
                Some(2)
            ));
        }
        assert!(resource_path_has_exact_identity("./src/a.rs"));
    }

    #[test]
    fn final_file_window_ack_rejects_unbounded_partial_or_lossy_claims() {
        let window = FileBodyWindow {
            path: "src/a.rs".into(),
            revision: Some("r1".into()),
            start_line: Some(1),
            end_line: Some(2),
            covers_file: false,
            complete: true,
        };
        let valid = ContextConsumptionAck {
            turn_id: TurnId::new(),
            operation_id: OperationId::new(),
            model_round: 1,
            materialization_id: 1,
            item_ids: vec![],
            external_item_ids: vec![],
            foreground_item_ids: vec![],
            file_body_windows: vec![window.clone()],
        };
        valid.validate().unwrap();
        for bad in [
            FileBodyWindow {
                complete: false,
                ..window.clone()
            },
            FileBodyWindow {
                revision: None,
                ..window.clone()
            },
            FileBodyWindow {
                start_line: Some(0),
                ..window.clone()
            },
            FileBodyWindow {
                path: "src/a.rs ".into(),
                ..window.clone()
            },
        ] {
            let mut ack = valid.clone();
            ack.file_body_windows = vec![bad];
            assert!(ack.validate().is_err());
        }
        let mut too_many = valid;
        too_many.file_body_windows = vec![window; MAX_VISIBLE_BODY_WINDOWS + 1];
        assert!(too_many.validate().is_err());
    }

    #[test]
    fn clipped_window_is_never_a_coverage_proof() {
        // F01: a read exposed L1–200, but a later stage (broker head/tail
        // clamp or checkpoint clamp) truncated the body it captured. The
        // declared range is now an upper bound of what was *read*, not
        // proof of what the request carries — so the interval it names must
        // not hide a historical record.
        let clipped = vec![FileBodyWindow {
            path: "src/auth.rs".into(),
            revision: Some("abc".into()),
            start_line: Some(1),
            end_line: Some(200),
            covers_file: false,
            complete: false,
        }];
        assert!(
            !visible_body_windows_cover(&clipped, "src/auth.rs", Some("abc"), Some(1), Some(200)),
            "a truncated body cannot prove it exposed the range it declares"
        );
        assert!(!visible_body_windows_cover(
            &clipped,
            "src/auth.rs",
            Some("abc"),
            Some(50),
            Some(80)
        ));
        // A clipped whole-file claim is equally worthless: clips must never
        // upgrade a partial capture into whole-file coverage.
        let clipped_whole = vec![FileBodyWindow {
            path: "src/auth.rs".into(),
            revision: Some("abc".into()),
            start_line: None,
            end_line: None,
            covers_file: true,
            complete: false,
        }];
        assert!(!visible_body_windows_cover(
            &clipped_whole,
            "src/auth.rs",
            Some("abc"),
            None,
            None
        ));
        // The same window marked complete still proves coverage: the guard
        // is the clipping flag, not the interval shape.
        let intact = vec![FileBodyWindow {
            complete: true,
            ..clipped[0].clone()
        }];
        assert!(visible_body_windows_cover(
            &intact,
            "src/auth.rs",
            Some("abc"),
            Some(1),
            Some(200)
        ));
        // A clipped window does not poison an intact sibling covering the
        // same interval.
        let mixed = vec![clipped[0].clone(), intact[0].clone()];
        assert!(visible_body_windows_cover(
            &mixed,
            "src/auth.rs",
            Some("abc"),
            Some(1),
            Some(200)
        ));
    }

    #[test]
    fn legacy_window_decodes_as_complete() {
        // Hints persisted before F01 carry no `complete` field. Treating
        // them as unclipped preserves the previous meaning instead of
        // silently dropping all coverage on decode.
        let decoded: FileBodyWindow = serde_json::from_str(
            r#"{"path":"src/a.rs","revision":"r1","start_line":1,"end_line":100,"covers_file":false}"#,
        )
        .expect("legacy window decodes");
        assert!(decoded.complete);
        assert!(visible_body_windows_cover(
            &[decoded],
            "src/a.rs",
            Some("r1"),
            Some(10),
            Some(20)
        ));
        // And the field round-trips without changing the wire shape of
        // windows that were never clipped.
        let serialized = serde_json::to_string(&FileBodyWindow {
            path: "src/a.rs".into(),
            revision: Some("r1".into()),
            start_line: Some(1),
            end_line: Some(100),
            covers_file: false,
            complete: true,
        })
        .expect("window serializes");
        assert!(serialized.contains("\"complete\":true"));
    }

    #[test]
    fn advisory_only_task_progress_is_not_empty() {
        for view in [
            TaskProgressView {
                stall_warning: Some("stalled".into()),
                ..TaskProgressView::default()
            },
            TaskProgressView {
                frontier_warning: Some("frontier unchanged".into()),
                ..TaskProgressView::default()
            },
            TaskProgressView {
                completion_opportunity: Some("completion may be ready".into()),
                ..TaskProgressView::default()
            },
        ] {
            assert!(
                !view.is_empty(),
                "an advisory-only progress view must remain projectable"
            );
        }
    }

    #[test]
    fn materialization_miss_surface_is_stable_and_wire_bounded() {
        let long_ref = "x".repeat(CONTEXT_MATERIALIZATION_IDENTITY_CHARS + 100);
        let identity = ContextMaterializationIdentity::new(long_ref, None, "test", 4);
        assert_eq!(
            identity.item_ref.chars().count(),
            CONTEXT_MATERIALIZATION_IDENTITY_CHARS
        );
        assert!(identity.item_ref.contains("#sha256:"));
        assert_eq!(
            ContextMaterializationIdentity::new("   ", None, "test", 0).item_ref,
            "context://unresolved-empty-ref"
        );

        let miss = ContextMaterializationMiss {
            identity,
            reason: ContextMaterializationMissReason::Missing,
        };
        let over_cap = ContextMaterializationMisses {
            entries: vec![miss; CONTEXT_MATERIALIZATION_MISS_CAP + 1],
            omitted: 0,
        };
        let bytes = serde_json::to_vec(&over_cap).unwrap();
        let error = serde_json::from_slice::<ContextMaterializationMisses>(&bytes).unwrap_err();
        assert!(error.to_string().contains("above the"));
    }

    #[test]
    fn materialized_requirement_status_rejects_duplicate_and_over_cap_ids() {
        let duplicate = ContextItemId::new();
        let mut materialized = MaterializedContext {
            required_item_ids: vec![duplicate, duplicate],
            ..Default::default()
        };
        assert!(
            materialized
                .validate_requirement_status()
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
        materialized.required_item_ids = (0..=CONTEXT_CONSUMPTION_ACK_ITEM_CAP)
            .map(|_| ContextItemId::new())
            .collect();
        assert!(
            materialized
                .validate_requirement_status()
                .unwrap_err()
                .to_string()
                .contains("cap")
        );
    }

    fn live_item(id: ContextItemId) -> MaterializedItem {
        MaterializedItem {
            item_id: id,
            kind: ContextKind::FileObservation,
            scope: ContextScope::Task,
            attention: AttentionState::Active,
            semantic: SemanticState::Live,
            retention: ContextRetention::Working,
            content: "body".into(),
            source: None,
            file_path: None,
            file_revision: None,
            file_start_line: None,
            file_end_line: None,
            partial_body: false,
        }
    }

    fn valid_materialization() -> MaterializedContext {
        let id = ContextItemId::new();
        MaterializedContext {
            items: vec![live_item(id)],
            selected: vec![ContextSelection {
                item_id: id,
                score: 1.0,
                approx_tokens: 4,
                reason: "scored".into(),
                breakdown: Default::default(),
                kind: Some(ContextKind::FileObservation),
                source: None,
                reactivated: false,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn materialization_validator_accepts_a_well_formed_frame() {
        valid_materialization().validate_materialization().unwrap();
    }

    #[test]
    fn materialization_validator_bounds_counts() {
        let mut materialized = valid_materialization();
        materialized.selected = (0..=CONTEXT_CONSUMPTION_ACK_ITEM_CAP)
            .map(|_| ContextSelection {
                item_id: ContextItemId::new(),
                score: 1.0,
                approx_tokens: 1,
                reason: "x".into(),
                breakdown: Default::default(),
                ..Default::default()
            })
            .collect();
        let error = materialized
            .validate_materialization()
            .unwrap_err()
            .to_string();
        assert!(error.contains("selects"), "{error}");
        // The requirement check still rejects an oversized required set.
        let mut materialized = valid_materialization();
        materialized.required_item_ids = (0..=CONTEXT_CONSUMPTION_ACK_ITEM_CAP)
            .map(|_| ContextItemId::new())
            .collect();
        assert!(
            materialized
                .validate_materialization()
                .unwrap_err()
                .to_string()
                .contains("required")
        );
    }

    #[test]
    fn materialization_validator_rejects_unowned_and_dead_selections() {
        let mut materialized = valid_materialization();
        materialized.selected[0].item_id = ContextItemId::new();
        let error = materialized
            .validate_materialization()
            .unwrap_err()
            .to_string();
        assert!(error.contains("not owned"), "{error}");

        let mut materialized = valid_materialization();
        materialized.items[0].semantic = SemanticState::Superseded { by: None };
        let error = materialized
            .validate_materialization()
            .unwrap_err()
            .to_string();
        assert!(error.contains("dead"), "{error}");
    }

    #[test]
    fn materialization_validator_rejects_duplicate_items_and_selections() {
        let mut materialized = valid_materialization();
        let id = materialized.items[0].item_id;
        materialized.items.push(live_item(id));
        assert!(
            materialized
                .validate_materialization()
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );

        let mut materialized = valid_materialization();
        let id = materialized.selected[0].item_id;
        materialized.selected.push(ContextSelection {
            item_id: id,
            score: 1.0,
            approx_tokens: 4,
            reason: "again".into(),
            breakdown: Default::default(),
            ..Default::default()
        });
        assert!(
            materialized
                .validate_materialization()
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
    }

    #[test]
    fn materialization_validator_bounds_reason_and_foreground_tokens() {
        let mut materialized = valid_materialization();
        materialized.selected[0].reason = "r".repeat(CONTEXT_SELECTION_REASON_CHARS + 1);
        let error = materialized
            .validate_materialization()
            .unwrap_err()
            .to_string();
        assert!(error.contains("reason"), "{error}");

        let mut materialized = valid_materialization();
        materialized.foreground = vec![MaterializedItem {
            content: "d".repeat(MAX_FOREGROUND_TOKENS * 4 * 2),
            ..live_item(ContextItemId::new())
        }];
        let error = materialized
            .validate_materialization()
            .unwrap_err()
            .to_string();
        assert!(error.contains("foreground"), "{error}");
        materialized
            .validate_materialization_for_budget(MAX_FOREGROUND_TOKENS * 2)
            .unwrap();
        assert!(
            materialized
                .validate_materialization_for_budget(MAX_FOREGROUND_TOKENS * 2 - 1)
                .is_err()
        );
    }

    #[test]
    fn query_sized_foreground_round_trips_and_older_requests_keep_the_legacy_envelope() {
        let query = ContextQuery {
            current_input: "inspect file".into(),
            budget_tokens: 3003,
            hints: Default::default(),
        };
        let mut wire = serde_json::to_value(&query).unwrap();
        let current: ContextQuery = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(current.foreground_budget_tokens(), query.budget_tokens);
        wire["hints"]
            .as_object_mut()
            .unwrap()
            .remove("foreground_token_limit");
        let old: ContextQuery = serde_json::from_value(wire).unwrap();
        assert_eq!(old.foreground_budget_tokens(), MAX_FOREGROUND_TOKENS);
    }

    #[test]
    fn materialization_validator_requires_required_ids_in_the_frame() {
        let mut materialized = valid_materialization();
        materialized.required_item_ids = vec![ContextItemId::new()];
        let error = materialized
            .validate_materialization()
            .unwrap_err()
            .to_string();
        assert!(error.contains("missing from the final"), "{error}");
    }
}
