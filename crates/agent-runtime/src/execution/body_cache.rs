//! Current-turn protocol body cache.
//!
//! 目标群体：读取或已提交编辑的完整正文被 turn checkpoint 截掉、身份头还在、模型
//! 只好原样重读的那批调用（实测 motive=protocol_checkpoint_body_missing）。
//! 缓存把最近几份正文留在 ActiveTurn 内存里，组装下一轮请求时按严格
//! 条件回注，减少正文丢失引起的重读机会。
//!
//! 边界：条目不进 Context 引擎、不被 admit、不落盘——它只是
//! `ModelInput` 组装时的一次性输入，随轮结束消失。Known mutation 使对
//! 应 path 失效；Unknown mutation 使全部失效（保守）。
//!
//! 覆盖真值：条目保留 `path@revision` 之外的**真实暴露范围与完整性**
//! （F01）。回注只发生在本轮真正进入请求的那些行上，所以「缓存里存在
//! 某个片段」永远不等于「整个文件已经可见」——`path@digest` 命中只
//! 说明身份已知，不构成整文件覆盖证明。

use std::collections::VecDeque;

use agent_contracts::{ArtifactLocator, FileBodyWindow};

/// Maximum retained windows across all files, including cold-loaded reads.
pub(crate) const MAX_PROTOCOL_BODIES: usize = MAX_CARRIED_READS;
/// A normal bounded tool window may exceed 8KiB. Let complete windows share
/// the same aggregate budget instead of rejecting them at a smaller row cap.
pub(crate) const MAX_PROTOCOL_BODY_BYTES: usize = 16 * 1024;
pub(crate) const MAX_PROTOCOL_BODY_TOTAL_BYTES: usize = 32 * 1024;
pub(crate) const MAX_CARRIED_READS: usize = 8;
const MAX_BACKGROUND_REFERENCES: usize = 128;
pub(crate) const CARRIED_READ_OWNER: &str = "runtime-read-window";

pub(crate) fn covers_read_window(available: &FileBodyWindow, requested: &FileBodyWindow) -> bool {
    available == requested
        || agent_contracts::visible_body_windows_cover(
            std::slice::from_ref(available),
            &requested.path,
            requested.revision.as_deref(),
            requested.start_line,
            requested.end_line,
        ) && (!requested.covers_file || available.covers_file)
}

