//! The external context store: where eviction-buffer overflow puts item
//! content instead of deleting it.
//!
//! Context GC never permanently deletes information. When the reversible
//! buffer overflows, the item's full content is written to the store under
//! a stable `ContextRef` (`context://run/<item-id>`), and only a lightweight
//! entry stays in memory (`ContextResidency::Cold`, then `External`).
//! Reading an externalized item back is possible for recall (hot-entity
//! matches) and is a deliberate operation.
//!
//! The *only* place information is deleted is the conservative Storage GC
//! (`run_storage_gc`): semantically dead entries whose retention allows it,
//! older than the storage TTL, and not referenced by any resident/warm
//! item's dependency edges. Pinned and durable items are never touched.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use agent_contracts::{
    AccessSignal, AgentError, AgentResult, ContextItem, ContextItemId, ContextKind, ContextRef,
    ContextResidency, ContextRetention, ContextSearchQuery, ExternalizedContext,
    SearchIncompleteReason, StorageGcReport, StoreReconcileReport,
};

use crate::engine::{SimpleContextConfig, State};

/// How much of an item's content survives in the external map entry.
const SUMMARY_CHARS: usize = 120;

/// Cap on concurrent store IO (writes, reads, deletes, reconcile): the IO
/// phase runs without the state lock, so parallel operations shrink the
/// lock-free window to the slowest single op — but unbounded parallelism
/// would trade one problem for another (fd/thread pressure on a store with
/// tens of thousands of blobs).
pub(crate) const MAX_STORE_IO_CONCURRENCY: usize = 8;
/// Maximum Stored semantic bodies one explicit search may read. Crossing the
/// bound is an explicit, refinable error rather than a silently partial result
/// or an unbounded disk scan.
pub(crate) const MAX_STORED_SEARCH_READS: usize = 256;
/// Byte ceiling for one formal Context body on authority-bearing async read
/// and write paths. Normal items are capped at 16,000 characters plus small
/// bounded metadata; the headroom keeps legacy valid blobs readable while a
/// replaced/corrupt file cannot multiply memory by the eight-read search fanout.
pub(crate) const MAX_CONTEXT_STORE_BLOB_BYTES: usize = 1_048_576;

/// One checked blob read needed to close an explicitly incomplete catalog
/// query. The descriptor text is captured with the owner/checksum so the
/// lock-free phase can verify a body match without retaining every body in
/// memory. The final commit rechecks the current owner and checksum.
pub(crate) struct StoredSearchRead {
    item_id: ContextItemId,
    expected_checksum: Option<String>,
    expected_kind: ContextKind,
    descriptor_text: String,
}

/// Legacy FNV-1a corruption checksum, also used by metadata cards. New
/// bodies use full SHA-256 versions; legacy checkpoints keep this verifier.
pub(crate) fn checksum_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The store directory. The composition root injects the workspace state
/// dir (`workspace.state_dir()/context-store`), so runtime state never
/// scatters under a CWD; the standalone/test fallback is an OS temp dir
/// scoped to this process — never a CWD-relative path, so a misconfigured
/// runtime cannot drop externalized context content into the launch
/// directory.
pub(crate) fn store_dir(config: &SimpleContextConfig) -> PathBuf {
    config.context_store_dir.clone().unwrap_or_else(|| {
        std::env::temp_dir().join(format!("context-agent-store-{}", std::process::id()))
    })
}

fn file_path(dir: &Path, item_id: ContextItemId) -> PathBuf {
    dir.join(format!("{item_id}.json"))
}

fn body_checksum(bytes: &[u8]) -> String {
    agent_contracts::ContentDigest::sha256_bytes(bytes).to_string()
}

fn is_body_version(checksum: &str) -> bool {
    checksum.len() == 64 && checksum.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn body_file_path(
    dir: &Path,
    item_id: ContextItemId,
    checksum: Option<&str>,
) -> PathBuf {
    match checksum.filter(|checksum| is_body_version(checksum)) {
        Some(checksum) => dir.join(format!("{item_id}.{checksum}.json")),
        None => file_path(dir, item_id),
    }
}

#[cfg(test)]
pub(crate) fn test_body_path(dir: &Path, id: impl std::borrow::Borrow<ContextItemId>) -> PathBuf {
    let id = *id.borrow();
    let paths: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(parse_body_name)
                .is_some_and(|(found, _)| found == id)
        })
        .map(|entry| entry.path())
        .collect();
    assert!(
        paths.len() <= 1,
        "a test with multiple captured versions must name its checksum"
    );
    paths
        .into_iter()
        .next()
        .unwrap_or_else(|| file_path(dir, id))
}

fn parse_body_name(name: &str) -> Option<(ContextItemId, Option<&str>)> {
    let stem = name.strip_suffix(".json")?;
    if let Some((id, checksum)) = stem.split_once('.') {
        return is_body_version(checksum).then_some((id.parse().ok()?, Some(checksum)));
    }
    Some((stem.parse().ok()?, None))
}

fn checksum_matches(bytes: &[u8], expected: &str) -> bool {
    if is_body_version(expected) {
        body_checksum(bytes) == expected
    } else {
        checksum_hex(bytes) == expected
    }
}

/// Unix publishes directory entries durably before a checkpoint may name
/// them. Windows retains file sync + atomic publication; it does not offer
/// this Unix directory-fsync guarantee through std::fs.
async fn sync_published_directory(dir: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if DIRECTORY_SYNC_FAILURES
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .contains(dir)
    {
        return Err(std::io::Error::other("injected directory sync failure"));
    }
    #[cfg(unix)]
    {
        let dir = dir.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let handle = std::fs::File::open(&dir)?;
            if !handle.metadata()?.is_dir() {
                return Err(std::io::Error::from(std::io::ErrorKind::NotADirectory));
            }
            handle.sync_all()?;
            if let Some(parent) = dir.parent().filter(|parent| !parent.as_os_str().is_empty()) {
                std::fs::File::open(parent)?.sync_all()?;
            }
            Ok(())
        })
        .await
        .map_err(std::io::Error::other)?
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

async fn create_durable_directory(dir: &Path) -> std::io::Result<()> {
    let absolute = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir()?.join(dir)
    };
    let mut missing = Vec::new();
    let mut ancestor = absolute.as_path();
    loop {
        match tokio::fs::metadata(ancestor).await {
            Ok(metadata) if metadata.is_dir() => break,
            Ok(_) => return Err(std::io::Error::from(std::io::ErrorKind::NotADirectory)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(ancestor.to_path_buf());
                ancestor = ancestor
                    .parent()
                    .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
            }
            Err(error) => return Err(error),
        }
    }
    tokio::fs::create_dir_all(&absolute).await?;
    for directory in missing.iter().rev() {
        sync_published_directory(directory).await?;
    }
    Ok(())
}

#[cfg(test)]
static DIRECTORY_SYNC_FAILURES: std::sync::OnceLock<std::sync::Mutex<HashSet<PathBuf>>> =
    std::sync::OnceLock::new();

fn context_uri(item_id: ContextItemId) -> String {
    format!("context://run/{item_id}")
}

/// Typed outcome of reading one formal context-store blob. Absence,
/// corruption and an operational filesystem failure have different
/// recovery semantics and must never collapse into the same `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreReadFailure {
    Missing,
    Corrupt,
    IoFailed,
}

pub(crate) const fn read_failure_name(failure: StoreReadFailure) -> &'static str {
    match failure {
        StoreReadFailure::Missing => "missing",
        StoreReadFailure::Corrupt => "corrupt",
        StoreReadFailure::IoFailed => "io_failed",
    }
}

/// Write an item's full content to the store and return its reference.
/// Test-only sync variant: the GC's IO phase uses the async
/// [`externalize_async`] so the state lock is not held across disk writes.
#[cfg(test)]
pub(crate) fn externalize(dir: &Path, item: &ContextItem) -> std::io::Result<ContextRef> {
    std::fs::create_dir_all(dir)?;
    let path = file_path(dir, item.id);
    let bytes = serde_json::to_vec(item)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&path, bytes)?;
    Ok(make_context_ref(item))
}

/// Async variant of [`externalize`] for the GC's IO phase, which must not
/// hold the state lock across disk writes. The bytes are pre-serialized
/// under the lock by the caller (the IO phase never re-reads state), so a
/// join failure cannot lose the source item; the returned checksum is
/// captured on the owning entry so the reconcile can detect corruption.
///
/// The write is atomic: temp file -> flush + sync -> no-replace link. A crash
/// between the temp write and publication leaves only a `.tmp` file (cleaned
/// by the startup reconcile), never a half-written blob under the formal
/// name.
pub(crate) async fn externalize_async(
    dir: &Path,
    item_id: ContextItemId,
    bytes: &[u8],
) -> std::io::Result<String> {
    if bytes.len() > MAX_CONTEXT_STORE_BLOB_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "context store blob is {} bytes; maximum is {MAX_CONTEXT_STORE_BLOB_BYTES}",
                bytes.len()
            ),
        ));
    }
    create_durable_directory(dir).await?;
    let checksum = body_checksum(bytes);
    let path = body_file_path(dir, item_id, Some(&checksum));
    let tmp = dir.join(format!("{item_id}-{}.tmp", ContextItemId::new()));
    {
        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .await?;
        file.write_all(bytes).await?;
        file.flush().await?;
        file.sync_all().await?;
    }
    // Atomic no-replace publication. Re-evicting an admitted id creates a
    // new immutable version; an old checkpoint's bytes cannot be replaced.
    let publish = match tokio::fs::hard_link(&tmp, &path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            match read_bounded_blob(&path).await {
                Ok(existing) if existing == bytes => Ok(()),
                Ok(_) => Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "immutable context body version differs from its captured bytes",
                )),
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    };
    let cleanup = tokio::fs::remove_file(&tmp).await;
    publish?;
    cleanup?;
    sync_published_directory(dir).await?;
    Ok(checksum)
}

/// CTX-9 残余：外置条目的元数据侧车（卡片）——checkpoint 外置尾分片的
/// 既有 store 按需恢复路径。卡片文件名携带内容的短哈希（内容寻址）：
/// 元数据未变的条目跨 capture 命中同一文件（幂等，零重写）；元数据变化
/// 产生新文件，旧文件成为孤儿垃圾（启动 reconcile 对已删除 id 清理，
/// 运行期残留有界：每次元数据变更 ≤1KB）。`.card` 后缀不匹配 reconcile
/// 的 `.json` blob 扫描，不会被误当正文。
pub(crate) fn external_card_path(dir: &Path, item_id: ContextItemId, hash: &str) -> PathBuf {
    dir.join("cards").join(format!("{item_id}.{hash}.card"))
}

/// The card directory (the reconcile sweep enumerates it; blobs and cards
/// live in disjoint namespaces).
pub(crate) fn external_cards_dir(dir: &Path) -> PathBuf {
    dir.join("cards")
}

/// Serialize one externalized entry into its card envelope.
pub(crate) fn external_card_bytes(entry: &agent_contracts::ExternalizedContext) -> Vec<u8> {
    let envelope = serde_json::json!({
        "schema": "context-external-card/v1",
        "entry": entry,
    });
    serde_json::to_vec(&envelope).unwrap_or_default()
}

/// Parse and validate a card: the envelope schema must match and the entry
/// must carry the expected id — a foreign or damaged card is corruption,
/// never another entry's metadata.
pub(crate) fn parse_external_card(
    bytes: &[u8],
    expected_id: ContextItemId,
) -> Result<agent_contracts::ExternalizedContext, ()> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| ())?;
    if value.get("schema").and_then(|v| v.as_str()) != Some("context-external-card/v1") {
        return Err(());
    }
    let entry: agent_contracts::ExternalizedContext =
        serde_json::from_value(value.get("entry").cloned().ok_or(())?).map_err(|_| ())?;
    if entry.item_id != expected_id {
        return Err(());
    }
    Ok(entry)
}

/// Atomically write one metadata card (temp file -> flush + sync -> rename,
/// mirroring [`externalize_async`]). Returns the final path.
pub(crate) async fn write_external_card_async(
    dir: &Path,
    path: &Path,
    bytes: &[u8],
) -> std::io::Result<()> {
    create_durable_directory(path.parent().unwrap_or(dir)).await?;
    let tmp = dir.join(format!(
        "card-{}.tmp",
        agent_contracts::ContextItemId::new()
    ));
    {
        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::File::create(&tmp).await?;
        file.write_all(bytes).await?;
        file.flush().await?;
        file.sync_all().await?;
    }
    tokio::fs::rename(&tmp, path).await?;
    sync_published_directory(path.parent().unwrap_or(dir)).await?;
    sync_published_directory(dir).await?;
    Ok(())
}

/// N02/N03: one metadata-card read outcome. `Missing` and `Corrupt` are
/// permanent facts about this locator (a pruned checkpoint's absent card, a
/// damaged or foreign card, an oversized file, or bytes that no longer
/// match the manifest's captured hash); `IoFailed` is a transient I/O error
/// whose locator must stay retryable — it is never equivalent to "the data
/// does not exist".
#[allow(clippy::large_enum_variant)] // the entry payload IS the read's purpose
pub(crate) enum ExternalCardRead {
    Found(agent_contracts::ExternalizedContext),
    Missing,
    // The details have no reason channel to reach yet (restore/hydration
    // degrade by honest counters); they stay for diagnosability.
    Corrupt(#[allow(dead_code)] String),
    IoFailed(#[allow(dead_code)] std::io::Error),
}

/// Read one metadata card with the blob read path's resource bounds and the
/// manifest's captured identity. `expected_hash` is the 12-hex-char content
/// prefix the checkpoint manifest recorded: bytes whose hash differs are a
/// different capture wearing the same name, never this entry's metadata
/// (the same FNV corruption detector the formal blobs use — not
/// cryptographic authentication). The read itself is bounded
/// (`read_bounded_blob`): an oversized card is refused at the metadata
/// check instead of being read into memory whole.
pub(crate) async fn read_external_card_checked_async(
    path: &Path,
    expected_id: ContextItemId,
    expected_hash: Option<&str>,
) -> ExternalCardRead {
    let bytes = match read_bounded_blob(path).await {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return ExternalCardRead::Missing;
        }
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            return ExternalCardRead::Corrupt(e.to_string());
        }
        Err(e) => return ExternalCardRead::IoFailed(e),
    };
    if let Some(hash) = expected_hash
        && checksum_hex(&bytes)[..12] != *hash
    {
        return ExternalCardRead::Corrupt(format!(
            "card content does not match the manifest's captured hash {hash}"
        ));
    }
    match parse_external_card(&bytes, expected_id) {
        Ok(entry) => ExternalCardRead::Found(entry),
        Err(()) => {
            ExternalCardRead::Corrupt("card envelope is corrupt or names another id".to_string())
        }
    }
}

pub(crate) fn make_context_ref(item: &ContextItem) -> ContextRef {
    let body: String = item.content.chars().take(SUMMARY_CHARS).collect();
    let summary = match item.file_path.as_deref() {
        Some(path) if !path.is_empty() && !body.starts_with(path) => {
            format!("{path}\n{body}")
        }
        _ => body,
    };
    ContextRef {
        uri: context_uri(item.id),
        item_id: item.id,
        kind: item.kind,
        scope: item.scope,
        summary,
        created_tick: item.created_tick,
    }
}

/// Read an externalized item's full content back from the store.
#[cfg(test)]
pub(crate) fn read_item(
    dir: &Path,
    item_id: ContextItemId,
) -> Result<ContextItem, StoreReadFailure> {
    let bytes = std::fs::read(test_body_path(dir, item_id)).map_err(classify_read_io)?;
    decode_item(item_id, &bytes, None)
}

/// Read a catalog-owned blob and, when the entry has a captured checksum,
/// prove that the body still matches it. Required materialization uses this
/// path; a corrupted body must become an explicit completion-visible miss.
pub(crate) async fn read_item_checked_async(
    dir: &Path,
    item_id: ContextItemId,
    expected_checksum: Option<&str>,
) -> Result<ContextItem, StoreReadFailure> {
    let path = body_file_path(dir, item_id, expected_checksum);
    let checksum = expected_checksum.map(str::to_owned);
    // Keep the bounded read and its integrity checks in one blocking job.
    // Callers still own the concurrency limit and the plan's result order.
    tokio::task::spawn_blocking(move || {
        let bytes = read_bounded_blob_sync(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::InvalidData {
                StoreReadFailure::Corrupt
            } else {
                classify_read_io(error)
            }
        })?;
        decode_item(item_id, &bytes, checksum.as_deref())
    })
    .await
    .map_err(|_| StoreReadFailure::IoFailed)?
}

async fn read_bounded_blob(path: &Path) -> std::io::Result<Vec<u8>> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || read_bounded_blob_sync(&path))
        .await
        .map_err(std::io::Error::other)?
}

/// Read through one opened handle with both a metadata fast refusal and a
/// `take(cap + 1)` guard, so growth/replacement around the metadata check
/// cannot turn a Context read into an unbounded allocation.
fn read_bounded_blob_sync(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;

    let (file, metadata) = open_regular_read(path)?;
    if metadata.len() > MAX_CONTEXT_STORE_BLOB_BYTES as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "context store blob is {} bytes; maximum is {MAX_CONTEXT_STORE_BLOB_BYTES}",
                metadata.len()
            ),
        ));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    let mut limited = file.take(MAX_CONTEXT_STORE_BLOB_BYTES as u64 + 1);
    limited.read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CONTEXT_STORE_BLOB_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("context store blob exceeds the {MAX_CONTEXT_STORE_BLOB_BYTES}-byte maximum"),
        ));
    }
    Ok(bytes)
}

/// O2（2026-09-16 review 980bbc77 遗留观察）—— B2 已有卡片认领校验的读取
/// 硬界。前置的 pathname/handle metadata 不是实际 read 的硬上限：并发替换
/// 或增长可以让「长度检查通过」之后真正读到的内容任意变大。所以校验读取
/// 通过一个打开的句柄进行：句柄级 metadata 只守「是普通文件」（目录占位在
/// 这里被拒绝，不依赖读错误），实际读取量由落在同一个句柄上的
/// `take(expected_len + 1)` 结构性钉死——无论 metadata 之后文件如何变化，
/// 离开文件的字节至多 `expected_len + 1`。分配容量同样只按计划长度，不按
/// metadata 报告的长度。调用方把返回字节与计划字节精确比对：返回长度为
/// `expected_len + 1` 即「比计划长」，必不一致；`Err` 覆盖打不开（缺失、
/// 权限）与非普通文件。engine 侧对 Err 与「不一致」同走修复写入，语义
/// fail-closed。
pub(crate) async fn read_existing_card_bounded(
    path: &Path,
    expected_len: usize,
) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let (file, _) = open_regular_read(&path)?;
        let limit = expected_len.checked_add(1).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "card read limit overflowed",
            )
        })?;
        let mut bytes = Vec::with_capacity(limit);
        file.take(limit as u64).read_to_end(&mut bytes)?;
        Ok(bytes)
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Refuse special files before a read can wait on their peer. Inspect the
/// opened handle, so replacing a pathname cannot bypass the type check.
fn open_regular_read(path: &Path) -> std::io::Result<(std::fs::File, std::fs::Metadata)> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if metadata.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::IsADirectory,
            "context store source is a directory",
        ));
    }
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "context store source is not a regular file",
        ));
    }
    Ok((file, metadata))
}

fn classify_read_io(error: std::io::Error) -> StoreReadFailure {
    if error.kind() == std::io::ErrorKind::NotFound {
        StoreReadFailure::Missing
    } else {
        StoreReadFailure::IoFailed
    }
}

fn decode_item(
    expected_id: ContextItemId,
    bytes: &[u8],
    expected_checksum: Option<&str>,
) -> Result<ContextItem, StoreReadFailure> {
    if expected_checksum.is_some_and(|expected| !checksum_matches(bytes, expected)) {
        return Err(StoreReadFailure::Corrupt);
    }
    let item: ContextItem = serde_json::from_slice(bytes).map_err(|_| StoreReadFailure::Corrupt)?;
    if item.id != expected_id {
        return Err(StoreReadFailure::Corrupt);
    }
    Ok(item)
}

/// Deterministic catalog search — no vectors. Candidate generation prefers
/// the catalog indexes (kind/scope/task/label/entity keys) across Resident,
/// Warm, and Stored. An explicitly incomplete candidate set residual-checks
/// full semantic bodies; Stored checks happen in a preceding lock-free IO
/// phase. Raw ToolObservation / FileObservation summaries are identity
/// (`path@rev`) on this surface, so file text is not a search needle. Ranking is unchanged: entity
/// matches first, then recency, bounded to `limit`. Resident/Warm hits are
/// projected descriptors (no store read) so a live file is not an empty miss.
pub(crate) fn search_catalog(
    state: &State,
    query: &agent_contracts::ContextSearchQuery,
) -> Vec<ExternalizedContext> {
    search_catalog_with_verified_bodies(state, query, &HashMap::new())
}

/// Search with exact Stored-body matches proven during a preceding checked
/// IO phase. The map value is the owner's captured checksum (or `None` for a
/// legacy parse/id-validated owner) plus its kind; a hit is accepted only
/// while the same live external owner still carries both stamps.
pub(crate) fn search_catalog_with_verified_bodies(
    state: &State,
    query: &ContextSearchQuery,
    verified_bodies: &HashMap<ContextItemId, (Option<String>, ContextKind)>,
) -> Vec<ExternalizedContext> {
    match state.catalog.search_candidates(query) {
        Some(candidates) => {
            let seen: std::collections::HashSet<ContextItemId> =
                candidates.ids.iter().copied().collect();
            let primary = candidates
                .ids
                .into_iter()
                .filter_map(|id| project_search_hit(state, id));
            let body_of = |id: ContextItemId| {
                catalog_body(state, id)
                    .filter(|item| crate::index::catalog::kind_has_searchable_body(item.kind))
                    .map(|item| item.content)
            };
            if let Some(incomplete) = candidates.incomplete {
                // 完备性保证：索引可能没看全，非候选走同一个有界堆——
                // 截断只复核真正不完整且满足结构过滤的条目；posting 饱和
                // 才需要覆盖全部非候选。一个无关长正文不会再扩大整份目录。
                let residual = residual_live_candidates(state).filter(move |entry| {
                    !seen.contains(&entry.item_id)
                        && match incomplete {
                            SearchIncompleteReason::TruncatedIndexedText => state
                                .catalog
                                .is_truncated_search_candidate(entry.item_id, query),
                            SearchIncompleteReason::SaturatedPosting => true,
                            SearchIncompleteReason::UnindexedQueryShape => {
                                state.catalog.is_search_candidate(entry.item_id, query)
                            }
                        }
                });
                let verified_body = |id: ContextItemId| {
                    let Some((expected_checksum, expected_kind)) = verified_bodies.get(&id) else {
                        return false;
                    };
                    state.external.get(id).is_some_and(|entry| {
                        externally_retrievable(entry)
                            && crate::index::catalog::kind_has_searchable_body(entry.kind)
                            && entry.kind == *expected_kind
                            && entry.blob_checksum == *expected_checksum
                    })
                };
                search_entries_with(
                    primary.chain(residual),
                    query,
                    Some(&body_of),
                    Some(&verified_body),
                )
            } else {
                // Resident/Warm catalog text is indexed up to 512 chars,
                // while its descriptor summary is only 120. Verify against
                // the in-memory body so a legitimate indexed-prefix hit is
                // not discarded after candidate generation.
                search_entries_with(primary, query, Some(&body_of), None)
            }
        }
        None => search_entries(residual_live_candidates(state), query),
    }
}

/// Plan exactly the Stored bodies that can close this query's catalog
/// incompleteness. Raw Tool/File observations are deliberately absent: their
/// body is Fetch-only and only their path/revision descriptor is searchable.
pub(crate) fn plan_stored_search_reads(
    state: &State,
    query: &ContextSearchQuery,
) -> AgentResult<Vec<StoredSearchRead>> {
    let needle = query.query.trim().to_lowercase();
    let needle_tokens = agent_contracts::tokenize_query_fragments(&needle);
    let query_needs_residual = agent_contracts::query_needs_text_residual(&needle);
    let mut reads = Vec::new();
    for entry in state.external.iter().filter(|entry| {
        crate::index::catalog::kind_has_searchable_body(entry.kind)
            && state
                .catalog
                .is_truncated_search_candidate(entry.item_id, query)
    }) {
        // Raw evidence was excluded by the catalog predicate, so the stored
        // semantic descriptor can be read in place without cloning
        // dependencies/tags for every residual candidate.
        let descriptor_text = searchable_descriptor_text(entry);
        if searchable_text_matches(
            &descriptor_text,
            None,
            &needle,
            &needle_tokens,
            query_needs_residual,
        ) {
            continue;
        }
        if reads.len() >= MAX_STORED_SEARCH_READS {
            return Err(AgentError::InvalidRequest(format!(
                "context search requires more than {MAX_STORED_SEARCH_READS} Stored body reads; refine kind/task/label or use a more specific query"
            )));
        }
        reads.push(StoredSearchRead {
            item_id: entry.item_id,
            expected_checksum: entry.blob_checksum.clone(),
            expected_kind: entry.kind,
            descriptor_text,
        });
    }
    Ok(reads)
}

/// Read a Stored residual with fixed concurrency and retain only ids whose
/// complete body actually satisfies the query. Bodies are released as each
/// read completes; memory is O(plan descriptors + verified ids), never
/// O(history × body size). A missing, corrupt or unreadable planned blob is
/// explicit rather than being misreported as a complete no-match result.
pub(crate) struct StoredSearchVerification {
    pub matched: HashMap<ContextItemId, (Option<String>, ContextKind)>,
    pub read_count: u32,
    pub read_bytes: u64,
}

pub(crate) async fn verify_stored_search_reads(
    dir: &Path,
    plan: Vec<StoredSearchRead>,
    query: &ContextSearchQuery,
) -> AgentResult<StoredSearchVerification> {
    let needle = query.query.trim().to_lowercase();
    let needle_tokens = agent_contracts::tokenize_query_fragments(&needle);
    let query_needs_residual = agent_contracts::query_needs_text_residual(&needle);
    let read_count = plan.len() as u32;
    let mut pending = plan.into_iter();
    let mut reads = tokio::task::JoinSet::new();
    for _ in 0..MAX_STORE_IO_CONCURRENCY {
        let Some(read) = pending.next() else {
            break;
        };
        spawn_stored_search_read(&mut reads, dir.to_path_buf(), read);
    }

    let mut verified = HashMap::new();
    let mut read_bytes = 0_u64;
    while let Some(joined) = reads.join_next().await {
        let (read, result) = joined.map_err(|error| {
            AgentError::Context(format!("context store search read task failed: {error}"))
        })?;
        match result {
            Ok(item) => {
                read_bytes = read_bytes.saturating_add(item.content.len() as u64);
                if item.kind != read.expected_kind
                    || !crate::index::catalog::kind_has_searchable_body(item.kind)
                {
                    return Err(AgentError::Context(format!(
                        "context store search read for {} is corrupt: descriptor kind {:?} does not match searchable body kind {:?}",
                        read.item_id, read.expected_kind, item.kind
                    )));
                }
                if searchable_text_matches(
                    &read.descriptor_text,
                    Some(&item.content),
                    &needle,
                    &needle_tokens,
                    query_needs_residual,
                ) {
                    verified.insert(read.item_id, (read.expected_checksum, read.expected_kind));
                }
            }
            Err(failure) => {
                return Err(AgentError::Context(format!(
                    "context store search read for {} failed: {}",
                    read.item_id,
                    read_failure_name(failure)
                )));
            }
        }
        if let Some(read) = pending.next() {
            spawn_stored_search_read(&mut reads, dir.to_path_buf(), read);
        }
    }
    Ok(StoredSearchVerification {
        matched: verified,
        read_count,
        read_bytes,
    })
}

fn spawn_stored_search_read(
    reads: &mut tokio::task::JoinSet<(StoredSearchRead, Result<ContextItem, StoreReadFailure>)>,
    dir: PathBuf,
    read: StoredSearchRead,
) {
    reads.spawn(async move {
        let result =
            read_item_checked_async(&dir, read.item_id, read.expected_checksum.as_deref()).await;
        (read, result)
    });
}

/// Lazy residual scan for a free-text needle that hit no catalog index
/// key. Candidates are projected one at a time — the bounded heap inside
/// `search_entries` keeps only the best `limit` rows — so memory stays
/// O(limit) instead of cloning every live projection up front.
fn residual_live_candidates(state: &State) -> impl Iterator<Item = ExternalizedContext> + '_ {
    state
        .items
        .iter()
        .filter(|item| item.semantic.is_live())
        .map(project_item)
        .chain(
            state
                .eviction_buffer
                .iter()
                // The retry list owns live in-memory bodies too; a residual
                // free-text scan must not develop a pending-visibility gap.
                .chain(state.pending_externalize_retry.iter())
                .filter(|item| item.semantic.is_live())
                .map(project_item),
        )
        .chain(
            state
                .external
                .iter()
                .filter(|entry| externally_retrievable(entry))
                .cloned()
                .map(prompt_evidence_descriptor),
        )
}

pub(crate) fn catalog_body(state: &State, id: ContextItemId) -> Option<ContextItem> {
    if let Some(index) = state.items.indexes().get(id) {
        let item = &state.items[index];
        return item.semantic.is_live().then(|| item.clone());
    }
    state
        .eviction_buffer
        .iter()
        // Retry-list items keep their in-memory body until a successful
        // write hands ownership to the external map, so they serve reads
        // exactly like warm-buffer bodies.
        .chain(state.pending_externalize_retry.iter())
        .find(|item| item.id == id && item.semantic.is_live())
        .cloned()
}

pub(crate) fn project_search_hit(state: &State, id: ContextItemId) -> Option<ExternalizedContext> {
    if let Some(index) = state.items.indexes().get(id) {
        let item = &state.items[index];
        return item.semantic.is_live().then(|| project_item(item));
    }
    if let Some(item) = state
        .eviction_buffer
        .iter()
        // Same projection as warm items: the retry list still owns the
        // body in memory.
        .chain(state.pending_externalize_retry.iter())
        .find(|item| item.id == id)
    {
        return item.semantic.is_live().then(|| project_item(item));
    }
    state
        .external
        .get(id)
        .filter(|entry| externally_retrievable(entry))
        .cloned()
        .map(prompt_evidence_descriptor)
}

/// 驻留/Warm 条目的检索投影：权威元数据来自 heap，不读 store。
fn project_item(item: &ContextItem) -> ExternalizedContext {
    let entry = ExternalizedContext {
        item_id: item.id,
        task_id: item.task_id,
        scope_id: item.scope_id,
        kind: item.kind,
        scope: item.scope,
        retention: item.retention,
        attention: item.attention,
        semantic: item.semantic,
        context_ref: make_context_ref(item),
        externalized_at_tick: 0,
        last_access_tick: item.last_access_tick,
        residency: item.residency,
        entities: item.entities.clone(),
        tags: item.tags.clone(),
        dependencies: item.dependencies.clone(),
        keep_alive: item.keep_alive,
        lease_until_turn: item.lease_until_turn,
        last_access_gc_epoch: None,
        blob_checksum: None,
        source: item.source.clone(),
        verify_recipe: item.verify_recipe.clone(),
        importance: item.importance,
        relevance: item.relevance,
        created_tick: item.created_tick,
        created_turn: item.created_turn,
        last_access_turn: item.last_access_turn,
        last_selected_turn: item.last_selected_turn,
        access_count: item.access_count,
        last_access_signal: AccessSignal::None,
        search_reinforce_count: 0,
        gc_generation: item.gc_generation,
        evicted_at_tick: item.evicted_at_tick,
        file_path: item.file_path.clone(),
        file_revision: item.file_revision.clone(),
        file_start_line: item.file_start_line,
        file_end_line: item.file_end_line,
    };
    prompt_evidence_descriptor(entry)
}

/// Prompt/search/inspect identity for raw evidence. Decision / Constraint /
/// Error keep their stored summaries; tool/file bodies become path@rev so
/// retrieval cards do not dump stdout or file text. The store map still
/// keeps the 120-char residual for GC classification of unsourced replay.
pub(crate) fn prompt_evidence_descriptor(mut entry: ExternalizedContext) -> ExternalizedContext {
    if let Some(summary) = crate::item::raw_evidence_identity(
        entry.kind,
        entry.file_path.as_deref(),
        entry.file_revision.as_deref(),
    ) {
        entry.entities = entry
            .file_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(|path| vec![path.to_string()])
            .unwrap_or_default();
        entry.context_ref.summary = summary;
    }
    entry
}

/// Rank and cap owned candidate projections. Memory stays O(limit): the
/// heap holds at most `limit` rows and every non-surviving candidate is
/// dropped as soon as it loses.
///
/// Entity/label/path identity keeps case-insensitive substring matching.
/// Bounded summaries and semantic bodies require every exact query
/// token; short/CJK shapes use explicit fragment-aware residual verification. Thus
/// candidate recall survives verification without making arbitrary ASCII
/// mid-token fragments part of semantic-body search.
pub(crate) fn search_entries(
    entries: impl IntoIterator<Item = ExternalizedContext>,
    query: &agent_contracts::ContextSearchQuery,
) -> Vec<ExternalizedContext> {
    search_entries_with(entries, query, None, None)
}

/// 与 [`search_entries`] 相同的排序与校验，另带一个可选的全文读取，
/// 仅供召回不完整时的残差通道使用：投影摘要有界，深正文关键词只有
/// 对条目真实内容校验才能确认。
pub(crate) fn search_entries_with(
    entries: impl IntoIterator<Item = ExternalizedContext>,
    query: &agent_contracts::ContextSearchQuery,
    body_of: Option<&dyn Fn(ContextItemId) -> Option<String>>,
    verified_body: Option<&dyn Fn(ContextItemId) -> bool>,
) -> Vec<ExternalizedContext> {
    let needle = query.query.trim().to_lowercase();
    let limit = if query.limit == 0 { 16 } else { query.limit };
    if limit == 0 {
        return Vec::new();
    }

    // Query tokens are not clipped to the document-index budget: final AND
    // verification must include every token admitted by the 256-char boundary.
    let needle_tokens = agent_contracts::tokenize_query_fragments(&needle);
    let query_needs_residual = agent_contracts::query_needs_text_residual(&needle);
    let exact_ref = ContextItemId::parse_ref(query.query.trim()).ok();
    let mut haystack = String::new();

    // A max-heap of the `limit` *best* matches so far: the peek is the
    // current worst kept, and a better candidate (smaller under
    // `SearchEntry::cmp`, which is the ascending order the old full sort
    // produced) evicts it, so the heap never grows past `limit` regardless
    // of the store's history size. `SearchEntry::cmp` reproduces the
    // previous full sort exactly (entity matches first, then recency, then
    // externalization order, then id).
    let mut top: BinaryHeap<SearchEntry> = BinaryHeap::with_capacity(limit.min(64));
    for entry in entries {
        if !externally_retrievable(&entry) {
            continue;
        }
        if let Some(kind) = query.kind
            && entry.kind != kind
        {
            continue;
        }
        if let Some(scope) = query.scope
            && entry.scope != scope
        {
            continue;
        }
        if let Some(task) = query.task_id
            && entry.task_id != Some(task)
        {
            continue;
        }
        if let Some(label) = query.label.as_deref() {
            let needle = label.to_lowercase();
            if !entry
                .tags
                .iter()
                .any(|tag| tag.as_str().to_lowercase() == needle)
            {
                continue;
            }
        }
        let entity_match = entry
            .entities
            .iter()
            .any(|entity| entity.to_lowercase().contains(&needle));
        let path_match = entry
            .file_path
            .as_deref()
            .is_some_and(|path| path.to_lowercase().contains(&needle));
        let label_match = entry
            .tags
            .iter()
            .any(|tag| tag.as_str().to_lowercase().contains(&needle));
        let ref_match = exact_ref == Some(entry.item_id);
        if !needle.is_empty() && !entity_match && !path_match && !label_match && !ref_match {
            // Identity fields keep their explicit substring semantics above.
            // Summary/semantic bodies use exact word tokens; short/CJK
            // shapes take the explicit bounded substring-residual path.
            let stored_body_verified = verified_body.is_some_and(|matches| matches(entry.item_id));
            if !stored_body_verified {
                haystack.clear();
                append_searchable_descriptor(&mut haystack, &entry);
                let body = if crate::index::catalog::kind_has_searchable_body(entry.kind) {
                    body_of.and_then(|body_of| body_of(entry.item_id))
                } else {
                    None
                };
                if !searchable_text_matches(
                    &haystack,
                    body.as_deref(),
                    &needle,
                    &needle_tokens,
                    query_needs_residual,
                ) {
                    continue;
                }
            }
        }
        let candidate = SearchEntry {
            entity_match: entity_match || path_match,
            last_access_tick: entry.last_access_tick,
            externalized_at_tick: entry.externalized_at_tick,
            id: entry.item_id,
            entry,
        };
        if top.len() < limit {
            top.push(candidate);
        } else if candidate.cmp(top.peek().expect("non-empty under the guard")) == Ordering::Less {
            top.pop();
            top.push(candidate);
        }
    }
    let mut rows: Vec<SearchEntry> = top.into_vec();
    rows.sort();
    rows.into_iter().map(|row| row.entry).collect()
}

fn searchable_descriptor_text(entry: &ExternalizedContext) -> String {
    let mut text = String::new();
    append_searchable_descriptor(&mut text, entry);
    text
}

fn append_searchable_descriptor(text: &mut String, entry: &ExternalizedContext) {
    for entity in &entry.entities {
        text.push_str(entity);
        text.push(' ');
    }
    if let Some(path) = entry.file_path.as_deref() {
        text.push_str(path);
        text.push(' ');
    }
    for tag in &entry.tags {
        text.push_str(tag.as_str());
        text.push(' ');
    }
    text.push_str(&entry.context_ref.summary);
}

/// Match exact word tokens across bounded descriptors and semantic bodies.
/// Queries whose word boundaries cannot be indexed use bounded residuals:
/// short ASCII fragments remain exact tokens and CJK fragments use substring. Entity/label/path substring matching
/// happens before this helper. `body` is present only for semantic context
/// kinds; raw Tool/File evidence never reaches this helper as a body.
fn searchable_text_matches(
    descriptor: &str,
    body: Option<&str>,
    needle: &str,
    needle_tokens: &[String],
    query_needs_residual: bool,
) -> bool {
    let descriptor = descriptor.to_lowercase();
    let body = body.map(str::to_lowercase);
    if query_needs_residual
        && (descriptor.contains(needle)
            || body.as_deref().is_some_and(|body| body.contains(needle)))
    {
        return true;
    }
    let mut text = String::with_capacity(
        descriptor
            .len()
            .saturating_add(body.as_deref().map(str::len).unwrap_or_default())
            .saturating_add(1),
    );
    text.push_str(&descriptor);
    if let Some(body) = body {
        text.push(' ');
        text.push_str(&body);
    }
    all_query_fragments_match(&text, needle_tokens)
}