/// Strip transport line numbering only when the resulting whole file
/// matches the trusted revision byte-for-byte. Ranged and mixed-EOL
/// observations keep the original renderer and numbering.
pub(crate) fn compact_whole_read(window: &FileBodyWindow, body: &str) -> Option<String> {
    if !window.complete || !window.covers_file || window.start_line != Some(1) {
        return None;
    }
    let revision = window
        .revision
        .as_deref()?
        .parse::<agent_contracts::ContentDigest>()
        .ok()?;
    let (header, numbered) = body.split_once('\n')?;
    if !header.starts_with("file=") {
        return None;
    }
    let field = |name: &str| header.split_once(name)?.1.split_ascii_whitespace().next();
    let style = field(" line_ending=")?;
    let separator = match style {
        "lf" => "\n",
        "crlf" => "\r\n",
        "none" => "",
        _ => return None,
    };
    let end = window.end_line? as usize;
    if style == "none" && end != 1 {
        return None;
    }
    let eof = match field(" eof=")? {
        "none" => "",
        ending if ending == style => separator,
        _ => return None,
    };
    let mut decoded = String::with_capacity(numbered.len());
    let mut count = 0;
    for line in numbered.split_terminator('\n') {
        let (number, text) = line.split_once(" | ")?;
        count += 1;
        if number.trim().parse::<usize>().ok()? != count || count > end {
            return None;
        }
        if count > 1 {
            decoded.push_str(separator);
        }
        decoded.push_str(text);
    }
    decoded.push_str(eof);
    (count == end && agent_contracts::ContentDigest::sha256_bytes(decoded.as_bytes()) == revision)
        .then_some(decoded)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CarriedReadBody {
    pub window: FileBodyWindow,
    pub artifact_ref: String,
}

impl CarriedReadBody {
    pub(crate) fn validate(&self) -> bool {
        self.window.complete
            && agent_contracts::resource_path_has_exact_identity(&self.window.path)
            && self
                .window
                .revision
                .as_deref()
                .is_some_and(|value| !value.is_empty() && value.len() <= 128)
            && (self.window.covers_file
                || matches!((self.window.start_line, self.window.end_line),
                    (Some(start), Some(end)) if start > 0 && start <= end))
            && ArtifactLocator::parse_sealed(&self.artifact_ref)
                .is_ok_and(|locator| locator.owner() == CARRIED_READ_OWNER)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProtocolBodyEntry {
    path: String,
    digest: String,
    body: String,
    /// 这条正文实际暴露的范围与完整性；`None` 表示来源没有给出可信
    /// 窗口（未知范围），此时它不能作为任何覆盖证明。
    window: Option<FileBodyWindow>,
    /// Unknown mutation 后置 true：字节保留但不再视为当前可用。
    dormant: bool,
    carried: bool,
}

/// record 的结果：入账 / 超限拒收 / 空值忽略。超限计入
/// oversize 账目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyRecordOutcome {
    Stored,
    Oversize,
    Empty,
}

/// 自上一条账目以来的增量计数。actor 在每次模型输入
/// 组装后 drain 一次，以 `ProtocolBodyCacheStats` 事件出账，报告可以
/// 从事件流独立验证命中率，而不是靠推断。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ProtocolBodyCacheDeltas {
    /// 物理丢弃的条目数（Known mutation 触碰对应 path、或 LRU 挤出）。
    pub invalidated: u64,
    /// 因 Unknown footprint 被挂起（休眠保留字节）的条数。身份经
    /// BeforeModel 重验证恢复 Fresh 后可再次回注——CachedBytesPresent
    /// ≠ BodyCurrentlyTrusted。
    pub suspended: u64,
    /// 因超过单份正文字节上限被拒绝缓存的正文数。
    pub oversize: u64,
}

/// ActiveTurn 生命周期的小 LRU：key = path，命中要求 digest 一致。
#[derive(Debug, Clone, Default)]
pub(crate) struct ProtocolBodyCache {
    entries: VecDeque<ProtocolBodyEntry>,
    pending: ProtocolBodyCacheDeltas,
    // Sealed references for this open turn. The body LRU may evict bytes
    // without making a previously offered reference unusable.
    background_references: VecDeque<CarriedReadBody>,
    /// Temporary sealed-body failures from the preceding request preparation.
    pub(crate) carried_read_retries: Vec<String>,
}

impl ProtocolBodyCache {
    pub(crate) fn remember_background_read(&mut self, read: &CarriedReadBody) {
        self.background_references
            .retain(|prior| prior.window != read.window);
        self.background_references.push_front(read.clone());
        self.background_references
            .truncate(MAX_BACKGROUND_REFERENCES);
    }

    pub(crate) fn background_reads(&self) -> impl Iterator<Item = &CarriedReadBody> {
        self.background_references.iter()
    }

    /// Record an observed body window. Same-revision disjoint windows share
    /// the fixed byte/entry cap; repeated windows refresh only their own row.
    ///
    /// `window` 是这份正文实际暴露的范围与完整性（来自原生读取或已提交正文的可信
    /// metadata）。`None` 表示范围未知；未知范围不得被当作整文件覆盖，
    /// 但仍可回注正文（回注的资格由身份与 Fresh 事实决定，不由覆盖证明
    /// 决定）。
    pub(crate) fn record(
        &mut self,
        path: &str,
        digest: &str,
        body: &str,
        window: Option<FileBodyWindow>,
    ) -> BodyRecordOutcome {
        if path.is_empty() || digest.is_empty() || body.is_empty() {
            return BodyRecordOutcome::Empty;
        }
        if body.len() > MAX_PROTOCOL_BODY_BYTES {
            self.pending.oversize += 1;
            return BodyRecordOutcome::Oversize;
        }
        let window = window.filter(|window| {
            window.path == path
                && window
                    .revision
                    .as_deref()
                    .is_none_or(|revision| revision == digest)
        });
        // Retain disjoint windows of the same revision under the SAME byte
        // and entry caps. A new revision invalidates every old window.
        self.entries.retain(|entry| {
            entry.path != path || (entry.digest == digest && entry.window != window)
        });
        self.entries.push_back(ProtocolBodyEntry {
            path: path.to_string(),
            digest: digest.to_string(),
            body: body.to_string(),
            // A window that names a different path/revision than the entry
            // itself cannot describe this body; drop it rather than let a
            // mismatched interval prove coverage for the wrong identity.
            window,
            dormant: false,
            carried: false,
        });
        while self.entries.len() > MAX_PROTOCOL_BODIES
            || self
                .entries
                .iter()
                .map(|entry| entry.body.len())
                .sum::<usize>()
                > MAX_PROTOCOL_BODY_TOTAL_BYTES
        {
            self.entries.pop_front();
        }
        BodyRecordOutcome::Stored
    }

    pub(crate) fn record_carried(&mut self, window: FileBodyWindow, body: &str) {
        let Some(revision) = window.revision.clone() else {
            return;
        };
        let path = window.path.clone();
        if self.record(&path, &revision, body, Some(window)) == BodyRecordOutcome::Stored {
            self.entries.back_mut().expect("stored read window").carried = true;
        }
    }

    /// A resident carried window can return directly to the prompt once
    /// its source is Fresh again. This lookup alone grants no coverage.
    pub(crate) fn has_carried_window(&self, window: &FileBodyWindow) -> bool {
        self.entries.iter().any(|entry| {
            entry.carried
                && entry
                    .window
                    .as_ref()
                    .is_some_and(|w| covers_read_window(w, window))
        })
    }

    /// Exact resident bytes for an already revalidated window. No artifact
    /// lookup and no read permission are implied by this cache lookup.
    pub(crate) fn carried_text(&self, window: &FileBodyWindow) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| {
                entry.carried
                    && entry.window.as_ref() == Some(window)
                    && entry.path == window.path
                    && Some(&entry.digest) == window.revision.as_ref()
            })
            .map(|e| e.body.as_str())
    }

    /// Known mutation：这个 path 的旧正文不再是当前身份。返回失效条数。
    pub(crate) fn invalidate_path(&mut self, path: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.path != path);
        self.pending.invalidated += (before - self.entries.len()) as u64;
        before - self.entries.len()
    }

    /// Unknown mutation：无法知道改了什么，全部条目休眠而非物理删除
    /// （Unknown ≠ False 的延伸）。之后 BeforeModel 的
    /// 本地重验证若证明 path@digest 未变，条目恢复可回注；确实变了
    /// 则永远过不了身份门，由 LRU 自然淘汰。返回挂起条数。
    pub(crate) fn suspend_all(&mut self) -> usize {
        let mut suspended: usize = 0;
        for entry in &mut self.entries {
            if !entry.dormant {
                entry.dormant = true;
                suspended += 1;
            }
        }
        self.pending.suspended += suspended as u64;
        suspended
    }

    /// 取走自上一条账目以来的增量计数。
    pub(crate) fn drain_deltas(&mut self) -> ProtocolBodyCacheDeltas {
        std::mem::take(&mut self.pending)
    }

    /// 当前可回注行：(identity, body, window)，最新在前。Active 条目直接
    /// 可选；Dormant 条目只有在事实表里同 path@digest 重新成为 Fresh
    /// （BeforeModel 重验证通过）时才恢复资格。调用方仍会核对
    /// checkpoint 是否真的截掉了正文。
    ///
    /// `window` 保留条目真实的暴露范围与完整性：回注时用它证明覆盖，
    /// 而不是假定整文件可见（F01）。
    pub(crate) fn eligible_rows(
        &self,
        fresh_identities: &[(String, String)],
    ) -> Vec<crate::prompt::ProtocolBodyRow> {
        self.entries
            .iter()
            .rev()
            .filter(|entry| {
                !entry.dormant
                    || fresh_identities
                        .iter()
                        .any(|(path, digest)| path == &entry.path && digest == &entry.digest)
            })
            .map(|entry| crate::prompt::ProtocolBodyRow {
                identity: format!("{}@{}", entry.path, entry.digest),
                body: entry.body.clone(),
                window: entry.window.clone(),
                carried: entry.carried,
                view_focus: false,
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn lookup(&self, path: &str, digest: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| entry.path == path && entry.digest == digest)
            .map(|entry| entry.body.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(path: &str, revision: &str, start: u32, end: u32) -> FileBodyWindow {
        FileBodyWindow {
            path: path.into(),
            revision: Some(revision.into()),
            start_line: Some(start),
            end_line: Some(end),
            covers_file: false,
            complete: true,
        }
    }

    #[test]
    fn resident_carried_bytes_skip_another_open_only_for_the_covered_version() {
        let mut cache = ProtocolBodyCache::default();
        cache.record_carried(window("file.rs", "r1", 1, 4), "retained text");
        cache.suspend_all();
        assert!(cache.has_carried_window(&window("file.rs", "r1", 2, 3)));
        assert!(!cache.has_carried_window(&window("file.rs", "r1", 3, 7)));
        assert!(!cache.has_carried_window(&window("file.rs", "r2", 2, 3)));
        assert!(cache.eligible_rows(&[]).is_empty());
    }

    #[test]
    fn compact_whole_read_requires_the_original_bytes() {
        let cases = [
            (
                "a\n\n  b\n",
                "lf",
                "lf",
                "     1 | a\n     2 | \n     3 |   b",
                3,
            ),
            ("a\r\n  b", "crlf", "none", "     1 | a\n     2 |   b", 2),
            ("a", "none", "none", "     1 | a", 1),
        ];
        for (source, style, eof, numbered, end) in cases {
            let revision = agent_contracts::ContentDigest::sha256_bytes(source.as_bytes());
            let mut file = window("file.txt", &revision.to_string(), 1, end);
            file.covers_file = true;
            let body = format!("file=file.txt line_ending={style} eof={eof}\n{numbered}");
            assert_eq!(compact_whole_read(&file, &body).as_deref(), Some(source));
            assert!(compact_whole_read(&file, &body.replace("1 | a", "1 | z")).is_none());
            assert!(compact_whole_read(&file, &body.replace("1 | a", "9 | a")).is_none());
            assert!(compact_whole_read(&file, &body.replace("line_ending=", "other=")).is_none());
            file.covers_file = false;
            assert!(compact_whole_read(&file, &body).is_none());
            file.covers_file = true;
            file.complete = false;
            assert!(compact_whole_read(&file, &body).is_none());
        }
    }

    #[test]
    fn record_is_bounded_and_lru_evicts_oldest() {
        let mut cache = ProtocolBodyCache::default();
        for index in 0..(MAX_PROTOCOL_BODIES + 2) {
            cache.record(&format!("src/f{index}.rs"), "r1", "body", None);
        }
        assert_eq!(cache.len(), MAX_PROTOCOL_BODIES);
        // 最老的两个被挤出；最新的在 rows 首位。
        assert!(cache.lookup("src/f0.rs", "r1").is_none());
        let rows = cache.eligible_rows(&[]);
        assert_eq!(
            rows[0].identity,
            format!("src/f{}.rs@r1", MAX_PROTOCOL_BODIES + 1)
        );
    }

    #[test]
    fn same_revision_windows_survive_repeats_but_changes_invalidate_all() {
        let mut cache = ProtocolBodyCache::default();
        cache.record("a", "v1", "first", Some(window("a", "v1", 1, 10)));
        cache.record("a", "v1", "second", Some(window("a", "v1", 101, 110)));
        cache.record("a", "v1", "first", Some(window("a", "v1", 1, 10)));
        assert_eq!(cache.len(), 2);
        cache.suspend_all();
        assert!(cache.eligible_rows(&[]).is_empty());
        assert_eq!(cache.eligible_rows(&[("a".into(), "v1".into())]).len(), 2);
        cache.record("a", "v2", "new", Some(window("a", "v2", 1, 10)));
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.eligible_rows(&[])[0].identity, "a@v2");
    }

    #[test]
    fn oversized_bodies_are_never_cached() {
        let mut cache = ProtocolBodyCache::default();
        let big = "x".repeat(MAX_PROTOCOL_BODY_BYTES + 1);
        assert_eq!(
            cache.record("src/big.rs", "r1", &big, None),
            BodyRecordOutcome::Oversize
        );
        assert_eq!(cache.len(), 0);
        // 超限拒收计入增量账目，drain 后归零。
        assert_eq!(cache.drain_deltas().oversize, 1);
        assert_eq!(cache.drain_deltas(), ProtocolBodyCacheDeltas::default());
    }

    #[test]
    fn larger_windows_share_a_fixed_total_byte_budget() {
        let mut cache = ProtocolBodyCache::default();
        for i in 0..6 {
            cache.record(&format!("f{i}"), "v1", &"x".repeat(10_000), None);
        }
        let rows = cache.eligible_rows(&[]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].identity, "f5@v1");
        assert!(rows.iter().map(|r| r.body.len()).sum::<usize>() <= MAX_PROTOCOL_BODY_TOTAL_BYTES);
    }

    #[test]
    fn invalidation_rules_match_mutation_footprints() {
        let mut cache = ProtocolBodyCache::default();
        cache.record("src/a.rs", "r1", "a-body", None);
        cache.record("src/b.rs", "r1", "b-body", None);
        // Known mutation 只物理丢弃对应 path。
        assert_eq!(cache.invalidate_path("src/a.rs"), 1);
        assert!(cache.lookup("src/a.rs", "r1").is_none());
        assert!(cache.lookup("src/b.rs", "r1").is_some());
        // Unknown mutation 休眠全部条目：字节保留、资格冻结。
        assert_eq!(cache.suspend_all(), 1);
        let fresh = vec![("src/b.rs".to_string(), "r1".to_string())];
        assert!(cache.eligible_rows(&[]).is_empty(), "dormant without proof");
        let rows = cache.eligible_rows(&fresh);
        assert_eq!(rows.len(), 1, "revalidated identity restores eligibility");
        assert!(rows[0].identity.starts_with("src/b.rs@"));
        assert_eq!(
            cache.drain_deltas(),
            ProtocolBodyCacheDeltas {
                invalidated: 1,
                suspended: 1,
                oversize: 0
            }
        );
    }

    #[test]
    fn dormant_entry_stays_ineligible_when_the_identity_changed() {
        let mut cache = ProtocolBodyCache::default();
        cache.record("src/a.rs", "r1", "a-body", None);
        cache.suspend_all();
        // 重验证发现内容已变（Fresh 但 digest 不同）：身份门不过，
        // 休眠条目永不回注，等 LRU 淘汰。
        let changed = vec![("src/a.rs".to_string(), "r2".to_string())];
        assert!(cache.eligible_rows(&changed).is_empty());
        // 新观察覆盖同 path：恢复为 Active 且换新身份。
        cache.record("src/a.rs", "r2", "new-body", None);
        assert_eq!(cache.eligible_rows(&[]).len(), 1);
    }

    #[test]
    fn eligible_rows_carry_the_recorded_window_verbatim() {
        // F01: 缓存行不再把范围压成 `path@digest`——回注时组装器需要的
        // 是这条正文真实暴露的区间，而不是「整文件已可见」的假定。
        let mut cache = ProtocolBodyCache::default();
        cache.record(
            "src/a.rs",
            "r1",
            "lines 101..200",
            Some(window("src/a.rs", "r1", 101, 200)),
        );
        let rows = cache.eligible_rows(&[]);
        assert_eq!(rows.len(), 1);
        let recorded = rows[0].window.as_ref().expect("window preserved");
        assert_eq!(recorded.start_line, Some(101));
        assert_eq!(recorded.end_line, Some(200));
        assert!(!recorded.covers_file);
        assert!(recorded.complete);
    }

    #[test]
    fn a_window_for_another_identity_is_not_attached() {
        // 范围元数据若与条目身份不符（换版本、换 path），宁可丢窗口也
        // 不能让它替错误的身份作证。
        let mut cache = ProtocolBodyCache::default();
        cache.record(
            "src/a.rs",
            "r1",
            "body",
            Some(window("src/a.rs", "r2", 1, 100)),
        );
        assert!(cache.eligible_rows(&[])[0].window.is_none());
        cache.record(
            "src/a.rs",
            "r1",
            "body",
            Some(window("src/b.rs", "r1", 1, 100)),
        );
        assert!(cache.eligible_rows(&[])[0].window.is_none());
    }

    #[test]
    fn unknown_window_stays_unknown_instead_of_becoming_whole_file() {
        // 来源没给出可信范围时，条目仍可回注正文（资格由身份与 Fresh
        // 事实决定），但绝不能因此生成一个 covers_file 覆盖声明。
        let mut cache = ProtocolBodyCache::default();
        cache.record("src/a.rs", "r1", "body", None);
        let rows = cache.eligible_rows(&[]);
        assert_eq!(rows.len(), 1, "body remains eligible for rehydration");
        assert!(
            rows[0].window.is_none(),
            "unknown range must not be upgraded into a coverage proof"
        );
    }
}