/// Stream document tokens without the inverted index's 64-token cap. This
/// avoids allocating an O(body tokens) vector. ASCII fragments, including a
/// one-character residual fragment, require an exact document token; non-ASCII
/// fragments use substring matching because this tokenizer has no sound CJK
/// word boundary model.
fn all_query_fragments_match(text: &str, query_tokens: &[String]) -> bool {
    if query_tokens.is_empty() {
        return false;
    }
    let substring_mode: Vec<bool> = query_tokens
        .iter()
        .map(|query| agent_contracts::query_fragment_uses_substring(query))
        .collect();
    let mut matched: Vec<bool> = query_tokens
        .iter()
        .zip(&substring_mode)
        .map(|(query, substring)| *substring && text.contains(query))
        .collect();
    let mut remaining = matched.iter().filter(|matched| !**matched).count();
    if remaining == 0 {
        return true;
    }
    let mut current = String::new();
    let check = |token: &str, matched: &mut [bool], remaining: &mut usize| {
        if token.is_empty() {
            return;
        }
        for (index, query) in query_tokens.iter().enumerate() {
            if !matched[index] && !substring_mode[index] && token == query {
                matched[index] = true;
                *remaining -= 1;
            }
        }
    };
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            current.extend(ch.to_lowercase());
        } else if !current.is_empty() {
            check(&current, &mut matched, &mut remaining);
            if remaining == 0 {
                return true;
            }
            current.clear();
        }
    }
    check(&current, &mut matched, &mut remaining);
    remaining == 0
}

/// One search hit under its ranking key, so the bounded heap can order by
/// the exact same comparison the previous full sort used: entity matches
/// first, then recency, then externalization order, then id (ascending).
/// `ContextItemId` itself is not `Ord`; the id's `Uuid` is.
struct SearchEntry {
    entity_match: bool,
    last_access_tick: u64,
    externalized_at_tick: u64,
    id: ContextItemId,
    entry: ExternalizedContext,
}

impl PartialEq for SearchEntry {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for SearchEntry {}

impl PartialOrd for SearchEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SearchEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .entity_match
            .cmp(&self.entity_match)
            .then_with(|| other.last_access_tick.cmp(&self.last_access_tick))
            .then_with(|| other.externalized_at_tick.cmp(&self.externalized_at_tick))
            .then_with(|| self.id.0.cmp(&other.id.0))
    }
}

/// Whether an external-map entry may be exposed through the model-facing
/// retrieval surface. Semantic death is terminal regardless of physical
/// residency: the store retains dead entries for audit/storage GC, but they
/// must not be searchable, inspectable or fetchable back into model context.
pub(crate) fn externally_retrievable(entry: &ExternalizedContext) -> bool {
    entry.semantic.is_live()
}

/// Build the lightweight external-map entry for an item just written to the
/// store. The entry keeps the item's entity signature and dependency edges
/// so recall and Storage GC can decide *without* reading the file: recall
/// pre-filters on `entities` in memory, and Storage GC runs a reachability
/// closure over `dependencies` (resident heap, warm buffer and external
/// entries alike). `blob_checksum` is the hash captured at write time so
/// the startup reconcile can detect corruption.
pub(crate) fn to_external_entry(
    item: &ContextItem,
    context_ref: ContextRef,
    now_tick: u64,
    gc_epoch: u64,
    blob_checksum: Option<String>,
) -> ExternalizedContext {
    ExternalizedContext {
        item_id: item.id,
        task_id: item.task_id,
        scope_id: item.scope_id,
        kind: item.kind,
        scope: item.scope,
        retention: item.retention,
        attention: item.attention,
        semantic: item.semantic,
        context_ref,
        externalized_at_tick: now_tick,
        last_access_tick: now_tick,
        residency: ContextResidency::Cold,
        entities: item.entities.clone(),
        tags: item.tags.clone(),
        dependencies: item.dependencies.clone(),
        keep_alive: item.keep_alive,
        lease_until_turn: item.lease_until_turn,
        last_access_gc_epoch: Some(gc_epoch),
        blob_checksum,
        // 来源权威随条目一起外部化：检索/审查能看到条目来自哪里，
        // 无需读 store 文件；admit/fetch 的权威校验以此为前提。
        source: item.source.clone(),
        // 验证配方关联随条目外部化：外置错误仍只能被同配方成功终结。
        verify_recipe: item.verify_recipe.clone(),
        // 完整保留打分/时钟/世代权威元数据：外部化只搬运 body 到 store，
        // 权威元数据不得降级（inspect 如实投影，recall 后从原值继续）。
        importance: item.importance,
        relevance: item.relevance,
        created_tick: item.created_tick,
        created_turn: item.created_turn,
        last_access_turn: item.last_access_turn,
        last_selected_turn: item.last_selected_turn,
        access_count: item.access_count,
        // 外部化开一段新的 stored 生命：search 饱和从 0 计。驻留期的
        // ack 已经写在 last_selected_turn / access_count 上。
        last_access_signal: agent_contracts::AccessSignal::None,
        search_reinforce_count: 0,
        gc_generation: item.gc_generation,
        evicted_at_tick: item.evicted_at_tick,
        file_path: item.file_path.clone(),
        file_revision: item.file_revision.clone(),
        file_start_line: item.file_start_line,
        file_end_line: item.file_end_line,
    }
}

/// The outcome of removing one store file. `Deleted` means the file is
/// gone; `NotFound` means it was already gone. Any other IO condition is an
/// *error* — the caller must keep the in-memory entry and surface it,
/// because mistaking a permission/disk failure for "the file is gone" would
/// drop the metadata while the content still exists.
#[derive(Debug)]
pub(crate) enum DeleteOutcome {
    Deleted,
    NotFound,
}

/// Delete one store file; the caller is responsible for removing the
/// in-memory entry only on `Deleted`/`NotFound`. Real IO errors propagate.
#[cfg(test)]
fn delete_file(dir: &Path, item_id: ContextItemId) -> Result<DeleteOutcome, std::io::Error> {
    let path = file_path(dir, item_id);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(DeleteOutcome::Deleted),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DeleteOutcome::NotFound),
        Err(e) => Err(e),
    }
}

/// A candidate for the conservative Storage GC, with the reason it is
/// eligible.
fn storage_candidate(
    entry: &ExternalizedContext,
    now_tick: u64,
    storage_ttl_ticks: u64,
    referenced: bool,
) -> Option<String> {
    if !entry.semantic.is_dead() {
        return None;
    }
    // Pinned and durable outcomes are never deleted by Storage GC.
    if matches!(
        entry.retention,
        ContextRetention::Pinned | ContextRetention::Durable
    ) {
        return None;
    }
    // Nothing may reference the entry anymore (strong dependency edges from
    // the resident heap, the warm buffer or the externalize-retry list).
    if referenced {
        return None;
    }
    let age = now_tick.saturating_sub(entry.externalized_at_tick);
    if age < storage_ttl_ticks {
        return None;
    }
    Some(format!(
        "semantically dead ({:?}), retention {:?}, no references, external for {age} ticks >= storage TTL {storage_ttl_ticks}",
        entry.semantic, entry.retention
    ))
}

/// CTX-7（R2-05）：把 store blob 读回的字节与*当前 owner 元数据*合并。
///
/// blob 只对「这条正文是什么」有权威：id、content、kind、内容派生的实体
/// 签名、依赖边、文件身份与不可变的创建时钟。其余一切「这条正文现在在
/// 哪里、处于什么状态」都由内存里的 external entry 权威拥有——scope close
/// 的提升只重打 entry（磁盘 blob 留着外置时的旧快照），语义终结也只落在
/// entry 上，所以读回 blob 绝不能让旧 scope/retention 覆盖之后的提升，
/// 也不能由 blob 的 Live 覆盖 owner 的终态。tags 取并集：tags 只增不减，
/// 旧 checkpoint 行的 entry 侧缺省列表不得抹掉 blob 里的真实标签（包括
/// 旧的生命周期标签——保留它是防复活的证据）。调用方必须已通过 checksum
/// 或 id 校验 blob 归属；本合并不替换内容，只合并元数据。
pub(crate) fn reattach_owner_metadata(
    entry: &ExternalizedContext,
    mut item: ContextItem,
) -> ContextItem {
    debug_assert_eq!(item.id, entry.item_id, "owner merge pairs id to id");
    item.task_id = entry.task_id;
    item.scope = entry.scope;
    // CTX-10（R3-02）：entry 的 scope_id 在两个方向上都是当前 owner 事实——
    // Some 是提升后的重打，None 是 owner 的*显式释放*（链条已退休，blob 的
    // 旧印章不得把退休 scope 当成悬空引用带回工作集）。pre-scope 时代的
    // 旧 checkpoint 行（entry 缺省 None 覆盖带印章的 blob）由此降级为
    // task_id 的 legacy 推断——那是整个引擎已视为一等公民的路径，绝不产生
    // 悬空引用。
    item.scope_id = entry.scope_id;
    item.retention = entry.retention;
    item.attention = entry.attention;
    item.semantic = entry.semantic;
    let mut tags = entry.tags.clone();
    for tag in &item.tags {
        if !tags.contains(tag) {
            tags.push(tag.clone());
        }
    }
    item.tags = tags;
    item.keep_alive = entry.keep_alive;
    item.lease_until_turn = entry.lease_until_turn;
    item.residency = entry.residency;
    item.importance = entry.importance;
    item.relevance = entry.relevance;
    item.last_access_tick = entry.last_access_tick;
    item.last_access_turn = entry.last_access_turn;
    item.last_selected_turn = entry.last_selected_turn;
    item.access_count = entry.access_count;
    item.evicted_at_tick = entry.evicted_at_tick;
    item.gc_generation = entry.gc_generation;
    item
}

/// Phase 1 of the conservative Storage GC (under the state lock): decide
/// which store entries are deletable and why. Pure in-memory — reachability
/// closure over the reference graph, then retention/semantic/TTL checks —
/// so the plan itself never touches the disk.
///
/// Reachability is a closure over *strong* edges only. `SharesEntities` is
/// weak affinity (auto-minted from entity overlap at ingest) and is never a
/// permanent-delete guard: two stored facts sharing a topic must not pin
/// each other's terminal history forever. Roots are:
///
/// - the strong-edge targets of resident/warm items (a live working-set
///   member's deliberate citation), including items waiting in the
///   externalize-retry list — a pending owner still owns its citations,
///   and deleting the evidence it references would break the retry itself;
/// - every non-deletable stored record itself — Live, Pinned or Durable
///   records are never candidates, and their strong edges must keep their
///   evidence targets alive even when nothing resident references the
///   record (a Live stored fact citing a terminal evidence file must not
///   lose that file to permanent deletion).
///
/// From any referenced record the closure traverses strong edges only, so
/// external -> external chains survive exactly when each hop is a strong
/// citation.
///
/// B2: the closure only sees edges of *installed* entries. A pending spill
/// row is a live owner whose metadata — and therefore whose outgoing strong
/// edges — is not in memory, so callers pass the typed hydration outcome and
/// `metadata.complete == false` whenever the drain left rows unread. T4: the
/// outcome also carries *why* (budget spent, hot cap, transient read
/// failures) and the unread remainder, which the report names. The three
/// rules:
/// - a pending owner is not an ownerless entry;
/// - recovery-root completeness is not metadata/dependency completeness;
/// - while completeness is unknown, irreversible deletion defers.
pub(crate) fn plan_storage_gc(
    state: &State,
    config: &SimpleContextConfig,
    now_tick: u64,
    protected_recovery_roots: &[ContextItemId],
    roots_complete: bool,
    metadata: crate::engine::HydrationOutcome,
) -> StorageGcPlan {
    fn non_deletable(entry: &ExternalizedContext) -> bool {
        !entry.semantic.is_dead()
            || matches!(
                entry.retention,
                ContextRetention::Pinned | ContextRetention::Durable
            )
    }

    let mut referenced: std::collections::HashSet<ContextItemId> = state
        .items
        .iter()
        .chain(state.eviction_buffer.iter())
        .chain(state.pending_externalize_retry.iter())
        .flat_map(|item| {
            item.dependencies
                .iter()
                .filter(|edge| edge.kind.protects_storage())
                .map(|edge| edge.target)
        })
        .collect();
    // W03: retained checkpoints' recovery roots join the strong-reference
    // root set at every deletion entry, so a still-restorable checkpoint's
    // evidence survives task-completion GC exactly as it survives
    // reconcile. The frontier walk below protects their citation closure.
    referenced.extend(protected_recovery_roots.iter().copied());
    // Root the retained record itself before walking its citations. In
    // particular, a dead record kept by StorageRequired still owns evidence.
    // A worklist visits each edge once; repeated whole-map scans are quadratic
    // on a reverse-ordered chain of historical records.
    for entry in &state.external {
        let anchor_required = state.anchor_roots.iter().any(|claim| {
            claim.strength.requires_storage()
                && crate::engine::anchor_claim_matches_entry(claim, entry)
        });
        if non_deletable(entry) || anchor_required {
            referenced.insert(entry.item_id);
        }
    }
    let mut frontier: Vec<_> = referenced.iter().copied().collect();
    while let Some(id) = frontier.pop() {
        let Some(entry) = state.external.get(id) else {
            continue;
        };
        for edge in &entry.dependencies {
            if edge.kind.protects_storage() && referenced.insert(edge.target) {
                frontier.push(edge.target);
            }
        }
    }

    let mut anchor_roots_protected = 0usize;
    let mut anchor_root_protections = Vec::new();
    // W03/B2: an incomplete root enumeration cannot prove there is no
    // retained owner, and unread pending metadata cannot prove there is no
    // unreferenced candidate — both defer every deletion rather than wrap a
    // read failure into a false all-orphan verdict.
    let deletion_permitted = roots_complete && metadata.complete;
    let candidates = if deletion_permitted {
        state
            .external
            .iter()
            .filter_map(|entry| {
                // TaskAnchor 的 StorageRequired 声明：活跃任务声称这条证据
                // 必须永久保留，storage GC 不把它列入候选（任务权威 > TTL）。
                if let Some(claim) = state.anchor_roots.iter().find(|claim| {
                    claim.strength.requires_storage()
                        && crate::engine::anchor_claim_matches_entry(claim, entry)
                }) {
                    anchor_roots_protected += 1;
                    if anchor_root_protections.len() < agent_contracts::MAX_ANCHOR_ROOT_CLAIMS
                        && !anchor_root_protections.iter().any(
                            |existing: &agent_contracts::AnchorRootProtection| {
                                existing.item_ref == claim.item_ref
                                    && existing.source_field_id == claim.source_field_id
                            },
                        )
                    {
                        anchor_root_protections.push(claim.into());
                    }
                    return None;
                }
                storage_candidate(
                    entry,
                    now_tick,
                    config.storage_ttl_ticks,
                    referenced.contains(&entry.item_id),
                )
                .map(|reason| (entry.item_id, reason))
            })
            .collect()
    } else {
        Vec::new()
    };
    StorageGcPlan {
        candidates,
        anchor_roots_protected,
        anchor_root_protections,
        deletion_deferred: !deletion_permitted,
        deletion_deferred_because_metadata: !metadata.complete,
        deletion_deferred_metadata_remaining: metadata.remaining,
    }
}

/// The Storage GC plan: which entries to delete and why (for the report).
pub(crate) struct StorageGcPlan {
    pub(crate) candidates: Vec<(ContextItemId, String)>,
    /// Entries kept this pass because a `StorageRequired` anchor root
    /// claim protects them.
    pub(crate) anchor_roots_protected: usize,
    pub(crate) anchor_root_protections: Vec<agent_contracts::AnchorRootProtection>,
    /// W03/B2: an enumeration was incomplete (retained roots, or unread
    /// pending metadata) — the pass deliberately deleted nothing and the
    /// report must say so.
    pub(crate) deletion_deferred: bool,
    /// B2: the deferral was caused by unread pending spill metadata (as
    /// opposed to an incomplete retained-root enumeration), so the report
    /// names the actual cause.
    pub(crate) deletion_deferred_because_metadata: bool,
    /// T4: how many pending spill rows the hydration drain left unread when
    /// it stopped (typed budget/cap/read-failure remainder), so the report
    /// states the resumable amount instead of a bare "incomplete".
    pub(crate) deletion_deferred_metadata_remaining: usize,
}

/// Phase 2 (no lock held): remove the planned store files. Real IO errors
/// keep their entries — degraded storage is surfaced, not silently treated
/// as "already deleted". Deletions run concurrently (the phase holds no
/// lock, so parallel `remove_file` calls shrink the lock-free window to
/// the slowest single deletion instead of the sum).
pub(crate) async fn run_storage_io(
    dir: &Path,
    plan: &StorageGcPlan,
) -> Vec<(ContextItemId, Result<DeleteOutcome, std::io::Error>)> {
    if plan.candidates.is_empty() {
        return Vec::new();
    }
    let wanted: HashSet<_> = plan.candidates.iter().map(|(id, _)| *id).collect();
    let mut versions: HashMap<ContextItemId, Vec<PathBuf>> = HashMap::new();
    let scan = async {
        let mut entries = match tokio::fs::read_dir(dir).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        while let Some(entry) = entries.next_entry().await? {
            if let Some((id, _)) = entry.file_name().to_str().and_then(parse_body_name)
                && wanted.contains(&id)
            {
                versions.entry(id).or_default().push(entry.path());
            }
        }
        Ok::<_, std::io::Error>(())
    }
    .await;
    if let Err(error) = scan {
        return wanted
            .into_iter()
            .map(|id| {
                (
                    id,
                    Err(std::io::Error::new(error.kind(), error.to_string())),
                )
            })
            .collect();
    }
    // Bounded concurrency like every other store IO phase: a store with
    // many candidates must not pile up one task per candidate before the
    // first join.
    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_STORE_IO_CONCURRENCY));
    let mut tasks = tokio::task::JoinSet::new();
    for (item_id, _) in &plan.candidates {
        let item_id = *item_id;
        let paths = versions.remove(&item_id).unwrap_or_default();
        let dir = dir.to_path_buf();
        let semaphore = std::sync::Arc::clone(&semaphore);
        let permit = semaphore.acquire_owned().await.expect("semaphore");
        tasks.spawn(async move {
            let _permit = permit;
            let outcome = async {
                let mut deleted = false;
                for path in paths {
                    match tokio::fs::remove_file(path).await {
                        Ok(()) => deleted = true,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                }
                if deleted {
                    sync_published_directory(&dir).await?;
                }
                Ok(if deleted {
                    DeleteOutcome::Deleted
                } else {
                    DeleteOutcome::NotFound
                })
            }
            .await;
            (item_id, outcome)
        });
    }
    let mut results = Vec::with_capacity(plan.candidates.len());
    while let Some(joined) = tasks.join_next().await {
        // `remove_file` returns a `Result`, so a `JoinError` here is
        // unreachable in practice (no panic path); if one ever fires, that
        // entry simply stays in the in-memory map, which is the same
        // conservative outcome as an IO error.
        if let Ok((item_id, outcome)) = joined {
            results.push((item_id, outcome));
        }
    }
    results
}

/// Phase 3 (under a fresh lock): apply the IO results to the external map
/// and build the report. Deleted/NotFound drop their entries; IO errors
/// keep them; non-candidates are untouched.
///
/// R3 (2026-09-14 review): the commit applies exactly the outcomes the IO
/// phase proved — nothing else. A pass with no proven deletion (no
/// candidates, a deferred pass, or every candidate hitting a real IO error)
/// makes NO structural change: the map, its recorded card claims and its
/// catalog-dirty marks stay exactly as they were. The old take_all →
/// replace_all round-trip cleared every card claim and forced a full
/// catalog rebuild on every pass, so even a no-op GC made the next capture
/// re-serialize metadata nobody had changed.
pub(crate) fn commit_storage_gc(
    state: &mut State,
    plan: StorageGcPlan,
    io: Vec<(ContextItemId, Result<DeleteOutcome, std::io::Error>)>,
) -> StorageGcReport {
    let outcomes: std::collections::HashMap<_, _> = io.into_iter().collect();
    let mut report = StorageGcReport::default();

    // One row per proven outcome, in candidate order (= externalization
    // order, deterministic). An entry may only leave the map through the
    // named `remove_ids`, which retires its card claim and marks it
    // catalog-dirty in the same step; survivors keep both.
    let mut deleted_ids: Vec<ContextItemId> = Vec::new();
    for (item_id, reason) in plan.candidates {
        let Some(entry) = state.external.get(item_id) else {
            // Not owned by the map anymore (a concurrent structural change
            // between plan and commit): there is nothing to delete or keep.
            continue;
        };
        let uri = entry.context_ref.uri.clone();
        match outcomes.get(&item_id) {
            Some(Ok(DeleteOutcome::Deleted | DeleteOutcome::NotFound)) => {
                deleted_ids.push(item_id);
                report.reasons.push(format!("deleted {uri} ({reason})"));
            }
            Some(Err(e)) => {
                // Real IO failure: keep the entry and its metadata. The
                // content still exists on disk; deleting the reference would
                // orphan it silently.
                report.io_errors += 1;
                report
                    .reasons
                    .push(format!("kept {uri}: storage IO error: {e} ({reason})"));
            }
            // No outcome for this candidate: nothing was proven, the entry
            // stays — the same conservative outcome as an IO error.
            None => {}
        }
    }
    let removed = state.external.remove_ids(&deleted_ids);
    state.gc_storage_deleted_total += removed as u64;
    report.deleted = removed;
    report.scanned = state.external.len() + report.deleted;
    report.anchor_roots_protected = plan.anchor_roots_protected;
    report.anchor_root_protections = plan.anchor_root_protections;
    // W03/B2: an incomplete enumeration deferred every deletion. The report
    // names the actual cause: unread pending spill metadata (dependency
    // edges unknown) or an incomplete retained-root enumeration. T4: the
    // metadata cause states the resumable remainder — these rows stay queued
    // and the next pass pages them in.
    if plan.deletion_deferred {
        report
            .reasons
            .push(if plan.deletion_deferred_because_metadata {
                format!(
                    "deletion deferred: {} pending spill row(s) unread — owners and dependency \
                     edges are not fully visible; the next pass resumes the drain",
                    plan.deletion_deferred_metadata_remaining
                )
            } else {
                "deletion deferred: retained-checkpoint recovery roots are incomplete".into()
            });
    }
    // Explainable reason rows are a bounded collector; the typed counters
    // above remain the authoritative totals.
    report.reasons_truncated =
        crate::engine::truncate_report_rows(&mut report.reasons, crate::engine::MAX_REPORT_ROWS);
    report
}

/// Sync composition of the Storage GC, used by tests (which hold `&mut
/// State` directly). The engine uses the async plan/io/commit split so the
/// state lock is never held across disk IO.
#[cfg(test)]
pub(crate) fn run_storage_gc(
    state: &mut State,
    config: &SimpleContextConfig,
    now_tick: u64,
) -> StorageGcReport {
    let plan = plan_storage_gc(
        state,
        config,
        now_tick,
        &[],
        true,
        crate::engine::HydrationOutcome::complete(),
    );
    let dir = store_dir(config);
    let io = plan
        .candidates
        .iter()
        .map(|(item_id, _)| (*item_id, delete_file(&dir, *item_id)))
        .collect();
    commit_storage_gc(state, plan, io)
}

/// Whether a semantically dead item may still be recalled. Only `Cold`
/// entries get a second chance via hot-entity matches; `External` entries
/// exist as references only.
pub(crate) fn recallable(entry: &ExternalizedContext) -> bool {
    entry.residency == ContextResidency::Cold
}

/// Age `Cold` entries toward `External` after the configured number of full
/// GC *generations* without access. The unit is `gc_epoch`, which only a
/// full GC pass increments — comparing against the tick counter would let
/// unrelated runtime activity (ingest, maintain, materialize) age entries
/// out without a single GC pass having run. Entries restored from
/// pre-epoch checkpoints (`last_access_gc_epoch == None`) start fresh at
/// the current epoch instead of aging out instantly.
pub(crate) fn age_external_entries(
    state: &mut State,
    config: &SimpleContextConfig,
    gc_epoch: u64,
) -> usize {
    state.external.age_entries_bounded(
        config.gc_external_ttl_generations as u64,
        gc_epoch,
        &mut state.gc_cursor.stored,
        config.gc_work_batch.max(1),
    )
}

/// Whether the store can provide a read path (used by recall).
pub(crate) fn store_ready(config: &SimpleContextConfig) -> bool {
    store_dir(config).exists()
}

// ---------------------------------------------------------------------------
// Startup reconcile: bring the on-disk blob directory back in line with the
// external map after a crash or an interrupted IO phase. Every formal blob
// gets exactly one owner; uncertain state is quarantined, never ignored.
// ---------------------------------------------------------------------------

/// What one blob became, decided without the state lock. The plan/io/commit
/// split mirrors the GC: the lock is never held across disk IO.
#[derive(Default)]
pub(crate) struct ReconcileIo {
    /// Valid, ownerless blobs whose content should re-enter the map
    /// (item + the checksum captured from the file).
    pub(crate) rebuilt_candidates: Vec<(ContextItem, String)>,
    pub(crate) scanned: usize,
    pub(crate) deleted_stale: usize,
    pub(crate) quarantined: usize,
    /// External-map ids whose owned blob was *successfully* moved to
    /// quarantine. The commit phase retires these owner entries so the map
    /// never advertises a blob that no longer exists. A quarantine that
    /// failed (rename error) must NOT land here: the blob still sits on its
    /// formal path, so retiring the owner would let the next scan re-own the
    /// rejected file as a fresh baseline.
    pub(crate) owner_quarantined_ids: Vec<ContextItemId>,
    pub(crate) temp_cleaned: usize,
    /// CTX-9 残余：清扫掉的孤儿外置元数据卡片数。
    pub(crate) external_cards_removed: usize,
    pub(crate) io_errors: usize,
    pub(crate) reasons: Vec<String>,
    /// Item ids seen as `.json` files this scan (whatever their fate:
    /// kept, quarantined, or deleted as stale). Used to report map-owned
    /// ids whose blob is missing — a dangling owner, surfaced as a reason
    /// row instead of silence.
    pub(crate) seen_ids: std::collections::HashSet<ContextItemId>,
}

/// Plain reconcile: no recovery roots to protect (startup and tests).
#[cfg(test)]
pub(crate) async fn run_reconcile_io(
    dir: &Path,
    map_checksums: &HashMap<ContextItemId, Option<String>>,
    resident_ids: &HashSet<ContextItemId>,
) -> ReconcileIo {
    run_reconcile_io_protecting(
        dir,
        map_checksums,
        resident_ids,
        &HashSet::new(),
        &[],
        true,
        true,
    )
    .await
}

/// Phase 2 of the reconcile (no lock held): scan the store directory, read
/// every formal blob, and classify it. `map_checksums` is the id -> owned
/// checksum snapshot taken under the lock; `resident_ids` is the heap +
/// warm-buffer id snapshot. `protected` carries strong recovery roots from
/// still-retained, still-restorable checkpoints: a blob for one of those
/// ids must never be deleted by this pass even when the current view sees
/// the same id as resident — the older snapshot's restore promise outlives
/// the newer one's residency (R03). Blobs the map owns are kept when their
/// checksum matches; corrupt / id-mismatched blobs are moved to
/// `quarantine/`; abandoned `.tmp` files are removed.
///
/// B2: `metadata_complete` is false when the caller's hydration drain left
/// pending spill rows unread. Each such row is a live owner (pending owner
/// is not ownerless) whose state this scan cannot see, so the irreversible
/// deletion branches — the stale-duplicate sweep and the orphan-card sweep
/// — defer with their own reason rows instead of turning a read failure
/// into a deletion.
///
/// G1: `pending_card_ids` is the pending-cold part of the logical owner
/// snapshot — ids whose `(id, card hash)` row is queued in
/// `pending_external_cards`. A blob (or card) for one of those ids is
/// owned: it is kept and never re-adopted, because unread cold metadata
/// means "details unknown", never "ownerless". Re-adopting it would leave
/// the id owned twice (hot entry + pending placement) and push the hot
/// directory past its fixed caps, and a blob-rebuilt entry would silently
/// replace the version the cold card captured.
pub(crate) async fn run_reconcile_io_protecting(
    dir: &Path,
    map_checksums: &HashMap<ContextItemId, Option<String>>,
    resident_ids: &HashSet<ContextItemId>,
    pending_card_ids: &HashSet<ContextItemId>,
    protected: &[ContextItemId],
    roots_complete: bool,
    metadata_complete: bool,
) -> ReconcileIo {
    let protected: HashSet<ContextItemId> = protected.iter().copied().collect();
    let mut io = ReconcileIo::default();
    let mut seen_owned = HashSet::new();
    let mut orphan_versions: HashMap<ContextItemId, (usize, Option<(ContextItem, String)>)> =
        HashMap::new();
    let quarantine_dir = dir.join("quarantine");

    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return io,
        Err(e) => {
            io.io_errors += 1;
            io.reasons.push(format!("store dir unreadable: {e}"));
            return io;
        }
    };

    while let Some(entry) = entries.next_entry().await.unwrap_or_else(|e| {
        io.io_errors += 1;
        io.reasons.push(format!("store dir read error: {e}"));
        None
    }) {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        // Abandoned temp file: the atomic write never reached its rename.
        if name.ends_with(".tmp") {
            match tokio::fs::remove_file(&path).await {
                Ok(()) => {
                    io.temp_cleaned += 1;
                    io.reasons
                        .push(format!("removed abandoned temp file {name}"));
                }
                Err(e) => {
                    io.io_errors += 1;
                    io.reasons.push(format!("could not remove {name}: {e}"));
                }
            }
            continue;
        }
        if !name.ends_with(".json") {
            continue;
        }
        io.scanned += 1;

        // The file name must parse as the id it claims to hold.
        let Some((item_id, version)) = parse_body_name(&name) else {
            quarantine(
                &quarantine_dir,
                &path,
                &name,
                &mut io,
                "file name is not an item id",
            )
            .await;
            continue;
        };
        let current_owner = map_checksums.get(&item_id).is_some_and(|expected| {
            match (expected.as_deref(), version) {
                (Some(expected), Some(version)) => expected == version,
                (Some(expected), None) => !is_body_version(expected),
                (None, None) => true,
                (None, Some(_)) => false,
            }
        });
        if current_owner {
            seen_owned.insert(item_id);
        }
        io.seen_ids.insert(item_id);
        let bytes = match read_bounded_blob(&path).await {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                let moved = quarantine(
                    &quarantine_dir,
                    &path,
                    &name,
                    &mut io,
                    &format!("oversized blob: {e}"),
                )
                .await;
                // Retire the owner only when the blob actually moved; a
                // failed quarantine keeps the owner so the next scan sees
                // the same rejection instead of a re-ownable orphan.
                if moved && current_owner {
                    io.owner_quarantined_ids.push(item_id);
                }
                continue;
            }
            Err(e) => {
                io.io_errors += 1;
                io.reasons.push(format!("unreadable blob {name}: {e}"));
                continue;
            }
        };
        let checksum = if version.is_some() {
            body_checksum(&bytes)
        } else {
            checksum_hex(&bytes)
        };
        if version.is_some_and(|version| version != checksum) {
            let moved = quarantine(
                &quarantine_dir,
                &path,
                &name,
                &mut io,
                "immutable body version checksum mismatch",
            )
            .await;
            if moved && current_owner {
                io.owner_quarantined_ids.push(item_id);
            }
            continue;
        }
        let item: ContextItem = match serde_json::from_slice(&bytes) {
            Ok(item) => item,
            Err(e) => {
                quarantine(
                    &quarantine_dir,
                    &path,
                    &name,
                    &mut io,
                    &format!("unparseable blob: {e}"),
                )
                .await;
                continue;
            }
        };
        if item.id != item_id {
            quarantine(
                &quarantine_dir,
                &path,
                &name,
                &mut io,
                &format!("blob content id {} != file name id {item_id}", item.id),
            )
            .await;
            continue;
        }

        match map_checksums.get(&item_id) {
            // The map owns this blob: a checksum mismatch means the file
            // was corrupted or tampered with after the write. The blob is
            // quarantined and its owner entry is retired atomically in the
            // commit phase, so the map never advertises the moved blob —
            // but only when the move actually happened. A failed rename
            // keeps both the owner and the rejected file in place, so the
            // rejection stands on the next scan instead of dissolving
            // into an ownerless blob the next pass would re-own under the
            // tampered content's checksum.
            Some(Some(expected)) if current_owner && !checksum_matches(&bytes, expected) => {
                let moved = quarantine(
                    &quarantine_dir,
                    &path,
                    &name,
                    &mut io,
                    "checksum mismatch: blob changed since the owning entry captured it",
                )
                .await;
                if moved {
                    io.owner_quarantined_ids.push(item_id);
                }
            }
            // Consistent owner (or a pre-checksum entry: parse + id match
            // is the best available signal).
            Some(_) => {}
            // No owner: if the same id is live in the heap or warm buffer
            // (a crash between an externalize write and its commit, or a
            // stale duplicate after recall), the file is a stale copy of
            // resident content and is deleted; otherwise the blob is
            // re-owned as an external entry — the conservative choice.
            // A `protected` id reverses the first arm: the blob backs a
            // still-retained checkpoint's restore (R03), so it is kept even
            // though the current view made the id resident.
            //
            // G1: a pending cold row is checked first — the blob backs the
            // body the row's card will serve once paged in, so it is kept
            // (never re-adopted, never deleted) and the id keeps exactly
            // one owner while its metadata stays unread.
            None => {
                if pending_card_ids.contains(&item_id) {
                    io.reasons.push(format!(
                        "kept blob {name}: a pending cold card owns the id (metadata unread, not ownerless)"
                    ));
                } else if !resident_ids.contains(&item_id) {
                    match orphan_versions.entry(item_id) {
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            entry.insert((1, Some((item, checksum))));
                        }
                        std::collections::hash_map::Entry::Occupied(mut entry) => {
                            let (count, candidate) = entry.get_mut();
                            *count = count.saturating_add(1);
                            *candidate = None;
                        }
                    }
                } else if !roots_complete {
                    // W03: with the root enumeration incomplete, residency
                    // alone cannot prove the blob is a stale duplicate.
                    io.reasons.push(format!(
                        "kept blob {name}: root enumeration incomplete, deletion deferred (W03)"
                    ));
                } else if !metadata_complete {
                    // B2: unread pending metadata — this scan's ownerless
                    // verdict is not trustworthy, so no irreversible
                    // deletion runs.
                    io.reasons.push(format!(
                        "kept blob {name}: pending spill metadata unread, deletion deferred"
                    ));
                } else if protected.contains(&item_id) {
                    io.reasons.push(format!(
                        "kept blob {name}: id is resident but a retained checkpoint still references it as a recovery root"
                    ));
                } else {
                    match tokio::fs::remove_file(&path).await {
                        Ok(()) => {
                            io.deleted_stale += 1;
                            io.reasons
                                .push(format!("deleted stale blob {name}: id already resident"));
                        }
                        Err(e) => {
                            io.io_errors += 1;
                            io.reasons
                                .push(format!("could not remove stale blob {name}: {e}"));
                        }
                    }
                }
            }
        }
    }
    // Dangling owners: the map references blobs that are not on disk. The
    // reconcile cannot rebuild those (there is nothing to read), so they are
    // surfaced as reason rows — the reads of such entries fail closed with a
    // typed Missing failure. Report-only: no owner is dropped here.
    for item_id in map_checksums.keys() {
        if !seen_owned.contains(item_id) {
            io.reasons.push(format!(
                "owned blob {item_id}.json missing from the store (dangling owner)"
            ));
        }
    }
    // Multiple unowned versions cannot establish which captured state is
    // current. Preserve their bytes and require checkpoint ownership instead
    // of choosing a filesystem enumeration winner as task truth.
    for (id, (count, candidate)) in orphan_versions {
        if let Some(candidate) = candidate {
            io.rebuilt_candidates.push(candidate);
        } else {
            io.reasons.push(format!("kept {count} unowned body versions of {id}: checkpoint ownership is required to select a captured version"));
        }
    }
    // CTX-9 残余：孤儿卡片清扫。卡片与 blob 的保护规则完全镜像——
    // id 在当前 external map（保留：仍是活跃条目）或保护根（保留：仍被
    // 保留 checkpoint 的恢复承诺引用）之外即孤儿（条目已被 Storage GC
    // 删除，或元数据更替后的旧哈希文件），删除并计数。read 失败按 IO
    // 错误如实上报，不静默。
    {
        let cards_dir = external_cards_dir(dir);
        let mut cards = match tokio::fs::read_dir(&cards_dir).await {
            Ok(cards) => Some(cards),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                io.io_errors += 1;
                io.reasons.push(format!("cards dir unreadable: {e}"));
                return io;
            }
        };
        while let Some(entry) = match cards.as_mut() {
            Some(cards) => cards.next_entry().await.unwrap_or_else(|e| {
                io.io_errors += 1;
                io.reasons.push(format!("cards dir read error: {e}"));
                None
            }),
            None => None,
        } {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
                continue;
            };
            let Some(raw_id) = name.strip_suffix(".card") else {
                continue;
            };
            let raw_id = raw_id.rsplit_once('.').map(|(id, _)| id).unwrap_or(raw_id);
            let Ok(card_id) = raw_id.parse::<ContextItemId>() else {
                // 异形卡片：与 blob 同型，移入 quarantine 而不是猜测。
                quarantine(
                    &quarantine_dir,
                    &path,
                    &name,
                    &mut io,
                    "card file name is not an item id",
                )
                .await;
                continue;
            };
            if map_checksums.contains_key(&card_id)
                || protected.contains(&card_id)
                // G1: a pending cold row's card is the row's only locator —
                // its id is owned, so the sweep keeps it by ownership (the
                // B2 metadata gates below remain the belt for the branches
                // that would delete).
                || pending_card_ids.contains(&card_id)
            {
                continue;
            }
            // N01: the card shares the blob sweep's deletion permit — it is
            // the metadata sidecar of the same id's owner. A blob this scan
            // just found ownerless and non-resident is about to be re-owned
            // (`rebuilt_candidates`): deleting its card here would strip the
            // rebuilt entry's captured lifecycle/retention state, so the
            // pair survives together and the commit phase yields one owner.
            if io
                .rebuilt_candidates
                .iter()
                .any(|(item, _)| item.id == card_id)
            {
                io.reasons.push(format!(
                    "kept card {name}: this scan re-claims the id's blob"
                ));
                continue;
            }
            // N01: with the recovery-root enumeration incomplete, "absent
            // from the known protected set" proves nothing; deletion defers
            // exactly like the blob sweep's stale-duplicate branch (W03).
            // B2: the same holds when pending spill metadata was unread —
            // the card may be a live pending owner's only metadata, and
            // pending owner is not ownerless.
            if !roots_complete {
                io.reasons.push(format!(
                    "kept card {name}: root enumeration incomplete, deletion deferred"
                ));
                continue;
            }
            if !metadata_complete {
                io.reasons.push(format!(
                    "kept card {name}: pending spill metadata unread, deletion deferred"
                ));
                continue;
            }
            match tokio::fs::remove_file(&path).await {
                Ok(()) => {
                    io.external_cards_removed += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    io.io_errors += 1;
                    io.reasons
                        .push(format!("could not remove card {name}: {e}"));
                }
            }
        }
    }
    io
}

/// Move one unreadable/inconsistent blob to the quarantine subdirectory.
/// The file is preserved (evidence), just no longer treated as a formal
/// blob. Returns whether the move actually happened: a failed rename
/// leaves the file on its formal path, and callers must not treat that as
/// a resolved rejection.
async fn quarantine(
    quarantine_dir: &Path,
    path: &Path,
    name: &str,
    io: &mut ReconcileIo,
    reason: &str,
) -> bool {
    let _ = tokio::fs::create_dir_all(quarantine_dir).await;
    match tokio::fs::rename(path, quarantine_dir.join(name)).await {
        Ok(()) => {
            io.quarantined += 1;
            io.reasons.push(format!("quarantined {name}: {reason}"));
            true
        }
        Err(e) => {
            io.io_errors += 1;
            io.reasons
                .push(format!("could not quarantine {name} ({reason}): {e}"));
            false
        }
    }
}

/// Phase 3 of the reconcile (under a fresh lock): apply the IO results —
/// rebuilt blobs re-enter the map as external entries (re-checking that
/// nothing claimed the id while the lock was down), and the report is
/// assembled.
///
/// G1: the re-check covers *every* live owner location, not only the
/// external map. The scan's snapshot was taken before the lock-free IO
/// phase, so by commit time a pending cold row (a demotion from a
/// concurrent per-id settlement), an admitted resident body, a warm/retry
/// body or a fresh map entry may have claimed the id. Only a true orphan —
/// owned nowhere — is adopted; the shared `loaded_owner_count` keeps one
/// definition of the loaded locations, and the pending locator is checked
/// alongside it because a queued row is ownership, not absence.
pub(crate) fn commit_reconcile(
    state: &mut State,
    io: ReconcileIo,
    now_tick: u64,
    gc_epoch: u64,
) -> StoreReconcileReport {
    let mut rebuilt = 0usize;
    for (item, checksum) in io.rebuilt_candidates {
        let claimed_elsewhere = crate::engine::loaded_owner_count(state, item.id) > 0
            || state
                .pending_external_cards
                .iter()
                .any(|(row_id, _)| *row_id == item.id);
        if claimed_elsewhere {
            continue; // claimed concurrently; the blob keeps its owner
        }
        let context_ref = make_context_ref(&item);
        state.external.push(to_external_entry(
            &item,
            context_ref,
            now_tick,
            gc_epoch,
            Some(checksum),
        ));
        state.gc_externalized_total += 1;
        rebuilt += 1;
    }
    // Retire every owner whose blob was successfully quarantined: the entry
    // would otherwise keep advertising a moved blob, so the two are retired
    // as one atomic act. The blob itself stays preserved in quarantine/ as
    // evidence. A later GC pass may re-own a rebuilt file, never this one.
    let mut owner_quarantined = 0usize;
    if !io.owner_quarantined_ids.is_empty() {
        let doomed: HashSet<ContextItemId> = io.owner_quarantined_ids.iter().copied().collect();
        let mut external = state.external.take_all();
        let before = external.len();
        external.retain(|entry| !doomed.contains(&entry.item_id));
        owner_quarantined = before.saturating_sub(external.len());
        state.external.replace_all(external);
    }
    let mut report = StoreReconcileReport {
        scanned: io.scanned,
        rebuilt,
        deleted_stale: io.deleted_stale,
        quarantined: io.quarantined,
        owner_quarantined,
        temp_cleaned: io.temp_cleaned,
        external_cards_removed: io.external_cards_removed,
        io_errors: io.io_errors,
        reasons: io.reasons,
        ..StoreReconcileReport::default()
    };
    // Explainable reason rows are a bounded collector; the typed counters
    // above remain the authoritative totals.
    report.reasons_truncated =
        crate::engine::truncate_report_rows(&mut report.reasons, crate::engine::MAX_REPORT_ROWS);
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn special_store_files_are_rejected_without_waiting_for_a_writer() {
        use std::os::unix::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let body = tokio::time::timeout(
            std::time::Duration::from_millis(250),
            read_bounded_blob(&fifo),
        )
        .await;
        // If the regression returns, release any OS-level open left in Tokio's
        // blocking pool before making assertions, so this test cannot hang exit.
        let release = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        drop(release);
        assert_eq!(
            body.unwrap().unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        let card = tokio::time::timeout(
            std::time::Duration::from_millis(250),
            read_existing_card_bounded(&fifo, 32),
        )
        .await;
        let release = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        drop(release);
        assert_eq!(
            card.unwrap().unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        let normal = dir.path().join("normal");
        std::fs::write(&normal, b"regular bytes").unwrap();
        assert_eq!(read_bounded_blob(&normal).await.unwrap(), b"regular bytes");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&normal, &link).unwrap();
        assert!(read_bounded_blob(&link).await.is_err());
        assert!(read_bounded_blob(dir.path()).await.is_err());
    }
    use crate::engine::{SimpleContextConfig, State};
    use crate::item::make_item;
    use agent_contracts::{ContextKind, ContextScope, DependencyEdge, SemanticState};
    use std::collections::{HashMap, HashSet};

    struct DirectorySyncFault(PathBuf);
    impl DirectorySyncFault {
        fn new(path: PathBuf) -> Self {
            DIRECTORY_SYNC_FAILURES
                .get_or_init(Default::default)
                .lock()
                .unwrap()
                .insert(path.clone());
            Self(path)
        }
    }
    impl Drop for DirectorySyncFault {
        fn drop(&mut self) {
            DIRECTORY_SYNC_FAILURES
                .get_or_init(Default::default)
                .lock()
                .unwrap()
                .remove(&self.0);
        }
    }

    #[tokio::test]
    async fn body_directory_barrier_failure_is_not_a_successful_externalization() {
        let dir = tempfile::tempdir().unwrap();
        let id = ContextItemId::new();
        let bytes = serde_json::to_vec(&test_item(id, "captured evidence")).unwrap();
        let fault = DirectorySyncFault::new(dir.path().into());
        let error = externalize_async(dir.path(), id, &bytes).await.unwrap_err();
        assert!(error.to_string().contains("directory sync failure"));
        let path = body_file_path(dir.path(), id, Some(&body_checksum(&bytes)));
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes,
            "the failure occurred after publication, before its acknowledgement"
        );
        drop(fault);
        let checksum = externalize_async(dir.path(), id, &bytes).await.unwrap();
        assert_eq!(checksum, body_checksum(&bytes));
        assert_eq!(
            std::fs::read(path).unwrap(),
            bytes,
            "the retry must verify the existing immutable version"
        );
    }

    #[tokio::test]
    async fn reconcile_keeps_ambiguous_orphan_versions_without_choosing_the_latest() {
        let dir = tempfile::tempdir().unwrap();
        let id = ContextItemId::new();
        let first = serde_json::to_vec(&test_item(id, "first capture")).unwrap();
        let second = serde_json::to_vec(&test_item(id, "second capture")).unwrap();
        let a = externalize_async(dir.path(), id, &first).await.unwrap();
        let b = externalize_async(dir.path(), id, &second).await.unwrap();
        let io = run_reconcile_io(dir.path(), &HashMap::new(), &HashSet::new()).await;
        assert!(io.rebuilt_candidates.is_empty());
        assert!(
            io.reasons
                .iter()
                .any(|reason| reason.contains("checkpoint ownership is required"))
        );
        assert_eq!(
            read_item_checked_async(dir.path(), id, Some(&a))
                .await
                .unwrap()
                .content,
            "first capture"
        );
        assert_eq!(
            read_item_checked_async(dir.path(), id, Some(&b))
                .await
                .unwrap()
                .content,
            "second capture"
        );
    }

    #[tokio::test]
    async fn legacy_checkpoint_body_and_new_version_remain_independently_readable() {
        let dir = tempfile::tempdir().unwrap();
        let id = ContextItemId::new();
        let old = test_item(id, "legacy capture");
        externalize(dir.path(), &old).unwrap();
        let old_checksum = checksum_hex(&serde_json::to_vec(&old).unwrap());
        let new_checksum = externalize_async(
            dir.path(),
            id,
            &serde_json::to_vec(&test_item(id, "new capture")).unwrap(),
        )
        .await
        .unwrap();
        let owners = [(id, Some(new_checksum.clone()))].into_iter().collect();
        let io = run_reconcile_io_protecting(
            dir.path(),
            &owners,
            &HashSet::new(),
            &HashSet::new(),
            &[id],
            true,
            true,
        )
        .await;
        assert_eq!(io.quarantined, 0);
        assert_eq!(
            read_item_checked_async(dir.path(), id, Some(&old_checksum))
                .await
                .unwrap()
                .content,
            "legacy capture"
        );
        assert_eq!(
            read_item_checked_async(dir.path(), id, Some(&new_checksum))
                .await
                .unwrap()
                .content,
            "new capture"
        );
    }

    #[tokio::test]
    async fn async_storage_gc_preserves_not_found_when_the_store_is_absent() {
        let root = tempfile::tempdir().unwrap();
        let id = ContextItemId::new();
        let plan = StorageGcPlan {
            candidates: vec![(id, "expired unreferenced entry".into())],
            anchor_roots_protected: 0,
            anchor_root_protections: Vec::new(),
            deletion_deferred: false,
            deletion_deferred_because_metadata: false,
            deletion_deferred_metadata_remaining: 0,
        };
        let outcomes = run_storage_io(&root.path().join("absent-store"), &plan).await;
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].0, id);
        assert!(matches!(outcomes[0].1, Ok(DeleteOutcome::NotFound)));
    }

    #[tokio::test]
    async fn card_directory_barrier_failure_does_not_acknowledge_the_card() {
        let dir = tempfile::tempdir().unwrap();
        let path = external_card_path(dir.path(), ContextItemId::new(), "123456789abc");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let fault = DirectorySyncFault::new(path.parent().unwrap().into());
        assert!(
            write_external_card_async(dir.path(), &path, b"captured metadata")
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"captured metadata");
        drop(fault);
        write_external_card_async(dir.path(), &path, b"captured metadata")
            .await
            .unwrap();
    }

    fn store_config(dir: &Path) -> SimpleContextConfig {
        SimpleContextConfig {
            context_store_dir: Some(dir.to_path_buf()),
            ..SimpleContextConfig::default()
        }
    }

    fn test_item(id: ContextItemId, content: &str) -> ContextItem {
        let state = State {
            event_seq: 1,
            ..State::default()
        };
        let mut item = make_item(
            &state,
            &SimpleContextConfig::default(),
            content.into(),
            ContextKind::FileObservation,
            ContextScope::Turn,
            ContextRetention::Working,
            0.5,
            Some("test".into()),
        );
        item.id = id;
        item
    }

    #[test]
    fn externalize_roundtrips_content_and_uri() {
        let dir = tempfile::tempdir().unwrap();
        let item = test_item(ContextItemId::new(), "some working content");
        let reference = externalize(dir.path(), &item).unwrap();
        assert!(reference.uri.starts_with("context://run/"));
        let restored = read_item(dir.path(), item.id).expect("item readable back");
        assert_eq!(restored.content, item.content);
        assert_eq!(restored.semantic, item.semantic);
    }

    #[tokio::test]
    async fn storage_gc_deletes_only_dead_unreferenced_old_entries() {
        let dir = tempfile::tempdir().unwrap();
        let config = store_config(dir.path());
        let mut state = State::default();
        let dead_id = ContextItemId::new();
        let live_id = ContextItemId::new();
        let pinned_id = ContextItemId::new();
        let orphan_id = ContextItemId::new();
        let mut dead = test_item(dead_id, "old dead content");
        dead.semantic = SemanticState::Tombstoned;
        let live = test_item(live_id, "live content");
        let mut pinned = test_item(pinned_id, "pinned content");
        pinned.retention = ContextRetention::Pinned;
        pinned.semantic = SemanticState::Tombstoned;
        let mut orphan = test_item(orphan_id, "dead orphan");
        orphan.semantic = SemanticState::Tombstoned;

        for item in [&dead, &live, &pinned, &orphan] {
            let reference = externalize(dir.path(), item).unwrap();
            state
                .external
                .push(to_external_entry(item, reference, 1, 1, None));
        }
        // A resident item strongly cites the dead entry (evidence): it must
        // survive. The weak-affinity case (auto-minted entity overlap) is
        // covered by the dedicated test below — `SharesEntities` is never a
        // permanent-delete guard.
        let mut holder = test_item(ContextItemId::new(), "holder");
        holder.dependencies.push(DependencyEdge {
            target: dead_id,
            kind: agent_contracts::DependencyKind::EvidenceFor,
        });
        state.items.push(holder);

        let report = run_storage_gc(&mut state, &config, 100);
        assert_eq!(
            report.deleted, 1,
            "only the dead, unreferenced, unpinned orphan is deleted"
        );
        assert!(
            report.reasons[0].contains("no references"),
            "{:?}",
            report.reasons
        );
        assert!(
            state.external.iter().any(|e| e.item_id == dead_id),
            "referenced dead entry must survive"
        );
        assert!(
            state.external.iter().any(|e| e.item_id == pinned_id),
            "pinned entries are never deleted"
        );
        assert!(
            state.external.iter().any(|e| e.item_id == live_id),
            "live entries are never deleted"
        );
        assert!(
            state.external.iter().all(|e| e.item_id != orphan_id),
            "the deletable orphan leaves the map"
        );
        assert_eq!(state.gc_storage_deleted_total, 1);
    }

    /// R3 (2026-09-14 review): a zero-deletion commit — no candidates at
    /// all — must not touch the map's structure. The old take_all →
    /// replace_all round-trip cleared every recorded card claim, so even a
    /// no-op pass made the next capture re-serialize metadata nobody had
    /// changed.
    #[test]
    fn zero_candidate_gc_keeps_every_recorded_card_claim() {
        let dir = tempfile::tempdir().unwrap();
        let config = store_config(dir.path());
        let mut state = State::default();
        let ids: Vec<ContextItemId> = (0..3).map(|_| ContextItemId::new()).collect();
        for (i, id) in ids.iter().enumerate() {
            let item = test_item(*id, &format!("live content {i}"));
            let reference = externalize(dir.path(), &item).unwrap();
            state
                .external
                .push(to_external_entry(&item, reference, 1, 1, None));
            state.external.record_card(*id, format!("hash{i:012}"));
        }
        assert_eq!(state.external.recorded_cards(), 3, "setup recorded all");

        let plan = plan_storage_gc(
            &state,
            &config,
            2,
            &[],
            true,
            crate::engine::HydrationOutcome::complete(),
        );
        assert!(plan.candidates.is_empty(), "nothing is dead yet");
        let report = commit_storage_gc(&mut state, plan, Vec::new());
        assert_eq!(report.deleted, 0);
        assert_eq!(report.scanned, 3, "the pass still reports what it saw");
        for (i, id) in ids.iter().enumerate() {
            assert!(
                state.external.card_hash(*id).is_some(),
                "entry {i}'s card claim survives a no-op GC"
            );
        }
        assert_eq!(
            state.external.recorded_cards(),
            3,
            "every claim survives: the next capture re-serializes nothing"
        );
    }

    /// R3: a deferred pass (incomplete root enumeration) deletes nothing by
    /// decision — the commit must stay observation-only and keep every
    /// card claim exactly like the zero-candidate case.
    #[test]
    fn deferred_deletion_keeps_every_recorded_card_claim() {
        let dir = tempfile::tempdir().unwrap();
        let config = store_config(dir.path());
        let mut state = State::default();
        let ids: Vec<ContextItemId> = (0..3).map(|_| ContextItemId::new()).collect();
        for (i, id) in ids.iter().enumerate() {
            let item = test_item(*id, &format!("live content {i}"));
            let reference = externalize(dir.path(), &item).unwrap();
            state
                .external
                .push(to_external_entry(&item, reference, 1, 1, None));
            state.external.record_card(*id, format!("hash{i:012}"));
        }

        let plan = plan_storage_gc(
            &state,
            &config,
            2,
            &[],
            false,
            crate::engine::HydrationOutcome::complete(),
        );
        assert!(plan.deletion_deferred, "incomplete roots defer");
        assert!(plan.candidates.is_empty());
        let report = commit_storage_gc(&mut state, plan, Vec::new());
        assert_eq!(report.deleted, 0);
        assert!(
            report
                .reasons
                .iter()
                .any(|row| row.contains("deletion deferred")),
            "the deferral is still reported: {:?}",
            report.reasons
        );
        for (i, id) in ids.iter().enumerate() {
            assert!(
                state.external.card_hash(*id).is_some(),
                "entry {i}'s card claim survives the deferred pass"
            );
        }
        assert_eq!(state.external.recorded_cards(), 3);
    }

    /// R3: a partial deletion updates only the proven ids. The removed
    /// entries' card claims die with them; every survivor keeps its claim
    /// and its index rows, so the next capture re-serializes only what
    /// actually changed (nothing) — not the whole map.
    #[test]
    fn partial_deletion_keeps_survivor_card_claims() {
        let dir = tempfile::tempdir().unwrap();
        let config = store_config(dir.path());
        let mut state = State::default();
        let mut ids = Vec::new();
        for i in 0..2 {
            let id = ContextItemId::new();
            let item = test_item(id, &format!("live content {i}"));
            let reference = externalize(dir.path(), &item).unwrap();
            state
                .external
                .push(to_external_entry(&item, reference, 1, 1, None));
            state.external.record_card(id, format!("livehash{i:08}"));
            ids.push(id);
        }
        for i in 0..2 {
            let id = ContextItemId::new();
            let mut item = test_item(id, &format!("dead content {i}"));
            item.semantic = SemanticState::Tombstoned;
            let reference = externalize(dir.path(), &item).unwrap();
            // externalized at tick 0: aged past the storage TTL at tick 40.
            state
                .external
                .push(to_external_entry(&item, reference, 0, 1, None));
            state.external.record_card(id, format!("deadhash{i:08}"));
            ids.push(id);
        }
        assert_eq!(state.external.recorded_cards(), 4, "setup recorded all");

        let plan = plan_storage_gc(
            &state,
            &config,
            40,
            &[],
            true,
            crate::engine::HydrationOutcome::complete(),
        );
        assert_eq!(
            plan.candidates.len(),
            2,
            "only the two dead entries are candidates"
        );
        let io: Vec<(ContextItemId, Result<DeleteOutcome, std::io::Error>)> = plan
            .candidates
            .iter()
            .map(|(id, _)| (*id, Ok(DeleteOutcome::Deleted)))
            .collect();
        let report = commit_storage_gc(&mut state, plan, io);
        assert_eq!(report.deleted, 2);
        assert_eq!(state.external.len(), 2, "only the candidates left");
        assert!(
            state.external.card_hash(ids[0]).is_some()
                && state.external.card_hash(ids[1]).is_some(),
            "survivor card claims stay valid"
        );
        assert!(
            state.external.card_hash(ids[2]).is_none()
                && state.external.card_hash(ids[3]).is_none(),
            "a removed entry's claim dies with it"
        );
        assert_eq!(
            state.external.recorded_cards(),
            2,
            "exactly the survivors' claims remain"
        );
        assert_eq!(state.gc_storage_deleted_total, 2);
    }

    #[test]
    fn external_entries_carry_the_entity_signature_and_dependencies() {
        let mut item = test_item(ContextItemId::new(), "fix AuthService.rs");
        item.file_path = Some("AuthService.rs".into());
        item.entities.push("AuthService.rs".into());
        item.dependencies
            .push(DependencyEdge::shares(ContextItemId::new()));
        let reference = ContextRef {
            uri: "context://run/x".into(),
            item_id: item.id,
            kind: item.kind,
            scope: item.scope,
            summary: "fix AuthService.rs".into(),
            created_tick: 1,
        };
        let entry = to_external_entry(&item, reference, 7, 3, None);
        assert!(
            !entry.entities.is_empty(),
            "the entry keeps the entity signature for in-memory recall"
        );
        assert_eq!(entry.dependencies, item.dependencies);
        assert_eq!(entry.last_access_gc_epoch, Some(3));
        assert!(entry.entities.iter().any(|e| e == "AuthService.rs"));
    }

    #[test]
    fn search_entries_is_bounded_and_ranks_matches_first() {
        // Six entries, three carrying the `AuthService.rs` entity. The
        // bounded heap must answer at most `limit` hits with entity
        // matches first and recency breaking ties — identical to the old
        // collect-all-then-sort, but with O(limit) memory even when the
        // store is large.
        let mut entries: Vec<ExternalizedContext> = Vec::new();
        let contents = [
            "fix AuthService.rs",
            "fix CacheStore.rs",
            "touch AuthService.rs",
            "read AuthService docs",
            "garden plan",
            "shopping list",
        ];
        for (i, content) in contents.into_iter().enumerate() {
            let item = test_item(ContextItemId::new(), content);
            let reference = ContextRef {
                uri: format!("context://run/{i}"),
                item_id: item.id,
                kind: item.kind,
                scope: item.scope,
                summary: String::new(),
                created_tick: 0,
            };
            let mut entry = to_external_entry(&item, reference, i as u64 + 1, 1, None);
            if content.contains("AuthService") {
                entry.entities = vec!["AuthService.rs".to_string()];
            }
            entry.last_access_tick = i as u64;
            entries.push(entry);
        }

        let hits = search_entries(
            entries.clone(),
            &agent_contracts::ContextSearchQuery::new("AuthService", 2),
        );
        assert_eq!(hits.len(), 2, "the limit caps the answer");
        assert!(
            hits.iter()
                .all(|entry| entry.entities.iter().any(|e| e == "AuthService.rs")),
            "entity matches rank above everything else: {:?}",
            hits.iter()
                .map(|e| (&e.entities, e.last_access_tick))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            hits[0].last_access_tick, 3,
            "among equal entity matches the newest is first"
        );
        assert_eq!(hits[1].last_access_tick, 2);

        // No limit: all three matches, newest first.
        let all = search_entries(
            entries,
            &agent_contracts::ContextSearchQuery::new("AuthService", 0),
        );
        assert_eq!(all.len(), 3);
        let ticks: Vec<u64> = all.iter().map(|e| e.last_access_tick).collect();
        assert_eq!(ticks, vec![3, 2, 0], "recency-descending");
    }

    #[test]
    fn multi_word_needles_verify_by_token_coverage() {
        let entry_for = |summary: &str| {
            let item = test_item(ContextItemId::new(), summary);
            let reference = ContextRef {
                uri: format!("context://run/{}", item.id),
                item_id: item.id,
                kind: item.kind,
                scope: item.scope,
                summary: summary.to_string(),
                created_tick: 0,
            };
            to_external_entry(&item, reference, 1, 1, None)
        };
        let entries = vec![
            entry_for("auth service token refresh timeout raised after load test"),
            entry_for("db connection pool sized for burst traffic"),
            entry_for("timeout budget documented for batch jobs"),
        ];

        // Every token must land in ONE entry: the auth doc passes even
        // though "auth timeout" is nowhere contiguous, while the entry
        // holding only "timeout" must not leak into the answer.
        let both = search_entries(
            entries.clone(),
            &agent_contracts::ContextSearchQuery::new("auth timeout", 8),
        );
        assert_eq!(both.len(), 1);
        assert!(both[0].context_ref.summary.contains("auth service"));

        let split = search_entries(
            entries,
            &agent_contracts::ContextSearchQuery::new("pool timeout", 8),
        );
        assert!(
            split.is_empty(),
            "tokens spread across different entries must NOT merge-match"
        );
    }

    #[test]
    fn deep_body_keywords_are_rescued_when_candidates_are_incomplete() {
        // 索引只见前 512 字符：长文档的 "zebra" 在其之外，候选只会有短
        // 文档——不完备标记必须触发残差校验，把深正文目标救回来。
        let mut state = State::default();
        let mut resident = Vec::new();
        let mut item_ids = Vec::new();
        for content in [
            "Decision: zebra marker on the short note".to_string(),
            format!(
                "Decision: {} then zebra appears far into the body",
                "filler ".repeat(100)
            ),
        ] {
            let mut item = make_item(
                &state,
                &SimpleContextConfig::default(),
                content,
                ContextKind::Decision,
                ContextScope::Task,
                agent_contracts::ContextRetention::Working,
                0.6,
                Some("ab".into()),
            );
            item.id = ContextItemId::new();
            state.items.push(item.clone());
            resident.push(item);
            item_ids.push(state.items.last().unwrap().id);
        }
        let (short_id, deep_id) = (item_ids[0], item_ids[1]);
        state.catalog.rebuild(&resident[..], &[], &[], &[]);

        let hits = search_catalog(
            &state,
            &agent_contracts::ContextSearchQuery::new("zebra", 8),
        );
        // 按条目身份断言，不按摘要文本：投影有界是设计使然，深文档的摘
        // 要永远不会出现那个短语——救援效果只体现在哪些条目浮现。
        assert!(
            hits.iter().any(|h| h.item_id == deep_id),
            "the deep-body target must be rescued by the residual pass: {:?}",
            hits.iter()
                .map(|h| &h.context_ref.summary)
                .collect::<Vec<_>>()
        );
        assert!(hits.iter().any(|h| h.item_id == short_id));
    }

    #[test]
    fn catalog_candidates_survive_verification_end_to_end() {
        let mut state = State::default();
        let mut resident = Vec::new();
        for content in [
            "Decision: auth service token refresh timeout raised after load test",
            "Decision: db connection pool sized for burst traffic",
            "Decision: cache eviction switched to lru approximation",
        ] {
            let mut item = make_item(
                &state,
                &SimpleContextConfig::default(),
                content.into(),
                ContextKind::Decision,
                ContextScope::Task,
                agent_contracts::ContextRetention::Working,
                0.6,
                Some("ab".into()),
            );
            item.id = ContextItemId::new();
            state.items.push(item.clone());
            resident.push(item);
        }
        state.catalog.rebuild(&resident[..], &[], &[], &[]);

        let hits = search_catalog(
            &state,
            &agent_contracts::ContextSearchQuery::new("auth timeout", 8),
        );
        assert_eq!(
            hits.len(),
            1,
            "the inverted-index candidate must survive verification"
        );
        assert!(hits[0].context_ref.summary.contains("auth service"));

        let none = search_catalog(
            &state,
            &agent_contracts::ContextSearchQuery::new("zzqq noth1ng", 8),
        );
        assert!(none.is_empty(), "a needle matching nothing stays empty");
    }

    #[test]
    fn external_entries_carry_the_model_protection_fields() {
        let mut item = test_item(ContextItemId::new(), "fix AuthService.rs");
        item.keep_alive = true;
        item.lease_until_turn = Some(42);
        let reference = ContextRef {
            uri: "context://run/x".into(),
            item_id: item.id,
            kind: item.kind,
            scope: item.scope,
            summary: "fix AuthService.rs".into(),
            created_tick: 1,
        };
        let entry = to_external_entry(&item, reference, 7, 3, None);
        assert!(entry.keep_alive, "keep_alive survives externalization");
        assert_eq!(
            entry.lease_until_turn,
            Some(42),
            "a lease survives externalization"
        );
    }

    #[test]
    fn storage_gc_reaches_through_external_dependency_chains() {
        let dir = tempfile::tempdir().unwrap();
        let config = store_config(dir.path());
        let mut state = State::default();
        // target <- chain <- resident, with a strong edge at every hop: the
        // resident item cites the chain entry, and the chain entry cites
        // the target as evidence. The target must survive through the
        // external -> external edge.
        let target_id = ContextItemId::new();
        let chain_id = ContextItemId::new();
        let mut target = test_item(target_id, "deeply referenced dead content");
        target.semantic = SemanticState::Tombstoned;
        let mut chain = test_item(chain_id, "chain dead content");
        chain.semantic = SemanticState::Tombstoned;
        chain.dependencies.push(DependencyEdge {
            target: target_id,
            kind: agent_contracts::DependencyKind::EvidenceFor,
        });
        let mut holder = test_item(ContextItemId::new(), "resident holder");
        holder.dependencies.push(DependencyEdge {
            target: chain_id,
            kind: agent_contracts::DependencyKind::DerivedFrom,
        });
        state.items.push(holder);
        for item in [&target, &chain] {
            let reference = externalize(dir.path(), item).unwrap();
            state
                .external
                .push(to_external_entry(item, reference, 1, 1, None));
        }

        let report = run_storage_gc(&mut state, &config, 100);
        assert_eq!(
            report.deleted, 0,
            "the whole strong-edge chain survives: {report:?}"
        );
        assert!(state.external.iter().any(|e| e.item_id == target_id));
        assert!(state.external.iter().any(|e| e.item_id == chain_id));
    }

    /// `SharesEntities` is weak affinity, never a permanent-delete guard:
    /// a resident item's auto-minted entity-overlap link, or a stored
    /// record's entity overlap with a terminal neighbor, must not pin that
    /// neighbor forever. Only strong edges protect.
    #[test]
    fn weak_shares_edges_never_protect_from_permanent_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let config = store_config(dir.path());
        let mut state = State::default();

        // (a) A resident item shares entities with a dead stored entry
        // (the ingest-time auto edge): the entry is still deletable.
        let resident_weak_id = ContextItemId::new();
        let mut resident_weak = test_item(resident_weak_id, "weak resident target");
        resident_weak.semantic = SemanticState::Tombstoned;
        let mut weak_holder = test_item(ContextItemId::new(), "weak holder");
        weak_holder
            .dependencies
            .push(DependencyEdge::shares(resident_weak_id));
        state.items.push(weak_holder);

        // (b) A terminal entry shares entities with a live stored record:
        // the live record is a root, but its weak edge must not protect the
        // terminal neighbor.
        let stored_weak_id = ContextItemId::new();
        let mut stored_weak = test_item(stored_weak_id, "stored weak target");
        stored_weak.semantic = SemanticState::Tombstoned;
        let mut live_anchor = test_item(ContextItemId::new(), "live anchor");
        live_anchor
            .dependencies
            .push(DependencyEdge::shares(stored_weak_id));

        for item in [&resident_weak, &stored_weak, &live_anchor] {
            let reference = externalize(dir.path(), item).unwrap();
            state
                .external
                .push(to_external_entry(item, reference, 1, 1, None));
        }

        let report = run_storage_gc(&mut state, &config, 100);
        assert_eq!(
            report.deleted, 2,
            "both weak targets are deletable: {report:?}"
        );
        assert!(
            state.external.iter().all(|e| e.item_id != resident_weak_id),
            "a resident weak edge must not pin the target"
        );
        assert!(
            state.external.iter().all(|e| e.item_id != stored_weak_id),
            "a stored weak edge must not pin the target"
        );
        assert!(
            state.external.iter().any(|e| e.item_id == live_anchor.id),
            "the live anchor itself survives"
        );
    }

    /// A Live stored record that nothing resident references is still a
    /// root: it cannot be deleted, and its strong edges must keep its
    /// evidence targets alive. The weak-edge counterpart is covered by
    /// `weak_shares_edges_never_protect...`.
    #[test]
    fn storage_required_anchor_protects_its_transitive_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let config = store_config(dir.path());
        let mut state = State::default();
        let mut root = test_item(ContextItemId::new(), "retired but still required receipt");
        let mut middle = test_item(ContextItemId::new(), "retired intermediate evidence");
        let mut leaf = test_item(ContextItemId::new(), "retired source evidence");
        let mut weak = test_item(ContextItemId::new(), "unreferenced affinity");
        root.dependencies.push(DependencyEdge {
            target: middle.id,
            kind: agent_contracts::DependencyKind::EvidenceFor,
        });
        middle.dependencies.push(DependencyEdge {
            target: leaf.id,
            kind: agent_contracts::DependencyKind::DerivedFrom,
        });
        root.dependencies.push(DependencyEdge::shares(weak.id));
        for item in [&mut root, &mut middle, &mut leaf, &mut weak] {
            item.semantic = SemanticState::Tombstoned;
            let reference = externalize(dir.path(), item).unwrap();
            state
                .external
                .push(to_external_entry(item, reference, 1, 1, None));
        }
        state.anchor_roots.push(agent_contracts::AnchorRootClaim {
            item_ref: root.id.to_string(),
            strength: agent_contracts::AnchorRootStrength::StorageRequired,
            source_field_id: "evidence_refs".into(),
            anchor_revision: 2,
            reason: agent_contracts::RootReason::CompletionEvidence,
        });
        let report = run_storage_gc(&mut state, &config, 100);
        assert_eq!(
            report.deleted, 1,
            "only weak affinity may be deleted: {report:?}"
        );
        for id in [root.id, middle.id, leaf.id] {
            assert!(file_path(dir.path(), id).is_file());
            assert!(
                state.external.get(id).unwrap().semantic.is_dead(),
                "storage protection cannot revive semantics"
            );
        }
        assert!(!file_path(dir.path(), weak.id).exists());
    }

    #[test]
    fn storage_gc_roots_live_stored_records_through_strong_edges() {
        let dir = tempfile::tempdir().unwrap();
        let config = store_config(dir.path());
        let mut state = State::default();

        // A live stored decision cites a terminal evidence file.
        let evidence_id = ContextItemId::new();
        let mut evidence = test_item(evidence_id, "terminal evidence log");
        evidence.semantic = SemanticState::Tombstoned;
        let mut decision = test_item(ContextItemId::new(), "live stored decision");
        decision.dependencies.push(DependencyEdge {
            target: evidence_id,
            kind: agent_contracts::DependencyKind::EvidenceFor,
        });
        // A second live stored record only *shares entities* with another
        // terminal file: affinity, not a citation — the file stays
        // deletable.
        let affinity_id = ContextItemId::new();
        let mut affinity_target = test_item(affinity_id, "terminal affinity target");
        affinity_target.semantic = SemanticState::Tombstoned;
        let mut affinity_anchor = test_item(ContextItemId::new(), "live affinity anchor");
        affinity_anchor
            .dependencies
            .push(DependencyEdge::shares(affinity_id));

        for item in [&evidence, &decision, &affinity_target, &affinity_anchor] {
            let reference = externalize(dir.path(), item).unwrap();
            state
                .external
                .push(to_external_entry(item, reference, 1, 1, None));
        }

        let report = run_storage_gc(&mut state, &config, 100);
        assert_eq!(
            report.deleted, 1,
            "only the weak-affinity terminal target is deleted: {report:?}"
        );
        assert!(
            state.external.iter().any(|e| e.item_id == evidence_id),
            "a live stored record's evidence must survive permanent deletion"
        );
        assert!(
            state.external.iter().any(|e| e.item_id == decision.id),
            "the live decision survives"
        );
        assert!(
            state.external.iter().all(|e| e.item_id != affinity_id),
            "a live record's weak affinity must not pin the terminal file"
        );
        assert!(
            state
                .external
                .iter()
                .any(|e| e.item_id == affinity_anchor.id),
            "the live affinity anchor survives"
        );
    }

    #[test]
    fn delete_file_distinguishes_not_found_from_other_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = ContextItemId::new();
        match delete_file(dir.path(), missing) {
            Ok(DeleteOutcome::NotFound) => {}
            other => panic!("missing file must be NotFound, got {other:?}"),
        }
        // A real entry deletes cleanly.
        let item = test_item(ContextItemId::new(), "to delete");
        externalize(dir.path(), &item).unwrap();
        match delete_file(dir.path(), item.id) {
            Ok(DeleteOutcome::Deleted) => {}
            other => panic!("existing file must delete, got {other:?}"),
        }
    }

    #[test]
    fn cold_aging_counts_generations_not_ticks() {
        let config = store_config(tempfile::tempdir().unwrap().path());
        let mut state = State::default();
        // Externalized at epoch 2; a tick-based TTL would age it out after
        // 4 ticks of unrelated activity, a generation-based one only after
        // 4 full GC passes.
        let item = test_item(ContextItemId::new(), "aging candidate");
        let reference = ContextRef {
            uri: "context://run/a".into(),
            item_id: item.id,
            kind: item.kind,
            scope: item.scope,
            summary: "aging".into(),
            created_tick: 1,
        };
        state
            .external
            .push(to_external_entry(&item, reference, 100, 2, None));
        assert_eq!(
            age_external_entries(&mut state, &config, 5),
            0,
            "only 3 generations passed, TTL is 4"
        );
        assert_eq!(
            age_external_entries(&mut state, &config, 6),
            1,
            "4 generations passed: the entry ages to External"
        );
        assert_eq!(state.external[0].residency, ContextResidency::External);
    }

    #[test]
    fn pre_epoch_cold_entry_gets_an_anchor_then_ages_normally() {
        let config = store_config(tempfile::tempdir().unwrap().path());
        let mut state = State::default();
        let item = test_item(ContextItemId::new(), "pre-epoch aging candidate");
        let reference = ContextRef {
            uri: "context://run/pre-epoch".into(),
            item_id: item.id,
            kind: item.kind,
            scope: item.scope,
            summary: "pre-epoch aging".into(),
            created_tick: 1,
        };
        let mut entry = to_external_entry(&item, reference, 100, 2, None);
        entry.last_access_gc_epoch = None;
        state.external.push(entry);

        assert_eq!(age_external_entries(&mut state, &config, 5), 0);
        assert_eq!(
            state.external[0].last_access_gc_epoch,
            Some(5),
            "the first post-restore GC establishes the generation anchor"
        );
        assert_eq!(age_external_entries(&mut state, &config, 8), 0);
        assert_eq!(
            age_external_entries(&mut state, &config, 9),
            1,
            "the restored entry ages after four full generations"
        );
        assert_eq!(state.external[0].residency, ContextResidency::External);
    }

    /// Simulate the four crash windows around one externalize/recall cycle
    /// and assert the reconcile converges in every one: a leftover temp
    /// file is removed, an uncommitted blob is rebuilt into an entry, a
    /// healthy store needs no intervention, and a blob whose content came
    /// back resident is reclaimed. No window may lose the content or leave
    /// an unowned file.
    #[tokio::test]
    async fn reconcile_heals_each_crash_window_without_losing_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let id = ContextItemId::new();
        let item = test_item(id, "crash window content");
        let bytes = serde_json::to_vec(&item).unwrap();
        let checksum = body_checksum(&bytes);

        // Window 1: crash after the temp write, before the rename. Only a
        // `.tmp` file exists; no formal blob, no owner needed.
        let tmp = dir.path().join(format!("{id}.tmp"));
        std::fs::write(&tmp, &bytes).unwrap();
        let io = run_reconcile_io(dir.path(), &HashMap::new(), &HashSet::new()).await;
        let report = commit_reconcile(&mut state, io, 1, 1);
        assert_eq!(report.temp_cleaned, 1, "temp cleaned: {report:?}");
        assert_eq!(report.rebuilt, 0);
        assert!(state.external.get(id).is_none());
        assert!(!tmp.exists());

        // Window 2: crash after the rename, before the map commit. The
        // blob is valid and unowned → rebuilt into an entry that captures
        // its checksum, so the content stays reachable.
        externalize_async(dir.path(), id, &bytes).await.unwrap();
        let io = run_reconcile_io(dir.path(), &HashMap::new(), &HashSet::new()).await;
        let report = commit_reconcile(&mut state, io, 1, 1);
        assert_eq!(report.rebuilt, 1, "orphan rebuilt: {report:?}");
        let entry = state.external.get(id).expect("rebuilt entry owns the blob");
        assert_eq!(entry.blob_checksum.as_deref(), Some(checksum.as_str()));

        // Window 3: healthy — the map owns the blob and the checksum
        // matches. One owner, zero interventions.
        let owned: HashMap<_, _> = [(id, Some(checksum.clone()))].into_iter().collect();
        let io = run_reconcile_io(dir.path(), &owned, &HashSet::new()).await;
        let report = commit_reconcile(&mut state, io, 1, 1);
        assert_eq!(report.scanned, 1);
        assert_eq!(
            report.rebuilt + report.deleted_stale + report.quarantined,
            0
        );

        // Window 4: crash after a recall commit, before the blob delete.
        // The content is resident again; the leftover blob is a stale
        // duplicate and is reclaimed, content stays in the heap.
        state.external.retain(|e| e.item_id != id);
        state.items.push(item.clone());
        let resident: HashSet<_> = [id].into_iter().collect();
        let io = run_reconcile_io(dir.path(), &HashMap::new(), &resident).await;
        let report = commit_reconcile(&mut state, io, 1, 1);
        assert_eq!(report.deleted_stale, 1, "stale blob reclaimed: {report:?}");
        assert!(
            !test_body_path(dir.path(), id).exists(),
            "the reclaimed blob is gone"
        );
        assert!(
            state.items.iter().any(|i| i.id == id),
            "the recalled content stayed resident"
        );
    }

    /// R03 regression: a blob whose id is a retained checkpoint's recovery
    /// root must NOT be deleted by a reconcile that otherwise sees it as a
    /// stale duplicate of resident content. The current view (newer
    /// snapshot) made the id resident, but the older checkpoint's restore
    /// promise still needs the blob: removing it would let `restore A →
    /// fetch_external(id)` return None.
    #[tokio::test]
    async fn reconcile_keeps_a_blob_protected_by_a_retained_recovery_root() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let id = ContextItemId::new();
        let item = test_item(id, "recovery-root content");
        let bytes = serde_json::to_vec(&item).unwrap();
        externalize_async(dir.path(), id, &bytes).await.unwrap();

        // The blob is an ownerless duplicate of resident content — the
        // exact window R03 described — with the id protected as a recovery
        // root. The protecting variant must keep the file.
        state.items.push(item);
        let resident: HashSet<_> = [id].into_iter().collect();
        let protected = [id];
        let io = run_reconcile_io_protecting(
            dir.path(),
            &HashMap::new(),
            &resident,
            &HashSet::new(),
            &protected,
            true,
            true,
        )
        .await;
        let report = commit_reconcile(&mut state, io, 1, 1);
        assert_eq!(
            report.deleted_stale, 0,
            "a recovery-root blob must never be deleted: {report:?}"
        );
        assert_eq!(report.rebuilt, 0, "protected blobs are not re-owned");
        assert!(
            test_body_path(dir.path(), id).exists(),
            "the recovery-root blob survives the reconcile"
        );
        assert!(
            report
                .reasons
                .iter()
                .any(|reason| reason.contains("retained checkpoint")),
            "the kept blob is explainable: {report:?}"
        );
    }

    /// R03 control: without the protection the same window reclaims the
    /// stale duplicate exactly as before — protecting is an opt-in for
    /// known recovery roots, not a blanket no-delete.
    #[tokio::test]
    async fn reconcile_reclaims_the_same_blob_without_protection() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let id = ContextItemId::new();
        let item = test_item(id, "plain duplicate content");
        let bytes = serde_json::to_vec(&item).unwrap();
        externalize_async(dir.path(), id, &bytes).await.unwrap();

        state.items.push(item);
        let resident: HashSet<_> = [id].into_iter().collect();
        let io = run_reconcile_io(dir.path(), &HashMap::new(), &resident).await;
        let report = commit_reconcile(&mut state, io, 1, 1);
        assert_eq!(
            report.deleted_stale, 1,
            "stale duplicate reclaimed: {report:?}"
        );
        assert!(!test_body_path(dir.path(), id).exists());
    }

    /// G1（红-first 由 tests::owner_reconcile 的引擎级反例建立）：pending
    /// 冷行的 blob 不是孤儿。扫描层：文件被保留（可解释），既不进入
    /// rebuilt_candidates 也不被删除——未读冷元数据意味着「详情未知」，
    /// 不是「无主」。
    #[tokio::test]
    async fn reconcile_keeps_a_pending_owned_blob_without_readopting_it() {
        let dir = tempfile::tempdir().unwrap();
        let id = ContextItemId::new();
        let item = test_item(id, "pending owned content");
        let bytes = serde_json::to_vec(&item).unwrap();
        externalize_async(dir.path(), id, &bytes).await.unwrap();
        let pending: HashSet<_> = [id].into_iter().collect();

        let io = run_reconcile_io_protecting(
            dir.path(),
            &HashMap::new(),
            &HashSet::new(),
            &pending,
            &[],
            true,
            false,
        )
        .await;
        assert!(
            io.rebuilt_candidates.is_empty(),
            "a pending owner is not re-adopted: {:?}",
            io.rebuilt_candidates
        );
        assert_eq!(io.deleted_stale, 0, "an owned blob is not deleted");
        assert!(
            test_body_path(dir.path(), id).exists(),
            "the pending owner's blob survives the scan"
        );
        assert!(
            io.reasons
                .iter()
                .any(|reason| reason.contains("pending cold card owns the id")),
            "the keep is explainable: {:?}",
            io.reasons
        );

        // 对照：同一文件在无 pending 行时仍会被认领——保留分支是所有权
        // 判断，不是把恢复功能关掉。
        let io = run_reconcile_io_protecting(
            dir.path(),
            &HashMap::new(),
            &HashSet::new(),
            &HashSet::new(),
            &[],
            true,
            true,
        )
        .await;
        assert_eq!(io.rebuilt_candidates.len(), 1, "the control adopts it");
    }

    /// G1：commit 复核覆盖所有 owner 位置。扫描与 commit 之间的无锁窗口
    /// 里，pending 行或常驻正文都可能认领 id——候选被拒绝且不产生第二
    /// 个 owner；只有真正的孤儿被接纳。
    #[test]
    fn commit_reconcile_rejects_candidates_claimed_by_any_owner_location() {
        // pending 行持有：候选被拒，行保持其 owner。
        let mut state = State::default();
        let pending_id = ContextItemId::new();
        state
            .pending_external_cards
            .push((pending_id, "cardhash".into()));
        let mut io = ReconcileIo::default();
        io.rebuilt_candidates
            .push((test_item(pending_id, "claimed by a row"), "checksum".into()));
        let report = commit_reconcile(&mut state, io, 1, 1);
        assert_eq!(report.rebuilt, 0, "{report:?}");
        assert!(state.external.get(pending_id).is_none());
        assert_eq!(
            state.pending_external_cards.len(),
            1,
            "the pending row keeps its owner"
        );

        // 常驻正文持有（heap）：扫描快照之后被认领的 id 同样被拒。
        let mut state = State::default();
        let resident_id = ContextItemId::new();
        let resident = test_item(resident_id, "claimed by the heap");
        state.items.push(resident.clone());
        let mut io = ReconcileIo::default();
        io.rebuilt_candidates.push((resident, "checksum".into()));
        let report = commit_reconcile(&mut state, io, 1, 1);
        assert_eq!(report.rebuilt, 0, "{report:?}");
        assert!(state.external.get(resident_id).is_none());

        // 真孤儿：任何位置都无 owner，commit 照常接纳。
        let orphan = test_item(ContextItemId::new(), "true orphan");
        let orphan_id = orphan.id;
        let mut io = ReconcileIo::default();
        io.rebuilt_candidates.push((orphan, "checksum".into()));
        let report = commit_reconcile(&mut state, io, 1, 1);
        assert_eq!(report.rebuilt, 1, "a true orphan is adopted: {report:?}");
        assert!(state.external.get(orphan_id).is_some());
    }

    /// One reconcile pass over a store holding every damaged state at once:
    /// an owned blob, an orphan, a stale duplicate, an unparseable file, a
    /// tampered blob and an abandoned temp file. Each lands in exactly the
    /// right bucket, and the damaged evidence is quarantined, not deleted.
    #[tokio::test]
    async fn reconcile_classifies_every_blob_state_in_one_pass() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();

        let owned_id = ContextItemId::new();
        let owned = test_item(owned_id, "owned content");
        let owned_bytes = serde_json::to_vec(&owned).unwrap();
        let owned_checksum = externalize_async(dir.path(), owned_id, &owned_bytes)
            .await
            .unwrap();

        let orphan_id = ContextItemId::new();
        let orphan = test_item(orphan_id, "orphan content");
        externalize_async(dir.path(), orphan_id, &serde_json::to_vec(&orphan).unwrap())
            .await
            .unwrap();

        let stale_id = ContextItemId::new();
        let stale = test_item(stale_id, "stale content");
        externalize_async(dir.path(), stale_id, &serde_json::to_vec(&stale).unwrap())
            .await
            .unwrap();
        state.items.push(stale);

        let damaged_id = ContextItemId::new();
        std::fs::write(
            test_body_path(dir.path(), damaged_id),
            b"not a context item{{{",
        )
        .unwrap();

        let tampered_id = ContextItemId::new();
        let tampered = test_item(tampered_id, "tampered content");
        let tampered_checksum = externalize_async(
            dir.path(),
            tampered_id,
            &serde_json::to_vec(&tampered).unwrap(),
        )
        .await
        .unwrap();
        // Tamper after the entry captured its checksum: different bytes
        // under the same name.
        std::fs::write(
            test_body_path(dir.path(), tampered_id),
            serde_json::to_vec(&test_item(tampered_id, "changed content")).unwrap(),
        )
        .unwrap();

        let abandoned_id = ContextItemId::new();
        std::fs::write(dir.path().join(format!("{abandoned_id}.tmp")), b"partial").unwrap();

        let map_checksums: HashMap<_, _> = [
            (owned_id, Some(owned_checksum)),
            (tampered_id, Some(tampered_checksum)),
        ]
        .into_iter()
        .collect();
        let resident: HashSet<_> = [stale_id].into_iter().collect();
        let io = run_reconcile_io(dir.path(), &map_checksums, &resident).await;
        let report = commit_reconcile(&mut state, io, 2, 1);

        assert_eq!(report.scanned, 5, "five formal blobs scanned: {report:?}");
        assert_eq!(report.rebuilt, 1, "orphan rebuilt: {report:?}");
        assert_eq!(
            report.deleted_stale, 1,
            "stale duplicate removed: {report:?}"
        );
        assert_eq!(
            report.quarantined, 2,
            "damaged + tampered quarantined: {report:?}"
        );
        assert_eq!(report.temp_cleaned, 1, "abandoned temp removed: {report:?}");
        assert_eq!(report.io_errors, 0);
        assert!(
            test_body_path(&dir.path().join("quarantine"), damaged_id).exists(),
            "damaged evidence is preserved"
        );
        assert!(
            test_body_path(&dir.path().join("quarantine"), tampered_id).exists(),
            "tampered evidence is preserved"
        );
        assert!(
            state.external.get(orphan_id).is_some(),
            "the rebuilt orphan owns its blob"
        );
        assert!(
            state.external.iter().all(|e| e.item_id != stale_id),
            "the reclaimed id has no entry anymore"
        );
    }

    /// Restart with a quarantined owned blob: the owner entry retires with
    /// its blob, so the map never advertises content that moved to
    /// quarantine/. The evidence is preserved; a later pass can re-own a
    /// rebuilt file, never this one.
    #[tokio::test]
    async fn reconcile_retires_an_owner_whose_blob_was_quarantined() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();

        let id = ContextItemId::new();
        let item = test_item(id, "original body");
        let checksum = externalize_async(dir.path(), id, &serde_json::to_vec(&item).unwrap())
            .await
            .unwrap();
        state.external.push(to_external_entry(
            &item,
            make_context_ref(&item),
            1,
            1,
            Some(checksum.clone()),
        ));

        // Tamper after the entry captured its checksum: valid JSON, same
        // id, changed body — the exact substitution the ownership checksum
        // exists to detect.
        std::fs::write(
            test_body_path(dir.path(), id),
            serde_json::to_vec(&test_item(id, "substituted body")).unwrap(),
        )
        .unwrap();

        let owned: HashMap<_, _> = [(id, Some(checksum))].into_iter().collect();
        let io = run_reconcile_io(dir.path(), &owned, &HashSet::new()).await;
        let report = commit_reconcile(&mut state, io, 1, 1);

        assert_eq!(
            report.quarantined, 1,
            "tampered blob quarantined: {report:?}"
        );
        assert_eq!(
            report.owner_quarantined, 1,
            "the owning entry retired atomically: {report:?}"
        );
        assert!(
            state.external.get(id).is_none(),
            "the map must stop advertising the moved blob"
        );
        assert!(
            test_body_path(&dir.path().join("quarantine"), id).exists(),
            "the tampered evidence is preserved for inspection"
        );
        assert_eq!(state.external.len(), 0, "no entry survives the retire");
    }

    #[tokio::test]
    async fn reconcile_quarantines_an_oversized_owned_blob_without_loading_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let id = ContextItemId::new();
        let item = test_item(id, "owned descriptor");
        state.external.push(to_external_entry(
            &item,
            make_context_ref(&item),
            1,
            1,
            None,
        ));
        std::fs::write(
            test_body_path(dir.path(), id),
            vec![b'x'; MAX_CONTEXT_STORE_BLOB_BYTES + 1],
        )
        .unwrap();

        let owned: HashMap<_, _> = [(id, None)].into_iter().collect();
        let io = run_reconcile_io(dir.path(), &owned, &HashSet::new()).await;
        let report = commit_reconcile(&mut state, io, 1, 1);

        assert_eq!(report.quarantined, 1);
        assert_eq!(report.owner_quarantined, 1);
        assert!(state.external.get(id).is_none());
        assert!(
            report
                .reasons
                .iter()
                .any(|reason| reason.contains("oversized blob")),
            "the report must preserve the byte-bound reason: {report:?}"
        );
    }

    /// The ownership invariant after a full externalize → recall → reconcile
    /// cycle: every map entry has one readable blob whose bytes match the
    /// entry's captured checksum, and every formal blob has exactly one
    /// owner — no orphans, no dangling records.
    #[tokio::test]
    async fn reconcile_leaves_exactly_one_owner_per_blob() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();

        let mut ids = Vec::new();
        for index in 0..5 {
            let id = ContextItemId::new();
            let item = test_item(id, &format!("invariant item {index}"));
            let bytes = serde_json::to_vec(&item).unwrap();
            let checksum = externalize_async(dir.path(), id, &bytes).await.unwrap();
            state.external.push(to_external_entry(
                &item,
                make_context_ref(&item),
                1,
                1,
                Some(checksum),
            ));
            ids.push(id);
        }

        // Simulate a recall whose post-commit delete never ran: the content
        // is resident again but the blob is still on disk.
        let recalled = ids[0];
        state
            .items
            .push(test_item(recalled, "recalled invariant item"));
        state.external.retain(|e| e.item_id != recalled);

        let map_checksums: HashMap<_, _> = state
            .external
            .iter()
            .map(|e| (e.item_id, e.blob_checksum.clone()))
            .collect();
        let resident: HashSet<_> = state.items.iter().map(|i| i.id).collect();
        let io = run_reconcile_io(dir.path(), &map_checksums, &resident).await;
        let report = commit_reconcile(&mut state, io, 2, 1);
        assert_eq!(
            report.deleted_stale, 1,
            "recalled blob reclaimed: {report:?}"
        );

        // Every entry owns one readable blob matching its checksum.
        for entry in state.external.iter() {
            let bytes = std::fs::read(body_file_path(
                dir.path(),
                entry.item_id,
                entry.blob_checksum.as_deref(),
            ))
            .expect("every entry has a readable blob");
            let expected = entry
                .blob_checksum
                .clone()
                .expect("every entry captures a checksum");
            assert!(
                checksum_matches(&bytes, &expected),
                "blob matches its entry checksum"
            );
        }
        // Every formal blob is owned by exactly one entry.
        let formal: HashSet<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .map(|e| {
                parse_body_name(e.file_name().to_str().unwrap())
                    .unwrap()
                    .0
                    .to_string()
            })
            .collect();
        assert_eq!(
            formal.len(),
            state.external.len(),
            "no orphan or dangling blobs after reconcile"
        );
        assert!(formal.iter().all(|name| {
            state
                .external
                .iter()
                .any(|e| e.item_id.to_string() == *name)
        }));
    }

    #[tokio::test]
    async fn reconcile_quarantines_a_tampered_blob_against_its_entry_checksum() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let id = ContextItemId::new();
        let item = test_item(id, "original content");
        let checksum = externalize_async(dir.path(), id, &serde_json::to_vec(&item).unwrap())
            .await
            .unwrap();
        // Bit rot / tampering after the write: same id, different bytes.
        std::fs::write(
            test_body_path(dir.path(), id),
            serde_json::to_vec(&test_item(id, "changed content")).unwrap(),
        )
        .unwrap();

        let map_checksums: HashMap<_, _> = [(id, Some(checksum))].into_iter().collect();
        let io = run_reconcile_io(dir.path(), &map_checksums, &HashSet::new()).await;
        let report = commit_reconcile(&mut state, io, 1, 1);
        assert_eq!(
            report.quarantined, 1,
            "tampered blob quarantined: {report:?}"
        );
        assert!(
            test_body_path(&dir.path().join("quarantine"), id).exists(),
            "the corrupted evidence is preserved for inspection"
        );
        assert!(
            !test_body_path(dir.path(), id).exists(),
            "the corrupted blob no longer masquerades as a formal blob"
        );
    }

    /// Deterministic PRNG for the graph property test (no external
    /// dependency): a simple xorshift64*.
    struct TestRng(u64);

    impl TestRng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next_u64() % bound as u64) as usize
        }
    }

    /// Random-graph property test across every body location: the Storage
    /// GC plan must equal a manually computed strong-edge closure, and the
    /// delete pass must leave exactly the closure survivors alive — every
    /// strong-edge-reachable record (from resident roots or from
    /// non-deletable stored records) survives, and every weak-affinity
    /// link is ignored.
    #[test]
    fn storage_gc_strong_edge_closure_matches_manual_reachability() {
        let dir = tempfile::tempdir().unwrap();
        let config = store_config(dir.path());
        let mut rng = TestRng(0xC7C0_5EED_1234_5678); // deterministic seed
        let entry_count = 60;

        // Build the graph: every entry is external; semantics/retention
        // random; edges point at other entries with random kinds.
        let ids: Vec<ContextItemId> = (0..entry_count).map(|_| ContextItemId::new()).collect();
        let mut entries: Vec<(usize, ExternalizedContext)> = Vec::new();
        for index in 0..entry_count {
            let mut item = test_item(ids[index], &format!("graph item {index}"));
            item.semantic = if rng.below(4) == 0 {
                SemanticState::Live
            } else {
                SemanticState::Tombstoned
            };
            item.retention = if rng.below(10) == 0 {
                ContextRetention::Pinned
            } else {
                ContextRetention::Working
            };
            for _ in 0..rng.below(4) {
                let target = ids[rng.below(entry_count)];
                let strong = rng.below(2) == 0;
                item.dependencies.push(DependencyEdge {
                    target,
                    kind: if strong {
                        agent_contracts::DependencyKind::DerivedFrom
                    } else {
                        agent_contracts::DependencyKind::SharesEntities
                    },
                });
            }
            let reference = externalize(dir.path(), &item).unwrap();
            let entry = to_external_entry(&item, reference, 1, 1, None);
            entries.push((index, entry));
        }

        // Resident/warm roots: a handful of items citing random entries
        // with random edge kinds.
        let mut state = State::default();
        for _ in 0..6 {
            let mut item = test_item(ContextItemId::new(), "resident root");
            for _ in 0..2 {
                let target = ids[rng.below(entry_count)];
                let strong = rng.below(2) == 0;
                item.dependencies.push(DependencyEdge {
                    target,
                    kind: if strong {
                        agent_contracts::DependencyKind::EvidenceFor
                    } else {
                        agent_contracts::DependencyKind::SharesEntities
                    },
                });
            }
            state.items.push(item);
        }
        for (_, entry) in entries {
            state.external.push(entry);
        }

        // Manual closure, mirroring `plan_storage_gc` exactly.
        let non_deletable = |entry: &ExternalizedContext| {
            !entry.semantic.is_dead()
                || matches!(
                    entry.retention,
                    ContextRetention::Pinned | ContextRetention::Durable
                )
        };
        let mut protected: HashSet<ContextItemId> = state
            .items
            .iter()
            .chain(state.eviction_buffer.iter())
            .flat_map(|item| {
                item.dependencies
                    .iter()
                    .filter(|edge| edge.kind.protects_storage())
                    .map(|edge| edge.target)
            })
            .collect();
        loop {
            let mut grew = false;
            for entry in &state.external {
                let contributes = protected.contains(&entry.item_id) || non_deletable(entry);
                if !contributes {
                    continue;
                }
                for edge in &entry.dependencies {
                    if edge.kind.protects_storage() && protected.insert(edge.target) {
                        grew = true;
                    }
                }
            }
            if !grew {
                break;
            }
        }

        let now_tick = 100;
        let plan = plan_storage_gc(
            &state,
            &config,
            now_tick,
            &[],
            true,
            crate::engine::HydrationOutcome::complete(),
        );
        let planned: HashSet<ContextItemId> = plan.candidates.iter().map(|(id, _)| *id).collect();

        // The manual closure's complement: dead, retention-eligible, old and
        // unreachable entries — exactly what the plan must select.
        let expected: HashSet<ContextItemId> = state
            .external
            .iter()
            .filter(|entry| {
                entry.semantic.is_dead()
                    && !matches!(
                        entry.retention,
                        ContextRetention::Pinned | ContextRetention::Durable
                    )
                    && !protected.contains(&entry.item_id)
                    && now_tick.saturating_sub(entry.externalized_at_tick)
                        >= config.storage_ttl_ticks
            })
            .map(|entry| entry.item_id)
            .collect();

        assert_eq!(
            planned, expected,
            "the plan must match the manual strong-edge closure exactly"
        );

        // Liveness: run the full delete pass; survivors are exactly the
        // non-candidates.
        let report = run_storage_gc(&mut state, &config, now_tick);
        assert_eq!(report.deleted, planned.len(), "{report:?}");
        for entry in state.external.iter() {
            assert!(
                !planned.contains(&entry.item_id),
                "a planned deletion must not survive"
            );
            assert!(
                non_deletable(entry) || protected.contains(&entry.item_id),
                "a strong-edge-reachable or non-deletable record must survive"
            );
        }
    }

    /// R02 (safety): an owner spilled into the externalize-retry list is a
    /// strong-reference root exactly like the same owner living in the heap.
    /// Both cite the same terminal evidence blob with the same strong edge;
    /// Storage GC must not delete the evidence under either ownership —
    /// deleting it under the pending one would break the retry itself: the
    /// write eventually lands into a state whose evidence is already gone.
    #[test]
    fn storage_gc_keeps_evidence_referenced_by_a_pending_retry_owner() {
        let dir = tempfile::tempdir().unwrap();
        let config = store_config(dir.path());
        let now_tick = 100;

        // A real evidence blob on disk with the exact deletion profile:
        // semantically dead, Working retention, past the storage TTL, and
        // nothing citing it except the owner under test.
        let evidence_id = ContextItemId::new();
        let evidence = test_item(evidence_id, "terminal evidence body");
        let reference = externalize(dir.path(), &evidence).unwrap();
        let mut entry = to_external_entry(&evidence, reference, 0, 0, None);
        entry.semantic = SemanticState::Tombstoned;
        entry.retention = ContextRetention::Working;
        let blob_path = file_path(dir.path(), evidence_id);

        let pending_owner = |id: ContextItemId| {
            let mut owner = test_item(id, "live owner waiting on the store");
            owner.dependencies.push(DependencyEdge {
                target: evidence_id,
                kind: agent_contracts::DependencyKind::DerivedFrom,
            });
            owner
        };

        // Control group: the owner in the resident heap — the strong edge
        // keeps the evidence (known-good behaviour).
        {
            let mut state = State::default();
            state.external.push(entry.clone());
            state.items.push(pending_owner(ContextItemId::new()));
            let report = run_storage_gc(&mut state, &config, now_tick);
            assert_eq!(
                report.deleted, 0,
                "a heap owner's strong edge keeps the evidence: {report:?}"
            );
            assert!(blob_path.exists(), "the control blob survives");
            assert!(
                state.external.get(evidence_id).is_some(),
                "the control map entry survives"
            );
        }

        // Experiment: the identical owner (live, same strong edge) spilled
        // into the externalize-retry list by a failed store write. The edge
        // must protect the evidence exactly the same way.
        {
            let mut state = State::default();
            state.external.push(entry);
            state
                .pending_externalize_retry
                .push(pending_owner(ContextItemId::new()));
            let report = run_storage_gc(&mut state, &config, now_tick);
            assert_eq!(
                report.deleted, 0,
                "a pending-retry owner is a strong-reference root too: {report:?}"
            );
            assert!(
                blob_path.exists(),
                "the evidence blob must survive while its owner waits for the retry"
            );
            assert!(
                state.external.get(evidence_id).is_some(),
                "the map entry must survive alongside the blob"
            );
        }
    }

    /// A quarantine that fails (rename error, quarantine dir unusable) must
    /// not retire the owner: the rejected blob stays on its formal path, so
    /// the next scan sees the same rejection. Retiring the owner anyway
    /// would turn the still-present file into an ownerless blob the next
    /// pass re-owns under the tampered content's checksum — one integrity
    /// rejection dissolving into acceptance.
    #[tokio::test]
    async fn quarantine_failure_keeps_the_owner_and_the_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let item = test_item(ContextItemId::new(), "owned content");
        let context_ref = externalize(dir.path(), &item).unwrap();
        let owned_checksum = checksum_hex(&std::fs::read(file_path(dir.path(), item.id)).unwrap());
        // Tamper the blob after the owning entry captured its checksum...
        std::fs::write(file_path(dir.path(), item.id), b"tampered content").unwrap();
        // ...and break quarantine: a regular file where the directory
        // should be, so every rename into it fails while the rejected blob
        // stays on its formal path.
        std::fs::write(dir.path().join("quarantine"), b"not a directory").unwrap();

        let mut map = HashMap::new();
        map.insert(item.id, Some(owned_checksum));
        let resident = HashSet::new();
        let io = run_reconcile_io(dir.path(), &map, &resident).await;
        assert!(
            io.io_errors >= 1,
            "the failed move must surface as an IO error"
        );
        assert_eq!(io.quarantined, 0);
        assert!(
            io.owner_quarantined_ids.is_empty(),
            "a failed quarantine must not retire the owner"
        );

        let mut state = State::default();
        state.external.push(to_external_entry(
            &item,
            context_ref,
            0,
            0,
            map.get(&item.id).cloned().flatten(),
        ));
        let report = commit_reconcile(&mut state, io, 0, 0);
        assert_eq!(report.owner_quarantined, 0);
        assert!(
            state.external.get(item.id).is_some(),
            "the owner keeps owning (and rejecting) the blob"
        );

        // Second scan with the owner still in place: the tampered file is
        // not re-owned as a fresh baseline — the rejection stands.
        let map2: HashMap<_, _> = state
            .external
            .iter()
            .map(|entry| (entry.item_id, entry.blob_checksum.clone()))
            .collect();
        let io2 = run_reconcile_io(dir.path(), &map2, &resident).await;
        assert!(
            io2.rebuilt_candidates.is_empty(),
            "a once-rejected blob must not become an ownerless rebuild"
        );
        assert!(io2.owner_quarantined_ids.is_empty());
        assert!(
            io2.reasons
                .iter()
                .any(|reason| reason.contains("could not quarantine")),
            "the failed quarantine stays explainable: {:?}",
            io2.reasons
        );
    }

    /// An owner whose blob file is missing is a dangling reference: the
    /// reconcile cannot rebuild it, so it is surfaced as a reason row
    /// instead of silence (reads of that entry fail closed with Missing).
    #[tokio::test]
    async fn dangling_owner_is_reported_not_silently_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let mut map = HashMap::new();
        map.insert(ContextItemId::new(), Some("deadbeef".to_string()));
        let io = run_reconcile_io(dir.path(), &map, &HashSet::new()).await;
        assert_eq!(io.scanned, 0);
        assert!(
            io.reasons
                .iter()
                .any(|reason| reason.contains("dangling owner")),
            "the dangling owner must be reported: {:?}",
            io.reasons
        );
    }
}

// Search A/B harness: this SAME module runs against the pre-change
// implementation (a HEAD worktree) and against the current one, measuring
// store-level `search_catalog` hit rate and latency on a fixed non-file
// corpus (Decision summaries/entities; file identity is out of scope).
// Assertions cover only implementation-independent invariants so both
// trees pass; the printed table carries the before/after numbers.
#[cfg(test)]
mod search_ab {
    use super::{search_catalog, to_external_entry};
    use crate::engine::{SimpleContextConfig, State};
    use crate::item::make_item;
    use agent_contracts::{
        ContextItem, ContextItemId, ContextKind, ContextRef, ContextRetention, ContextScope,
        ContextSearchQuery, ExternalizedContext,
    };
    use std::collections::HashMap;
    use std::hint::black_box;
    use std::time::Instant;

    const LIMIT: usize = 50;
    const ROUNDS: u32 = 200;

    // Filler vocabulary shares no word with any planted needle token.
    const TOPICS: [&str; 16] = [
        "logging",
        "metrics",
        "tracing",
        "config",
        "schema",
        "migration",
        "index",
        "queue",
        "worker",
        "cron",
        "tls",
        "dns",
        "proxy",
        "router",
        "bundle",
        "parser",
    ];
    const VERBS: [&str; 8] = [
        "enabled",
        "disabled",
        "tuned",
        "documented",
        "reviewed",
        "deferred",
        "pinned",
        "audited",
    ];

    struct Case {
        name: &'static str,
        category: &'static str,
        needle: &'static str,
        /// Keys into the planted-id map marking the relevant docs.
        relevant: &'static [&'static str],
    }

    fn decision(state: &State, content: &str, tick: u64) -> ContextItem {
        let mut item = make_item(
            state,
            &SimpleContextConfig::default(),
            content.to_string(),
            ContextKind::Decision,
            ContextScope::Task,
            ContextRetention::Working,
            0.6,
            Some("ab".into()),
        );
        item.last_access_tick = tick;
        item
    }

    fn stored_entry(item: &ContextItem, tick: u64) -> ExternalizedContext {
        let reference = ContextRef {
            uri: format!("context://run/{}", item.id),
            item_id: item.id,
            kind: item.kind,
            scope: item.scope,
            summary: item.content.clone(),
            created_tick: 0,
        };
        let mut entry = to_external_entry(item, reference, tick, 1, None);
        entry.last_access_tick = tick;
        entry
    }

    fn push_resident(
        state: &mut State,
        ids: &mut HashMap<&'static str, ContextItemId>,
        key: &'static str,
        content: &str,
        tick: u64,
    ) {
        let item = decision(state, content, tick);
        ids.insert(key, item.id);
        state.items.push(item);
    }

    fn push_stored(
        state: &mut State,
        ids: &mut HashMap<&'static str, ContextItemId>,
        key: &'static str,
        content: &str,
        tick: u64,
    ) {
        let item = decision(state, content, tick);
        ids.insert(key, item.id);
        let entry = stored_entry(&item, tick);
        state.external.push(entry);
    }

    #[test]
    fn ab_report() {
        let build_start = Instant::now();
        let mut state = State::default();
        let mut ids: HashMap<&'static str, ContextItemId> = HashMap::new();

        // Planted docs. Multi-word needles are never contiguous in any
        // summary; partial-overlap distractors must never merge-match.
        push_resident(
            &mut state,
            &mut ids,
            "auth",
            "Decision: auth service token refresh timeout raised after load test",
            100,
        );
        push_resident(
            &mut state,
            &mut ids,
            "pool",
            "Decision: db pool sized for burst traffic; connection breaker added",
            110,
        );
        push_resident(
            &mut state,
            &mut ids,
            "retry",
            "Decision: retry jitter added for flaky network calls under packet loss",
            120,
        );
        push_resident(
            &mut state,
            &mut ids,
            "pcache",
            "Decision: cache eviction switched to lru approximation under memory pressure",
            125,
        );
        push_resident(
            &mut state,
            &mut ids,
            "entity",
            "Decision: promote AuthGatewayService to production ring next week",
            130,
        );
        push_resident(
            &mut state,
            &mut ids,
            "d_timeout",
            "Decision: timeout budget documented for batch jobs",
            0,
        );
        push_resident(
            &mut state,
            &mut ids,
            "d_pool",
            "Decision: pool drain procedure sketched for maintenance",
            0,
        );
        push_resident(
            &mut state,
            &mut ids,
            "d_cache",
            "Decision: cache warmup ordering sketched for rollout",
            0,
        );
        let filler = |i: usize| {
            format!(
                "Decision: {} setup {} for component{}",
                TOPICS[i % TOPICS.len()],
                VERBS[(i / TOPICS.len()) % VERBS.len()],
                i
            )
        };
        let resident_count = 8 + 3 + 400;
        for i in 0..400 {
            let item = decision(&state, &filler(i), 0);
            state.items.push(item);
        }
        push_stored(
            &mut state,
            &mut ids,
            "rollback",
            "Decision: deploy rollback shortened to a one-hour window",
            140,
        );
        push_stored(
            &mut state,
            &mut ids,
            "secret",
            "Decision: secret rotation enforced nightly; lease bound to prod keys",
            150,
        );
        let stored_count = 2 + 100;
        for i in 400..500 {
            let item = decision(&state, &filler(i), 0);
            let entry = stored_entry(&item, 0);
            state.external.push(entry);
        }

        state
            .catalog
            .rebuild(&state.items[..], &[], &[], &state.external[..]);
        println!(
            "AB,meta,resident={},stored={},build_and_rebuild_us={}",
            resident_count,
            stored_count,
            build_start.elapsed().as_micros()
        );

        let cases = [
            Case {
                name: "auth_timeout",
                category: "multi_word",
                needle: "auth timeout",
                relevant: &["auth"],
            },
            Case {
                name: "connection_pool",
                category: "multi_word",
                needle: "connection pool",
                relevant: &["pool"],
            },
            Case {
                name: "retry_flaky_network",
                category: "multi_word",
                needle: "retry flaky network",
                relevant: &["retry"],
            },
            Case {
                name: "cache_eviction_lru",
                category: "multi_word",
                needle: "cache eviction lru",
                relevant: &["pcache"],
            },
            Case {
                name: "rollback_window_stored",
                category: "stored_multi_word",
                needle: "rollback window",
                relevant: &["rollback"],
            },
            Case {
                name: "secret_rotation_stored",
                category: "stored_multi_word",
                needle: "secret rotation lease",
                relevant: &["secret"],
            },
            Case {
                name: "exact_entity",
                category: "legacy_exact",
                needle: "AuthGatewayService",
                relevant: &["entity"],
            },
            Case {
                name: "exact_entity_lowercase",
                category: "legacy_exact",
                needle: "authgatewayservice",
                relevant: &["entity"],
            },
            Case {
                name: "entity_substring",
                category: "legacy_substring",
                needle: "gatewayservice",
                relevant: &["entity"],
            },
            Case {
                name: "absent_terms",
                category: "control",
                needle: "zzqq noth1ng",
                relevant: &[],
            },
        ];

        println!("AB,row,name,category,hit1,hit5,first_rank,total_hits,us_per_query");
        let mut first_rank_by_case: Vec<Option<usize>> = Vec::new();
        let mut sequences: Vec<Vec<ContextItemId>> = Vec::new();
        for case in &cases {
            let relevant_ids: Vec<ContextItemId> = case
                .relevant
                .iter()
                .filter_map(|k| ids.get(*k).copied())
                .collect();
            let start = Instant::now();
            let mut last_hits: Vec<ContextItemId> = Vec::new();
            for _ in 0..ROUNDS {
                let hits = search_catalog(&state, &ContextSearchQuery::new(case.needle, LIMIT));
                last_hits = hits.iter().map(|e| e.item_id).collect();
            }
            black_box(&last_hits);
            let us = start.elapsed().as_secs_f64() * 1e6 / f64::from(ROUNDS);

            let total = last_hits
                .iter()
                .filter(|id| relevant_ids.contains(id))
                .count();
            let first_rank = last_hits
                .iter()
                .position(|id| relevant_ids.contains(id))
                .map(|p| p + 1);
            first_rank_by_case.push(first_rank);
            sequences.push(last_hits);
            let hit1 = u32::from(first_rank == Some(1));
            let hit5 = u32::from(first_rank.is_some_and(|r| r <= 5));
            let rank = first_rank.map_or("-".to_string(), |r| r.to_string());
            println!(
                "AB,row,{},{},{},{},{},{},{:.1}",
                case.name, case.category, hit1, hit5, rank, total, us
            );
        }

        // Determinism: a second pass must reproduce identical id order.
        for (case, first) in cases.iter().zip(sequences.clone()) {
            let again = search_catalog(&state, &ContextSearchQuery::new(case.needle, LIMIT));
            let again_ids: Vec<ContextItemId> = again.iter().map(|e| e.item_id).collect();
            assert_eq!(first, again_ids, "case {} must be deterministic", case.name);
        }

        // Implementation-independent invariants (hold on BOTH sides).
        for (case, first_rank) in cases.iter().zip(&first_rank_by_case) {
            if case.category == "control" {
                assert_eq!(*first_rank, None, "absent terms must stay empty");
            }
            if case.category == "legacy_exact" || case.category == "legacy_substring" {
                assert_eq!(
                    *first_rank,
                    Some(1),
                    "legacy whole-hit semantics must survive: {}",
                    case.name
                );
            }
        }

        // Category rollup.
        let mut categories: Vec<(&str, usize, u32, u32)> = Vec::new();
        for (case, first_rank) in cases.iter().zip(&first_rank_by_case) {
            let entry = categories
                .iter_mut()
                .find(|(name, _, _, _)| *name == case.category);
            let hit1 = u32::from(*first_rank == Some(1));
            let hit5 = u32::from(first_rank.is_some_and(|r| r <= 5));
            match entry {
                Some(row) => {
                    row.1 += 1;
                    row.2 += hit1;
                    row.3 += hit5;
                }
                None => categories.push((case.category, 1, hit1, hit5)),
            }
        }
        for (category, n, hit1, hit5) in categories {
            println!("AB,summary,{category},cases={n},hit1={hit1}/{n},hit5={hit5}/{n}");
        }
    }
}
