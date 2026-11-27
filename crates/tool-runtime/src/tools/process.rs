//! `process.run` — structured argv process execution.
//!
//! The structured alternative to the raw `shell.exec` string: the command is
//! an explicit argv vector, so there is no shell to parse (and no shell
//! injection to guard). cwd is a workspace-relative directory, env is an
//! explicit override map after inherited or clean environment selection, and the
//! timeout/cancel paths kill the whole process tree (not just the direct
//! child). Output streams into the same bounded tail + artifact shape as
//! `shell.exec`.

use std::{collections::HashMap, process::Stdio};

use agent_contracts::{
    AgentError, AgentResult, CancellationToken, HostToolPolicy, OperationEffectContext, RunId,
    ToolOutcome, ToolOutput, ToolRisk, ToolSemanticRole, ToolSpec, attach_failure_class,
};
use agent_workspace::Workspace;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{io::BufWriter, process::Command, sync::mpsc, time::Duration};

use crate::verification_sandbox::VerificationChild;
use crate::{VerificationRecipe, VerificationResources, VerificationSandbox};

mod child;
use child::ProcessChild;

use super::Tool;
use super::content_digest;
use super::stream::{
    MAX_ARTIFACT_BYTES, StreamCapture, StreamChunk, spawn_stderr_reader, spawn_stdout_reader,
};

const MAX_TIMEOUT_MS: u64 = 120_000;
const MAX_ARGV: usize = 64;
const MAX_ARG_CHARS: usize = 16_384;
const MAX_ENV_KEYS: usize = 64;
const MAX_ENV_VALUE_CHARS: usize = 16_384;
/// Resolution itself must stay bounded even when the inherited PATH or a
/// hostile PATHEXT contains thousands of entries. The truncation marker is
/// part of the scope identity, so two different candidate families cannot
/// silently alias at the boundary.
const MAX_RESOLUTION_BASES: usize = 256;
#[cfg(windows)]
const MAX_PATHEXT_ENTRIES: usize = 32;

// TOOL-PROC-01：argv0 的解析语义由 host 显式定义，不再依赖
// `Command::new(argv0)` + `current_dir` 的平台隐式行为。Windows 的
// CreateProcess 不搜索子进程 cwd——cwd 里确实存在的 binary 会被报
// not_found，直接诱发模型的 `foo` / `./foo` / `.\foo` 猜测循环。
//
// 规则（与 cmd.exe 直觉一致、对模型可见）：
// - 绝对路径：原样使用；
// - 带分隔符的相对路径（./x、.\x、sub/x）：相对本次调用的 cwd；
// - 裸名：先查 cwd，再按 effective PATH 顺序；Windows 下末段无扩展名
//   时依次尝试 PATHEXT 补全。
// spawn 一律使用解析出的绝对路径。preflight / RetryDomain 指纹 /
// spawn 三处共享同一份解释。
const RESOLVER_RULES_VERSION: &[u8] = b"program-resolver-v1";
/// 指纹目录状态的有界上限：条目数与缓冲字节双界，超限以截断标记入哈希。
const MAX_FINGERPRINT_ENTRIES: usize = 4096;
const MAX_FINGERPRINT_BUFFER_BYTES: usize = 128 * 1024;
const MAX_ATTEMPTED_CANDIDATES: usize = 8;

pub(crate) struct ProgramResolution {
    /// 传给 `Command::new` 的绝对路径。
    executable: std::path::PathBuf,
    /// 稳定 lineage scope：digest(规范化 argv0 + 有序候选族 +
    /// 平台解析规则)。候选是否存在的变化不改变它。
    scope_key: String,
    /// 当前 epoch 前置指纹：完整有界目录状态 + PATH + 规范化 env 覆盖。
    /// build 产出 binary 会改变它；普通源码 edit 不变名字集时也不变。
    fingerprint: String,
}

impl ProgramResolution {
    pub(crate) fn executable(&self) -> &std::path::Path {
        &self.executable
    }
    pub(crate) fn scope_key(&self) -> &str {
        &self.scope_key
    }
    pub(crate) fn fingerprint_identity(&self) -> &str {
        &self.fingerprint
    }
}

#[derive(Debug)]
pub(crate) struct ProgramResolutionFailure {
    candidates_tried: Vec<String>,
    scope_key: String,
    fingerprint: String,
}

impl ProgramResolutionFailure {
    pub(crate) fn candidates_tried(&self) -> &[String] {
        &self.candidates_tried
    }
    pub(crate) fn scope_key(&self) -> &str {
        &self.scope_key
    }
    pub(crate) fn fingerprint_identity(&self) -> &str {
        &self.fingerprint
    }
}

/// Host-defined executable candidate family. `bases` is ordered exactly as
/// resolution searches it (cwd first for a bare name, then effective PATH).
/// Windows extension completion is represented separately so both lookup
/// and the lineage digest consume one platform rule set.
struct ProgramCandidateFamily {
    normalized_argv0: String,
    bases: Vec<std::path::PathBuf>,
    extensions: Vec<String>,
    truncated: bool,
}

fn has_path_separator(argv0: &str) -> bool {
    argv0.contains('/') || argv0.contains('\\')
}

fn is_absolute(argv0: &str) -> bool {
    // Classify the same normalized spelling that lookup consumes. Otherwise
    // a leading backslash would be treated as relative on Unix and then turn
    // absolute only inside `Path::join`.
    program_path(argv0).is_absolute()
}

fn program_path(argv0: &str) -> std::path::PathBuf {
    // Windows already accepts both separator spellings. Preserve the native
    // spelling there: rewriting an absolute `ComSpec` path to forward
    // slashes changes how `cmd.exe` receives its command line when spawned
    // directly. Unix needs the explicit alias because `Path` otherwise
    // treats a backslash as a normal filename character.
    #[cfg(windows)]
    {
        std::path::PathBuf::from(argv0)
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::from(argv0.replace('\\', "/"))
    }
}

/// Windows 下末段无扩展名的候选按 PATHEXT 顺序补全；其余平台只做直查。
/// 返回第一个真实存在的具体路径。
fn candidate_executable(
    path: std::path::PathBuf,
    extensions: &[String],
) -> Option<std::path::PathBuf> {
    #[cfg(not(windows))]
    let _ = extensions;
    if path.is_file() {
        return Some(path);
    }
    #[cfg(windows)]
    {
        let has_extension = path.extension().is_some_and(|ext| !ext.is_empty());
        if !has_extension {
            for ext in extensions {
                let mut candidate = path.as_os_str().to_owned();
                candidate.push(".");
                candidate.push(ext);
                let candidate = std::path::PathBuf::from(candidate);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn env_override<'a>(env_overrides: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    #[cfg(windows)]
    {
        env_overrides
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
    }
    #[cfg(not(windows))]
    {
        env_overrides.get(key).map(String::as_str)
    }
}

fn effective_env_value(env_overrides: &HashMap<String, String>, key: &str) -> String {
    env_override(env_overrides, key)
        .map(str::to_owned)
        .or_else(|| std::env::var(key).ok())
        .unwrap_or_default()
}

fn effective_path_dirs(env_overrides: &HashMap<String, String>) -> Vec<std::path::PathBuf> {
    std::env::split_paths(&std::ffi::OsString::from(effective_env_value(
        env_overrides,
        "PATH",
    )))
    .filter(|dir| !dir.as_os_str().is_empty())
    .collect()
}

fn effective_extensions(env_overrides: &HashMap<String, String>) -> Vec<String> {
    #[cfg(windows)]
    {
        let raw = env_override(env_overrides, "PATHEXT")
            .map(str::to_owned)
            .or_else(|| std::env::var("PATHEXT").ok())
            .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into());
        let mut extensions = Vec::new();
        for extension in raw.split(';') {
            let extension = extension.trim().trim_start_matches('.');
            if extension.is_empty() {
                continue;
            }
            let normalized = extension.to_ascii_lowercase();
            if !extensions.iter().any(|known| known == &normalized) {
                extensions.push(normalized);
                if extensions.len() == MAX_PATHEXT_ENTRIES {
                    break;
                }
            }
        }
        extensions
    }
    #[cfg(not(windows))]
    {
        let _ = env_overrides;
        Vec::new()
    }
}

fn normalized_path_identity(path: &std::path::Path) -> String {
    let mut lexical = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir
                if matches!(
                    lexical.components().next_back(),
                    Some(std::path::Component::Normal(_))
                ) =>
            {
                lexical.pop();
            }
            std::path::Component::ParentDir => lexical.push(component.as_os_str()),
            _ => lexical.push(component.as_os_str()),
        }
    }
    let normalized = lexical.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    {
        normalized.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

fn normalized_argv0(argv0: &str) -> String {
    let normalized = if has_path_separator(argv0) || is_absolute(argv0) {
        normalized_path_identity(&program_path(argv0))
    } else {
        argv0.to_string()
    };
    #[cfg(windows)]
    {
        normalized.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

fn candidate_family(
    argv0: &str,
    cwd: &std::path::Path,
    env_overrides: &HashMap<String, String>,
) -> ProgramCandidateFamily {
    let mut truncated = false;
    let mut bases = if is_absolute(argv0) {
        vec![program_path(argv0)]
    } else if has_path_separator(argv0) {
        vec![cwd.join(program_path(argv0))]
    } else {
        let mut candidates = Vec::with_capacity(16);
        candidates.push(cwd.join(argv0));
        for dir in effective_path_dirs(env_overrides) {
            if candidates.len() == MAX_RESOLUTION_BASES {
                truncated = true;
                break;
            }
            // Relative PATH entries are interpreted from the requested child
            // cwd, then converted to the concrete candidate passed to spawn.
            // This keeps preflight, lineage identity and execution aligned.
            let dir = if dir.is_absolute() {
                dir
            } else {
                cwd.join(dir)
            };
            candidates.push(dir.join(argv0));
        }
        candidates
    };
    if bases.len() > MAX_RESOLUTION_BASES {
        bases.truncate(MAX_RESOLUTION_BASES);
        truncated = true;
    }
    ProgramCandidateFamily {
        normalized_argv0: normalized_argv0(argv0),
        bases,
        extensions: effective_extensions(env_overrides),
        truncated,
    }
}

/// 完整有界目录状态摘要：全部条目（含点文件）排序后逐个入哈希
/// （kind 字节 + 名字），条目数与缓冲字节双界，超限以截断标记收尾。
/// 显示给模型的是前 20 个名字的 preview；identity 绝不只哈希显示窗口
/// ——这与 fs.list 的修正同理。
fn directory_state_bytes(dir: &std::path::Path) -> Vec<u8> {
    let mut names: Vec<(bool, String)> = Vec::new();
    let mut truncated = false;
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if names.len() >= MAX_FINGERPRINT_ENTRIES {
            truncated = true;
            break;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        names.push((is_dir, entry.file_name().to_string_lossy().into_owned()));
    }
    names.sort();
    let mut buffer = Vec::with_capacity(256);
    for (is_dir, name) in &names {
        if buffer.len() >= MAX_FINGERPRINT_BUFFER_BYTES {
            truncated = true;
            break;
        }
        buffer
            .extend_from_slice(format!("{}{}\n", if *is_dir { 'd' } else { 'f' }, name).as_bytes());
    }
    buffer.extend_from_slice(
        format!(
            "entries={}truncated={}\n",
            names.len(),
            if truncated { 1 } else { 0 }
        )
        .as_bytes(),
    );
    buffer
}

fn canonical_env_bytes(env_overrides: &HashMap<String, String>) -> Vec<u8> {
    let mut pairs: Vec<(&String, &String)> = env_overrides.iter().collect();
    pairs.sort();
    let mut buffer = Vec::new();
    for (key, value) in pairs {
        buffer.extend_from_slice(key.as_bytes());
        buffer.extend_from_slice(b"=");
        buffer.extend_from_slice(value.as_bytes());
        buffer.push(0);
    }
    buffer
}

/// 解析身份二元组：(scope_key, fingerprint)。scope 绑定规范化 argv0、
/// 有序候选族和平台补全规则；因此 `foo` 与 `bar` 永远不是同一 blocker，
/// 而同一个 `foo` 在安装前后保持同一 lineage。fingerprint 另含 cwd
/// 目录状态与规范化 env（epoch 随世界变化）。HashMap 序列化顺序不稳定，
/// env 一律先规范化排序再入哈希。
fn resolution_identity(
    family: &ProgramCandidateFamily,
    cwd: &std::path::Path,
    env_overrides: &HashMap<String, String>,
) -> (String, String) {
    use sha2::{Digest, Sha256};

    let mut scope_hasher = Sha256::new();
    scope_hasher.update(RESOLVER_RULES_VERSION);
    #[cfg(windows)]
    scope_hasher.update(b"\0platform=windows;case=insensitive;pathext=ordered");
    #[cfg(not(windows))]
    scope_hasher.update(b"\0platform=unix;case=sensitive;pathext=none");
    scope_hasher.update(b"\0argv0=");
    scope_hasher.update(family.normalized_argv0.as_bytes());
    for base in &family.bases {
        scope_hasher.update(b"\0candidate=");
        scope_hasher.update(normalized_path_identity(base).as_bytes());
        if base.extension().is_none() {
            for extension in &family.extensions {
                scope_hasher.update(b"\0candidate_extension=");
                scope_hasher.update(extension.as_bytes());
            }
        }
    }
    scope_hasher.update(if family.truncated {
        b"\0candidate_family=truncated".as_slice()
    } else {
        b"\0candidate_family=complete".as_slice()
    });
    let scope_key = format!("{:x}", scope_hasher.finalize());

    let mut fingerprint_source = directory_state_bytes(cwd);
    fingerprint_source.extend_from_slice(b"\0scope=");
    fingerprint_source.extend_from_slice(scope_key.as_bytes());
    fingerprint_source.push(0);
    fingerprint_source.extend_from_slice(&canonical_env_bytes(env_overrides));
    fingerprint_source.push(0);
    fingerprint_source.extend_from_slice(RESOLVER_RULES_VERSION);
    (scope_key, content_digest(&fingerprint_source))
}

pub(crate) fn resolve_program(
    argv0: &str,
    cwd: &std::path::Path,
    env_overrides: &HashMap<String, String>,
) -> Result<ProgramResolution, ProgramResolutionFailure> {
    let family = candidate_family(argv0, cwd, env_overrides);
    let (scope_key, fingerprint) = resolution_identity(&family, cwd, env_overrides);
    let mut attempted: Vec<String> = Vec::new();
    let try_candidate = |candidate: std::path::PathBuf, attempted: &mut Vec<String>| {
        if attempted.len() < MAX_ATTEMPTED_CANDIDATES {
            attempted.push(candidate.to_string_lossy().into_owned());
        }
        candidate_executable(candidate, &family.extensions)
    };

    // 相对路径禁止 `..` 逃逸出本次调用的 cwd（cwd 本身已被工作区约束，
    // argv0 不能绕过这层围栏）。
    if !is_absolute(argv0) && has_path_separator(argv0) {
        let request_path = program_path(argv0);
        let escapes = request_path
            .components()
            .any(|component| component == std::path::Component::ParentDir);
        if escapes {
            return Err(ProgramResolutionFailure {
                candidates_tried: Vec::new(),
                scope_key,
                fingerprint,
            });
        }
    }

    let resolved = family
        .bases
        .iter()
        .find_map(|candidate| try_candidate(candidate.clone(), &mut attempted));

    match resolved {
        Some(executable) => Ok(ProgramResolution {
            executable,
            scope_key,
            fingerprint,
        }),
        None => Err(ProgramResolutionFailure {
            candidates_tried: attempted,
            scope_key,
            fingerprint,
        }),
    }
}

/// Env overrides that can redirect what an approved program actually
/// executes: wrappers, preloads, library/module search paths and startup
/// files. Refused as explicit overrides; values may still be inherited
/// from the host environment, which is the trust boundary this list does
/// not widen.
const EXECUTION_CONTROL_ENV_KEYS: &[&str] = &[
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTFLAGS",
    "LD_PRELOAD",
    "LD_AUDIT",
    "LD_DEBUG",
    "LD_LIBRARY_PATH",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "DYLD_FRAMEWORK_PATH",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "NODE_OPTIONS",
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
    "BASH_ENV",
    "ENV",
];
/// Error-message bound: list at most this many refused keys by name.
const MAX_REFUSED_ENV_KEYS_SHOWN: usize = 6;

/// Post-resolution authority gate for `ExecArgv`-approved spawns.
/// Preflight canonicalization already produced the executable path from
/// `candidate_family`; this check closes the two remaining gaps between
/// "the model approved `python3`" and "some other bytes execute":
/// - a bare-name program (no separators, not absolute) must not resolve
///   to a workspace file: dropping a same-named file into the workspace
///   would shadow an external program under a standing grant. The
///   explicit `./name` spelling is the unambiguous way to run a workspace
///   binary, so bare-name workspace hits are refused instead.
/// - env overrides may not set execution-control variables (see
///   `EXECUTION_CONTROL_ENV_KEYS`), which could swap in different
///   compiled or interpreted code than the approved program name.
///
/// Returns the canonicalized executable path as a seal the caller must
/// recheck immediately before spawn, shrinking the resolve-to-spawn
/// window for symlink/path swaps.
pub(crate) fn validate_execution_authority_binding(
    workspace: &Workspace,
    argv0: &str,
    resolution: &ProgramResolution,
    env_overrides: &HashMap<String, String>,
    tool_name: &str,
) -> AgentResult<std::path::PathBuf> {
    if !is_absolute(argv0) && !has_path_separator(argv0) {
        let canonical_root = std::fs::canonicalize(workspace.root())
            .map_err(|error| AgentError::Tool(format!("workspace root canonicalize: {error}")))?;
        let canonical_executable = std::fs::canonicalize(&resolution.executable)
            .map_err(|error| AgentError::Tool(format!("resolved program canonicalize: {error}")))?;
        if canonical_executable.starts_with(&canonical_root) {
            return Err(AgentError::InvalidRequest(format!(
                "{tool_name} refused: argv0 `{argv0}` resolved to a workspace file ({}) \
                 and would shadow an external program of the same name; spell the \
                 workspace-relative path explicitly (for example `./{argv0}`) when a \
                 workspace binary is intended",
                resolution.executable.display()
            )));
        }
    }
    let refused: Vec<&str> = EXECUTION_CONTROL_ENV_KEYS
        .iter()
        .copied()
        .filter(|key| env_override(env_overrides, key).is_some())
        .collect();
    if !refused.is_empty() {
        let listed = refused
            .iter()
            .take(MAX_REFUSED_ENV_KEYS_SHOWN)
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
        let more = refused.len().saturating_sub(MAX_REFUSED_ENV_KEYS_SHOWN);
        return Err(AgentError::InvalidRequest(format!(
            "{tool_name} refused: env overrides on execution-control variables ({}{}) \
             cannot be set through the tool; they redirect what an approved program \
             actually executes. Remove these keys from the env argument.",
            listed,
            if more > 0 {
                format!(", and {more} more")
            } else {
                String::new()
            }
        )));
    }
    std::fs::canonicalize(&resolution.executable).map_err(|error| {
        AgentError::Tool(format!(
            "resolved program disappeared before spawn: {error}"
        ))
    })
}

/// Recheck the resolution seal immediately before spawn: canonicalizing
/// the resolved path again must land on the exact identity approved by
/// [`validate_execution_authority_binding`]. A missing, replaced or
/// re-pointed target (symlink/path swap inside the resolve-to-spawn
/// window) returns false and the caller fails closed with the typed
/// path-not-found result.
pub(crate) fn executable_seal_intact(executable: &std::path::Path, seal: &std::path::Path) -> bool {
    std::fs::canonicalize(executable).is_ok_and(|current| current == seal)
}

/// Bounded host-side executable identity used by exact verification reuse.
/// It intentionally excludes general cwd contents (build output would change
/// those during a successful verifier) and includes only resolver version,
/// effective PATH, resolved executable path/metadata and explicit env.
pub(crate) fn verification_executable_identity(
    argv0: &str,
    cwd: &std::path::Path,
    env_overrides: &HashMap<String, String>,
) -> String {
    let mut source = Vec::new();
    source.extend_from_slice(RESOLVER_RULES_VERSION);
    source.extend_from_slice(b"\0PATH=");
    source.extend_from_slice(std::env::var("PATH").unwrap_or_default().as_bytes());
    source.push(0);
    source.extend_from_slice(&canonical_env_bytes(env_overrides));
    source.push(0);
    match resolve_program(argv0, cwd, env_overrides) {
        Ok(resolution) => {
            source.extend_from_slice(resolution.executable.to_string_lossy().as_bytes());
            if let Ok(metadata) = std::fs::metadata(&resolution.executable) {
                source.extend_from_slice(&metadata.len().to_le_bytes());
                if let Ok(modified) = metadata.modified()
                    && let Ok(duration) = modified.duration_since(std::time::UNIX_EPOCH)
                {
                    source.extend_from_slice(&duration.as_secs().to_le_bytes());
                    source.extend_from_slice(&duration.subsec_nanos().to_le_bytes());
                }
            }
        }
        Err(failure) => {
            source.extend_from_slice(b"unresolved\0");
            for candidate in failure.candidates_tried {
                source.extend_from_slice(candidate.as_bytes());
                source.push(0);
            }
        }
    }
    content_digest(&source)
}

pub struct ProcessRunTool {
    workspace: Workspace,
    /// Arm the Unix host-death watchdog (PROCESS-01) for spawned children.
    /// Off by default: containment re-enters the product executable as the
    /// watchdog, so only a binary whose `main` dispatches on
    /// [`agent_process::watchdog::WATCHDOG_ENV`] may enable it. Windows
    /// containment is the job-object fence and does not consult this.
    host_death_watchdog: bool,
}

impl ProcessRunTool {
    pub fn new(workspace: Workspace) -> Self {
        Self {
            workspace,
            host_death_watchdog: false,
        }
    }

    /// Enable Unix host-death containment. Composition-root choice: the
    /// product TUI enables it; eval harnesses keep it off.
    pub fn with_host_death_watchdog(mut self, enabled: bool) -> Self {
        self.host_death_watchdog = enabled;
        self
    }
}

#[derive(Deserialize)]
pub(crate) struct ProcessArgs {
    #[serde(default)]
    pub(crate) validation_check_id: Option<String>,
    #[serde(default)]
    pub(crate) validation_scope: Option<agent_contracts::ValidationScope>,
    pub(crate) argv: Vec<String>,
    /// Workspace-relative working directory for the process (defaults to
    /// the workspace root).
    #[serde(default)]
    pub(crate) cwd: Option<String>,
    /// Explicit environment overrides layered on the inherited environment.
    #[serde(default)]
    pub(crate) env: HashMap<String, String>,
    #[serde(default = "crate::child_env::inherit_environment")]
    pub(crate) inherit_env: bool,
    #[serde(default)]
    pub(crate) env_remove: Vec<String>,
    #[serde(default = "default_timeout_ms")]
    pub(crate) timeout_ms: u64,
}

impl From<&VerificationRecipe> for ProcessArgs {
    fn from(recipe: &VerificationRecipe) -> Self {
        Self {
            validation_check_id: None,
            validation_scope: None,
            argv: recipe.argv.clone(),
            cwd: recipe.cwd.clone(),
            env: recipe
                .env
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
            inherit_env: recipe.sandbox.is_default(),
            env_remove: Vec::new(),
            timeout_ms: recipe.timeout_ms,
        }
    }
}

/// One fully resolved process request. Keeping the authority inputs beside the
/// actual argv makes the common runner reusable without growing an unrelated
/// positional-argument list as trusted process tools are added.
pub(crate) struct ProcessInvocation<'a> {
    pub(crate) tool_name: &'a str,
    pub(crate) run_id: RunId,
    pub(crate) call_id: &'a str,
    pub(crate) authority_arguments: &'a Value,
    pub(crate) authority_policy: &'a HostToolPolicy,
    pub(crate) args: ProcessArgs,
    pub(crate) effect_context: Option<OperationEffectContext>,
    pub(crate) cancel: CancellationToken,
    pub(crate) sandbox: VerificationSandbox,
    pub(crate) sandbox_read_roots: &'a [std::path::PathBuf],
    pub(crate) resources: Option<VerificationResources>,
    /// Host-owned lane (proof refresh): the composition root is the
    /// authority, so there is no Core-issued effect identity to require or
    /// persist. Intent coverage still runs against the caller-provided
    /// policy (the recipe host policy), and bounded execution, timeouts and
    /// whole-tree kill are unchanged.
    pub(crate) host_trusted: bool,
}

fn default_timeout_ms() -> u64 {
    30_000
}

/// Canonical identity of the effective process invocation for reconciling a
/// later success with an earlier failure. Scheduling controls such as timeout
/// are intentionally excluded: changing how long Runtime waits does not
/// change which command/cwd/environment produced the result. Raw arguments
/// remain independently bound by `ArgumentDigest` for approval and audit.
pub(crate) fn outcome_equivalence_material(arguments: &Value) -> Option<String> {
    let args: ProcessArgs = serde_json::from_value(arguments.clone()).ok()?;
    let cwd = effective_cwd_identity(args.cwd.as_deref())?;
    let env: std::collections::BTreeMap<_, _> = args.env.into_iter().collect();
    agent_contracts::jcs_serialize(&json!({
        "schema": "process-outcome-equivalence/v1",
        "argv": args.argv,
        "cwd": cwd,
        "env": env,
    }))
    .ok()
}

/// Mirror the path components that `Workspace::resolve_relative` will use,
/// without doing I/O in the synchronous attribution hook. This intentionally
/// avoids the display-oriented resource normalizer because that function is
/// length-capped; truncation must never make two distinct operations share an
/// identity. Invalid absolute/parent paths receive no semantic key and fall
/// back to exact raw-argument matching.
fn effective_cwd_identity(cwd: Option<&str>) -> Option<String> {
    let cwd = cwd.unwrap_or_default();
    if cwd.is_empty() {
        return Some(".".into());
    }
    let mut components = Vec::new();
    for component in std::path::Path::new(cwd).components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(value) => {
                components.push(value.to_string_lossy().into_owned())
            }
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => return None,
        }
    }
    Some(if components.is_empty() {
        ".".into()
    } else {
        components.join("/")
    })
}

#[async_trait]
impl Tool for ProcessRunTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "process.run".into(),
            description: "argv <=120s; timeout kills tree. Long jobs: process.session. Linux: no setsid/setpgid.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["argv"],
                "description": super::validation_report::REPORT_GUIDANCE,
                "properties": {
                    "argv": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {"type": "string", "maxLength": MAX_ARG_CHARS},
                        "description": "JSON-decoded argv verbatim; no shell/unescape; multiline: script"
                    },
                    "cwd": {"type": ["string", "null"], "description": "Workspace-relative; null/omitted=root"},
                    "validation_check_id":{"type":["string","null"],"minLength":1,"maxLength":agent_contracts::MAX_VALIDATION_CHECK_ID_CHARS,"pattern":"^[A-Za-z0-9_-]+$","description":"Actual declared check only; omit for setup/extraction/file generation. No PASS/grant."},
                    "validation_scope":super::validation_report::scope_schema(),
                    "inherit_env": {"type":"boolean", "description":"true(default)=inherit; false=explicit env only"},
                    "env_remove": {"type":"array", "maxItems":64,"items":{"type":"string","minLength":1,"maxLength":128,"pattern":"^[A-Za-z_][A-Za-z0-9_]*$"}, "description":"Remove inherited env names; credentials stripped"},
                    "env": {"type": "object", "description": "Overrides; credentials stripped"},
                    "timeout_ms": {"type": "integer", "minimum": 100, "maximum": 120000,
                        "description":"Default 30000ms; max 120000ms. Use process.session for long jobs"}
                }
            }),
            risk: ToolRisk::ProcessExecution,
            output_budget: None,
            roles: vec![ToolSemanticRole::EscapeHatch],
        }
    }

    async fn execute(
        &self,
        run_id: RunId,
        call_id: &str,
        arguments: Value,
        effect_context: Option<agent_contracts::OperationEffectContext>,
        cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let args: ProcessArgs = serde_json::from_value(arguments.clone())
            .map_err(|e| AgentError::InvalidRequest(format!("process.run args: {e}")))?;
        let policy = crate::BUILTIN_TOOL_POLICIES
            .iter()
            .find(|policy| policy.tool_name == "process.run")
            .expect("process.run builtin policy must exist");
        self.execute_invocation(ProcessInvocation {
            tool_name: "process.run",
            run_id,
            call_id,
            authority_arguments: &arguments,
            authority_policy: policy,
            args,
            effect_context,
            cancel,
            sandbox: VerificationSandbox::Host,
            sandbox_read_roots: &[],
            resources: None,
            host_trusted: false,
        })
        .await
    }
}

impl ProcessRunTool {
    pub(crate) async fn execute_invocation(
        &self,
        invocation: ProcessInvocation<'_>,
    ) -> AgentResult<ToolOutcome> {
        let observation_started_ms = super::verify::observed_ms();
        let ProcessInvocation {
            tool_name,
            run_id,
            call_id,
            authority_arguments,
            authority_policy,
            args,
            effect_context,
            cancel,
            sandbox,
            sandbox_read_roots,
            resources,
            host_trusted,
        } = invocation;
        if args
            .validation_check_id
            .as_deref()
            .is_some_and(|id| !agent_contracts::valid_validation_check_id(id))
        {
            return Err(AgentError::InvalidRequest(
                "invalid validation_check_id".into(),
            ));
        }
        let launch_context = observed_launch_context(Some(args.inherit_env));
        if args
            .validation_scope
            .as_ref()
            .is_some_and(|scope| !scope.is_bounded())
        {
            return Err(AgentError::InvalidRequest(
                "invalid validation_scope".into(),
            ));
        }
        crate::child_env::validate_removed_environment(&args.env_remove)?;
        if args.argv.is_empty() {
            return Err(AgentError::InvalidRequest(format!(
                "{tool_name} resolved to an empty argv"
            )));
        }
        if args.argv.len() > MAX_ARGV {
            return Err(AgentError::InvalidRequest(format!(
                "{tool_name} argv is limited to {MAX_ARGV} arguments"
            )));
        }
        if args
            .argv
            .iter()
            .any(|arg| arg.chars().count() > MAX_ARG_CHARS)
        {
            return Err(AgentError::InvalidRequest(format!(
                "{tool_name} argv arguments are limited to {MAX_ARG_CHARS} chars"
            )));
        }
        if args.env.len() > MAX_ENV_KEYS {
            return Err(AgentError::InvalidRequest(format!(
                "{tool_name} env is limited to {MAX_ENV_KEYS} keys"
            )));
        }
        if args
            .env
            .values()
            .any(|value| value.chars().count() > MAX_ENV_VALUE_CHARS)
        {
            return Err(AgentError::InvalidRequest(format!(
                "{tool_name} env values are limited to {MAX_ENV_VALUE_CHARS} chars"
            )));
        }
        let timeout_ms = args.timeout_ms.clamp(100, MAX_TIMEOUT_MS);

        // The cwd is confined to the workspace (lexical `..` rejection
        // lives in the workspace's path resolution); the default is the
        // workspace root.
        let cwd = match &args.cwd {
            Some(relative) => self.workspace.resolve_relative(relative).await?,
            None => self.workspace.root().to_path_buf(),
        };

        if !host_trusted {
            super::require_process_effect_context(&effect_context, tool_name)?;
        }
        let actual_intent = agent_contracts::exec_argv_intent(&args.argv);
        if !authority_policy
            .intent_from(authority_arguments)
            .covers(&actual_intent)
        {
            return Err(AgentError::InvalidRequest(
                "actual process command is not covered by the approved effect intent; the child was not started".into(),
            ));
        }

        // TOOL-PROC-01：preflight 显式解析。失败在这里以类型化输出返回
        // （附尝试过的候选与完整身份指纹），不再把隐式语义留给 spawn。
        let resolution = match resolve_program(&args.argv[0], &cwd, &args.env) {
            Ok(resolution) => resolution,
            Err(failure) => {
                // 模型反复猜测不存在的程序名是实测最高频的失败循环：
                // 一次错误必须足以纠正。preview 只列前 20 个名字，
                // 身份指纹则覆盖完整有界目录状态（同理）。
                let entries = bounded_cwd_listing(&cwd);
                let recovery_hint = "process.run launches an executable argv directly; shell syntax and built-ins require shell.exec (or an explicit shell executable plus its command flag)";
                return Ok(ToolOutcome::Value(agent_contracts::tool_failure_output(
                    call_id,
                    tool_name,
                    agent_contracts::ToolFailureClass::PathNotFound,
                    format!("{tool_name} refused: program_not_found ({})", args.argv[0]),
                    format!(
                        "program `{}` was not found.\ncwd `{}` contains: {}\n{recovery_hint}.",
                        args.argv[0],
                        cwd.display(),
                        if entries.is_empty() {
                            "(empty)".into()
                        } else {
                            entries.join(", ")
                        }
                    ),
                    json!({
                        "argv0": args.argv[0],
                        "cwd": cwd.display().to_string(),
                        "entries": entries,
                        "attempted": failure.candidates_tried,
                        "resolution_scope_key": failure.scope_key,
                        "resolution_fingerprint": failure.fingerprint,
                        "recovery_hint": recovery_hint,
                    }),
                )));
            }
        };

        // Authority binding gate: a bare-name resolving inside the
        // workspace (shadow) or an env override on an execution-control
        // variable refuses the spawn here; the returned canonicalized
        // path is the seal rechecked immediately before spawn.
        let sealed_executable = validate_execution_authority_binding(
            &self.workspace,
            &args.argv[0],
            &resolution,
            &args.env,
            tool_name,
        )?;

        // Seal recheck: a target deleted or replaced between resolution
        // and spawn is refused on the same typed path as a disappeared
        // program (its identity is no longer the approved one).
        let seal_intact = executable_seal_intact(&resolution.executable, &sealed_executable);
        if !seal_intact {
            let entries = bounded_cwd_listing(&cwd);
            return Ok(ToolOutcome::Value(agent_contracts::tool_failure_output(
                call_id,
                tool_name,
                agent_contracts::ToolFailureClass::PathNotFound,
                format!("{tool_name} refused: program_not_found ({})", args.argv[0]),
                format!(
                    "program `{}` changed identity before spawn.\ncwd `{}` contains: {}",
                    args.argv[0],
                    cwd.display(),
                    if entries.is_empty() {
                        "(empty)".into()
                    } else {
                        entries.join(", ")
                    }
                ),
                json!({
                    "argv0": args.argv[0],
                    "cwd": cwd.display().to_string(),
                    "entries": entries,
                    "resolution_scope_key": resolution.scope_key,
                    "resolution_fingerprint": resolution.fingerprint,
                    "recovery_hint": "rebuild or reinstall the binary before running it",
                }),
            )));
        }

        let mut command = std::process::Command::new(&resolution.executable);
        command
            .args(&args.argv[1..])
            .current_dir(&cwd)
            // This tool has no stdin protocol. Inheriting a persistent
            // operator pipe can block child startup and lets a child consume
            // session commands. Interactive input belongs to process.session.
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::child_env::configure_environment(
            &mut command,
            args.inherit_env,
            &args.env_remove,
            &args.env,
        );

        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let mut child = if sandbox.is_default() {
            // Make the process a process-group leader on Unix so a
            // cancellation or timeout can kill its whole tree (`kill(-pgid)`),
            // not just the direct child.
            #[cfg(unix)]
            agent_process::configure_process_group(&mut command);
            let mut command = Command::from(command);
            command.kill_on_drop(true);

            // Windows host-death containment starts before the first
            // instruction: the child is created suspended so no descendant can
            // be born between spawn and the job assignment below. A member
            // born before `AssignProcessToJobObject` never joins the job and
            // would survive the host's death while the kernel kills the
            // assigned leader (CI run 35156892711: leader Exited, member still
            // Running with its original identity, host stderr clean). Resume
            // happens only after the assignment, and a child that cannot be
            // resumed is killed and refused instead of left suspended.
            #[cfg(windows)]
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_SUSPENDED);

            let child = match command.spawn() {
                Ok(child) => child,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // preflight 与 spawn 之间目标被删除（或平台补全竞态）：
                    // 仍走同一条类型化路径，身份取 preflight 时盖章的值。
                    let entries = bounded_cwd_listing(&cwd);
                    return Ok(ToolOutcome::Value(agent_contracts::tool_failure_output(
                        call_id,
                        tool_name,
                        agent_contracts::ToolFailureClass::PathNotFound,
                        format!("{tool_name} refused: program_not_found ({})", args.argv[0]),
                        format!(
                            "program `{}` disappeared before spawn.\ncwd `{}` contains: {}",
                            args.argv[0],
                            cwd.display(),
                            if entries.is_empty() {
                                "(empty)".into()
                            } else {
                                entries.join(", ")
                            }
                        ),
                        json!({
                            "argv0": args.argv[0],
                            "cwd": cwd.display().to_string(),
                            "entries": entries,
                            "resolution_scope_key": resolution.scope_key,
                            "resolution_fingerprint": resolution.fingerprint,
                            "recovery_hint": "rebuild or reinstall the binary before running it",
                        }),
                    )));
                }
                Err(e) if tool_name == crate::VERIFY_RUN_TOOL_NAME => {
                    return Ok(ToolOutcome::Value(agent_contracts::tool_failure_output(
                        call_id,
                        tool_name,
                        agent_contracts::ToolFailureClass::Io,
                        format!("verification could not start {}: {e}", args.argv[0]),
                        format!(
                            "The configured verifier could not start: {e}. Review the host recipe and executable installation."
                        ),
                        json!({
                            "executed": false,
                            "failure_stage": "process_launch",
                            "os_error": e.raw_os_error(),
                        }),
                    )));
                }
                Err(e) => return Err(AgentError::Tool(format!("spawn {}: {e}", args.argv[0]))),
            };
            ProcessChild::Host(child)
        } else {
            ProcessChild::Offline(Some(VerificationChild::spawn(
                command,
                sandbox,
                sandbox_read_roots,
                resources,
                &self.workspace,
            )?))
        };
        // PROCESS-01 supervision ledger: record the child (with its OS
        // creation identity) so a crashed host leaves a durable trace that
        // the next startup reconciles. A ledger that cannot guarantee the
        // record fails the spawn closed: an unsupervisable child is
        // refused, never silently left unrecorded. The lease ends through
        // the explicit `confirm_reaped` receipt after the child is reaped;
        // a receipt-less drop keeps a live child's row for the next
        // startup instead of faking a release.
        let mut child_lease = match child.id() {
            Some(pid) if pid != 0 => {
                match crate::supervision::lease(self.workspace.state_dir(), pid, tool_name) {
                    Ok(lease) => Some(lease),
                    Err(error) => {
                        child.cleanup_after_refusal().await.map_err(|cleanup| {
                            AgentError::RecoveryRequired(format!("supervision ledger unavailable ({error}); process {pid} cleanup: {cleanup}"))
                        })?;
                        return Err(AgentError::Tool(format!(
                            "supervision ledger unavailable, refused to run an unsupervisable child (pid {pid}): {error}"
                        )));
                    }
                }
            }
            _ => None,
        };
        // Every early return after this point must kill the whole tree,
        // not just the direct child (`kill_on_drop` kills only the child
        // itself). The guard is disarmed only after the child is reaped.
        let mut tree_guard = super::ProcessTreeGuard::new(if sandbox.is_default() {
            child.id().unwrap_or(0)
        } else {
            0
        });
        // Unix host-death containment (PROCESS-01): a watchdog re-entered
        // from this executable holds our read half; a SIGKILLed or aborted
        // host closes it and the watchdog kills the group. Dropping the
        // handle after the child is reaped also cleans leftover group
        // members. The watchdog joined the child's group before exec, so
        // its membership pins that group even after leader reap.
        // A failed arm degrades to no containment, matching
        // the Windows outer-job refusal.
        #[cfg(unix)]
        let _host_death_watchdog = if self.host_death_watchdog {
            match agent_process::watchdog::HostDeathWatchdog::arm(child.id().unwrap_or(0)) {
                Ok(armed) => armed,
                Err(error) => {
                    eprintln!(
                        "host-death watchdog arm failed for process {}: {error}; \
                         continuing without Unix host-death containment",
                        child.id().unwrap_or(0)
                    );
                    None
                }
            }
        } else {
            None
        };
        // Assign the host-death job once the pid exists; the handle stays
        // alive for the whole run, so a host crash closes it and the
        // kernel kills the tree. A refused assignment (outer job on CI
        // runners) degrades to no containment, matching the
        // capability-process host.
        #[cfg(windows)]
        let host_death_job = sandbox
            .is_default()
            .then(host_death_job::HostDeathJob::create)
            .flatten();
        #[cfg(windows)]
        let host_death_job = match host_death_job {
            Some(job) => {
                if !job.assign(child.id().unwrap_or(0)) {
                    eprintln!(
                        "host-death job assign skipped: process {} is already confined by an outer job",
                        child.id().unwrap_or(0)
                    );
                    None
                } else {
                    Some(job)
                }
            }
            None => None,
        };
        #[cfg(windows)]
        let _host_death_job = host_death_job;
        // Resume is part of the containment contract (see the suspended
        // creation above): the tree only runs once it is inside the
        // host-death job. A child whose initial thread cannot be confirmed
        // resumed is killed and refused — never left suspended until the
        // timeout, and never resumed ahead of the assignment.
        #[cfg(windows)]
        if sandbox.is_default()
            && !host_death_job::resume_suspended_process(child.id().unwrap_or(0))
        {
            let stuck = child.id().unwrap_or(0);
            child.request_stop();
            child.settle().await.map_err(|error| {
                AgentError::RecoveryRequired(format!(
                    "the suspended child (pid {stuck}) could not be resumed; cleanup: {error}"
                ))
            })?;
            return Err(AgentError::Tool(format!(
                "host-death containment could not resume the suspended child (pid {stuck}); \
                 refused to run it outside the containment contract"
            )));
        }
        // The host-owned proof lane is a synchronous short transaction: the
        // composition root has no Core identity to persist, and cancel or
        // timeout kill the whole tree before the run returns. Crash recovery
        // therefore never reaps a host proof child, which is safe because
        // nothing outlives the run.
        let pid: Option<u32> = if host_trusted {
            None
        } else {
            let context = super::require_process_effect_context(&effect_context, tool_name)?;
            let pid = child
                .id()
                .ok_or_else(|| AgentError::Tool("spawned process has no pid".into()))?;
            if let Err(error) = self.workspace.record_process_spawn(context, pid) {
                child.cleanup_after_refusal().await?;
                tree_guard.disarm();
                return Err(error);
            }
            Some(pid)
        };

        let mut artifact = BufWriter::new(
            self.workspace
                .create_artifact(run_id, "process", "log")
                .await?,
        );

        // Two fixed-buffer readers push bounded line fragments into one
        // bounded channel; a missing newline can never grow an allocation.
        let (line_tx, mut line_rx) = mpsc::channel::<StreamChunk>(512);
        child.capture_output(&line_tx)?;
        drop(line_tx);

        let mut capture = StreamCapture::new();

        let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms));
        tokio::pin!(deadline);
        // After the process exits, keep draining pipe remnants for a short
        // grace window (background children can hold the pipe open).
        let grace = tokio::time::sleep(Duration::from_millis(500));
        tokio::pin!(grace);

        let mut exited: Option<std::process::ExitStatus> = None;
        let mut grace_started = false;
        let mut outcome: &str = "completed";
        // Set once both pipe readers ended: the recv arm is then disabled
        // (a closed receiver would win every select poll) and the loop
        // keeps waiting on exit, cancel or timeout. A process that closes
        // stdout/stderr and keeps running must stay bounded by the same
        // deadline and cancellation as every other run.
        let mut outputs_closed = false;
        // A2 (N09): separately reported — a size cap and an undrained pipe
        // are two different kinds of incompleteness.
        let mut pipes_drained = true;

        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    // Kill the whole process tree, not just the direct
                    // child: a descendant that outlives the cancel is an
                    // avoidable stale mutation.
                    child.request_stop();
                    outcome = "cancelled";
                    break;
                }
                _ = &mut deadline => {
                    child.request_stop();
                    outcome = "timed out";
                    break;
                }
                status = child.wait_for_exit(), if exited.is_none() => {
                    exited = Some(status.map_err(|e| AgentError::RecoveryRequired(format!("process exit could not be observed: {e}")))?);
                    if outputs_closed {
                        // Output fully drained and the process reaped:
                        // nothing left to wait for, skip the grace window.
                        break;
                    }
                    // A2 (N09): the drain budget starts at the FIRST exit
                    // observation, not at spawn — a command that outlived
                    // the pre-armed timer still gets its full grace window
                    // for the pipe tail to arrive.
                    grace.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(500));
                    grace_started = true;
                }
                _ = &mut grace, if grace_started => {
                    // A2 (N09): the grace fired with pipes still open — the
                    // tail may be incomplete. That fact must not be folded
                    // into the size-truncation flag.
                    pipes_drained = false;
                    break;
                }
                line = line_rx.recv(), if !outputs_closed => {
                    match line {
                        Some(line) => {
                            capture.record(line, &mut artifact).await?;
                        }
                        None => {
                            if exited.is_some() {
                                // Output drained and the process is
                                // already reaped: the old fast path.
                                break;
                            }
                            outputs_closed = true;
                        }
                    }
                }
            }
        }
        let resource_usage = if !sandbox.is_default() || exited.is_none() {
            let receipt = child.settle().await?;
            exited = receipt.status.or(exited);
            receipt.resources
        } else {
            None
        };
        if outcome != "completed" || (!sandbox.is_default() && !pipes_drained) {
            pipes_drained = outputs_closed
                || super::stream::drain_reaped_process_output(
                    &mut line_rx,
                    &mut capture,
                    &mut artifact,
                )
                .await?;
        }
        // The direct child is reaped. End the watchdog and confirm the
        // managed group before recording exit or releasing supervision.
        #[cfg(unix)]
        drop(_host_death_watchdog);
        if let Some(pid) = pid {
            let context = effect_context.as_ref().expect("spawn identity persisted");
            let exit_code = exited.as_ref().and_then(|status| status.code());
            if sandbox.is_default() {
                super::persist_process_exit(&self.workspace, context, pid, exit_code).await?;
            } else {
                self.workspace
                    .record_process_exit(context, pid, exit_code)?;
            }
        }
        tree_guard.disarm();
        // Confirmed-reaped receipt: the child was observed exited, so its
        // supervision row is released. A failed release keeps the row —
        // conservative, the next startup's reconcile clears it.
        if let Some(lease) = child_lease.as_mut()
            && let Err(error) = lease.confirm_reaped()
        {
            eprintln!(
                "supervision ledger release failed after reaping pid {}: {error}; \
                 the row is kept and reconciled at the next startup",
                child.id().unwrap_or(0)
            );
        }
        let mut model_content = capture.model_tail();
        let total_lines = capture.total_lines();
        let total_bytes = capture.total_bytes();
        let artifact_bytes = capture.artifact_bytes();
        let artifact_truncated = capture.artifact_truncated();
        let sealed_artifact_ref = self.workspace.seal_buffered_artifact(artifact).await?;
        // An empty sealed capture is not useful evidence. Publishing its
        // locator invites a follow-up artifact.read that can only return zero
        // lines. Keep the capture/seal path uniform for durability and expose
        // a locator only when there are bytes to retrieve.
        let artifact_ref = (artifact_bytes > 0).then_some(sealed_artifact_ref);

        let exit_code = exited.as_ref().and_then(|status| status.code());
        let ok = outcome == "completed" && exited.as_ref().is_some_and(|s| s.success());
        let exit_text = exit_code.map(|v| v.to_string()).unwrap_or_else(|| {
            if outcome == "completed" {
                "signal".into()
            } else {
                outcome.into()
            }
        });
        let cwd_text = cwd
            .strip_prefix(self.workspace.root())
            .unwrap_or(&cwd)
            .to_string_lossy()
            .replace('\\', "/");
        let artifact_note = artifact_ref.as_deref().map(|reference| {
            super::stream::process_artifact_note(reference, artifact_truncated, pipes_drained)
        });
        let truncation_summary = if artifact_truncated {
            ", artifact truncated"
        } else if !pipes_drained {
            ", output capture incomplete"
        } else {
            ""
        };

        let argv_text = args.argv.join(" ");
        let timeout_source = if authority_arguments.get("timeout_ms").is_some() {
            "explicit"
        } else {
            "default"
        };
        let mut metadata = json!({
            "exit_code": exit_code,
            "timeout_ms": timeout_ms,
            "lines": total_lines,
            "output_bytes": total_bytes,
            "artifact_bytes": artifact_bytes,
            "artifact_limit_bytes": MAX_ARTIFACT_BYTES,
            "artifact_truncated": artifact_truncated,
            "pipes_drained": pipes_drained,
            "outcome": outcome,
            "cwd": if cwd_text.is_empty() { "." } else { &cwd_text },
            "argv": argv_text,
            // matched-success：成功也携带候选族 scope；安装目标会推进
            // fingerprint，但同一 scope 的真实启动就是解除 blocker 的证明。
            "resolution_scope_key": resolution.scope_key,
            "resolution_fingerprint": resolution.fingerprint,
        });
        if !sandbox.is_default() {
            metadata["sandbox"] = json!(sandbox);
        }
        if let Some(limits) = resources {
            metadata["resource_limits"] = json!(limits);
            metadata["resource_usage"] = json!(resource_usage);
        }
        if !ok && let Some(usage) = resource_usage {
            for (count, note) in [
                (
                    usage.oom_kills,
                    "The kernel recorded a cgroup out-of-memory kill during this run.",
                ),
                (
                    usage.task_limit_hits,
                    "The kernel recorded attempts to exceed the cgroup task limit.",
                ),
            ] {
                if count > 0 {
                    if !model_content.is_empty() {
                        model_content.push('\n');
                    }
                    model_content.push_str(note);
                }
            }
        }
        if tool_name == "process.run" {
            metadata["timeout_source"] = json!(timeout_source);
            metadata["default_timeout_ms"] = json!(default_timeout_ms());
            metadata["timeout_limit_ms"] = json!(MAX_TIMEOUT_MS);
        }
        if let Some(class) = super::classify_process_outcome(
            outcome,
            ok,
            &model_content,
            Some(&argv_text),
            None,
            &self.workspace.project_markers(),
        ) {
            attach_failure_class(&mut metadata, class);
            if class == agent_contracts::ToolFailureClass::Timeout && tool_name == "process.run" {
                metadata[agent_contracts::TOOL_RECOVERY_HINT_KEY] = json!(format!(
                    "{timeout_ms}ms {timeout_source} deadline reached (cap {MAX_TIMEOUT_MS}ms). Inspect external effects before retrying; use process.session for long jobs. No retry authority."
                ));
            }
        }

        if tool_name == crate::VERIFY_RUN_TOOL_NAME && outcome == "completed" && !ok {
            super::code::append_verification_diagnostics(
                &self.workspace,
                &cwd,
                &mut metadata,
                &mut model_content,
            );
        }
        let model_content = match (model_content.is_empty(), artifact_note) {
            (true, None) if !pipes_drained => {
                "Output capture incomplete; no stdout/stderr bytes were retained.".to_string()
            }
            (true, None) => "process produced no stdout/stderr".to_string(),
            (_, Some(note)) => format!("{model_content}\n\n{note}"),
            (false, None) => model_content,
        };
        Ok(ToolOutcome::Value(ToolOutput {
            call_id: call_id.into(),
            tool_name: tool_name.into(),
            ok,
            summary: format!(
                "process {outcome} (exit={exit_text}, {total_lines} lines, ~{} KB output, ~{} KB captured{truncation_summary})",
                total_bytes / 1024,
                artifact_bytes / 1024,
            ),
            model_content,
            artifact_ref,
            metadata,
        }
        .with_native_execution_facts(super::builtin_bound(true)
            .with_invocation(effect_context.as_ref().map(|context| native_invocation(
                context.identity.clone(),resolution.executable(),&cwd,&self.workspace)))
            .with_reported_validation(capture.reported_validation())
            .with_validation_check_id(args.validation_check_id.as_deref())
            .with_validation_scope(args.validation_scope.clone())
            .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                state: match outcome {
                    "completed" => agent_contracts::ExecutionProcessState::Exited,
                    "cancelled" => agent_contracts::ExecutionProcessState::Cancelled,
                    _ => agent_contracts::ExecutionProcessState::TimedOut,
                },
                exit_code, success: Some(ok), output_pending: !pipes_drained,
            })
            .with_launch_context(launch_context)
            .with_observation_window(observation_started_ms, super::verify::observed_ms()))))
    }
}

pub(crate) fn native_invocation(
    identity: agent_contracts::ToolOperationIdentity,
    program: &std::path::Path,
    cwd: &std::path::Path,
    workspace: &Workspace,
) -> agent_contracts::NativeInvocation {
    let program = program.to_string_lossy();
    let cwd = cwd
        .strip_prefix(workspace.root())
        .unwrap_or(cwd)
        .to_string_lossy()
        .replace('\\', "/");
    let cwd = if cwd.is_empty() { ".".to_string() } else { cwd };
    agent_contracts::NativeInvocation {
        identity,
        paths_partial: program.chars().count() > 200 || cwd.chars().count() > 200,
        resolved_program: program.chars().take(200).collect(),
        cwd: cwd.chars().take(200).collect(),
    }
}

/// Kernel observation of this launching tool host. A child may later change
/// its identity or contact another service, so this is never deployment or
/// permission proof. Missing observations stay unknown.
pub(crate) fn observed_launch_context(
    environment_inherited: Option<bool>,
) -> agent_contracts::ExecutionLaunchContext {
    use agent_contracts::ExecutionLaunchPlatform;
    let platform = if cfg!(target_os = "linux") {
        ExecutionLaunchPlatform::Linux
    } else if cfg!(target_os = "windows") {
        ExecutionLaunchPlatform::Windows
    } else {
        ExecutionLaunchPlatform::Other
    };
    #[cfg(target_os = "linux")]
    let effective_uid = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find(|line| line.starts_with("Uid:"))
                .and_then(|line| {
                    line.split_whitespace()
                        .nth(2)
                        .and_then(|value| value.parse::<u32>().ok())
                })
        });
    #[cfg(not(target_os = "linux"))]
    let effective_uid = None;
    agent_contracts::ExecutionLaunchContext {
        platform,
        effective_uid,
        environment_inherited,
    }
}

/// Bounded, deterministic listing of the spawn cwd for the
/// program-not-found failure envelope. Dot-entries (.git,
/// .focus-agent) are skipped to match the fs.list conventions.
pub(crate) fn bounded_cwd_listing(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (!name.starts_with('.')).then_some(name)
        })
        .collect();
    names.sort();
    names.truncate(20);
    names
}

/// Host-death containment for Windows: a Job-Object with
/// `KILL_ON_JOB_CLOSE`, created before spawn and assigned right after, so
/// a crashed or SIGKILLed host closes the handle and the kernel kills the
/// whole assigned tree (PROCESS-01). RAII close mirrors the
/// capability-process host's JobObject.
#[cfg(windows)]
pub(crate) mod host_death_job {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    pub struct HostDeathJob(HANDLE);

    // A kernel handle is shareable behind a lock; CloseHandle is
    // thread-safe (same reasoning as the capability-process JobObject).
    unsafe impl Send for HostDeathJob {}
    unsafe impl Sync for HostDeathJob {}

    impl HostDeathJob {
        /// Create the job with kill-on-close. `None` means creation was
        /// refused by the OS: the run loses containment but stays usable,
        /// matching the capability-process host's degradation.
        pub fn create() -> Option<Self> {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job == INVALID_HANDLE_VALUE || job.is_null() {
                    return None;
                }
                let mut info: windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION =
                    std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    job,
                    windows_sys::Win32::System::JobObjects::JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<
                        windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                    >() as u32,
                );
                if ok == 0 {
                    let _ = CloseHandle(job);
                    return None;
                }
                Some(Self(job))
            }
        }

        /// Assign one process (by pid). `false` = kernel refused (outer
        /// job confinement), the same accepted degradation as the
        /// capability-process host.
        pub fn assign(&self, pid: u32) -> bool {
            unsafe {
                let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                if process.is_null() {
                    return false;
                }
                let assigned = AssignProcessToJobObject(self.0, process);
                let _ = CloseHandle(process);
                assigned != 0
            }
        }
    }

    impl Drop for HostDeathJob {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    /// Resume the initial thread of a process created with
    /// `CREATE_SUSPENDED`. The suspended child has not executed any
    /// code, so its only thread is the kernel's initial one; a fresh
    /// snapshot can briefly race the thread-table walk, hence the
    /// bounded retries. `false` means no resume was confirmed: the
    /// caller must kill the child and refuse the run instead of
    /// leaving it suspended.
    pub(super) fn resume_suspended_process(pid: u32) -> bool {
        use windows_sys::Win32::System::Threading::{
            OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
        };

        // windows-sys 0.59 gates the ToolHelp thread walk behind a
        // feature this crate does not enable. These three entry points
        // have been stable kernel32 exports since XP; declaring them
        // locally keeps the resume capability without adding a
        // dependency feature for one call.
        const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;

        #[repr(C)]
        struct ThreadEntry32 {
            dw_size: u32,
            cnt_usage: u32,
            thread_id: u32,
            owner_process_id: u32,
            base_priority: i32,
            delta_priority: i32,
            flags: u32,
        }

        unsafe extern "system" {
            fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> HANDLE;
            fn Thread32First(snapshot: HANDLE, entry: *mut ThreadEntry32) -> i32;
            fn Thread32Next(snapshot: HANDLE, entry: *mut ThreadEntry32) -> i32;
        }

        for _ in 0..3 {
            let resumed = unsafe {
                let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
                if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
                    false
                } else {
                    let mut entry = ThreadEntry32 {
                        dw_size: std::mem::size_of::<ThreadEntry32>() as u32,
                        cnt_usage: 0,
                        thread_id: 0,
                        owner_process_id: 0,
                        base_priority: 0,
                        delta_priority: 0,
                        flags: 0,
                    };
                    let mut resumed = false;
                    if Thread32First(snapshot, &mut entry) != 0 {
                        loop {
                            if entry.owner_process_id == pid {
                                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.thread_id);
                                if !thread.is_null() {
                                    // A fresh suspended process has
                                    // exactly one thread; a successful
                                    // resume returns the previous
                                    // suspend count (1), never
                                    // (u32::MAX, the failure marker).
                                    if ResumeThread(thread) != u32::MAX {
                                        resumed = true;
                                    }
                                    let _ = CloseHandle(thread);
                                }
                            }
                            if Thread32Next(snapshot, &mut entry) == 0 {
                                break;
                            }
                        }
                    }
                    let _ = CloseHandle(snapshot);
                    resumed
                }
            };
            if resumed {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{EffectReconciler, EffectReconciliation};
    use serde_json::json;

    #[tokio::test]
    async fn process_schema_matches_optional_cwd_and_existing_argv_limit() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessRunTool::new(Workspace::open(dir.path()).await.unwrap());
        let spec = tool.spec();
        let profile = agent_contracts::SchemaProfile::compile(&spec.input_schema).unwrap();
        for args in [
            json!({"argv":["program"]}),
            json!({"argv":["program"],"cwd":null}),
            json!({"argv":["program"],"cwd":"."}),
        ] {
            profile.validate(&args).unwrap();
            let decoded: ProcessArgs = serde_json::from_value(args).unwrap();
            assert!(decoded.cwd.as_deref().is_none_or(|cwd| cwd == "."));
            assert!(decoded.inherit_env && decoded.env_remove.is_empty());
        }
        let clean = json!({"argv":["program"],"inherit_env":false,"env_remove":["MYSQL_USER"]});
        profile.validate(&clean).unwrap();
        let decoded: ProcessArgs = serde_json::from_value(clean).unwrap();
        assert!(!decoded.inherit_env && decoded.env_remove == ["MYSQL_USER"]);
        assert!(
            profile
                .validate(&json!({"argv":["program"],"inherit_env":null}))
                .is_err()
        );
        assert!(
            profile
                .validate(&json!({"argv":["program"],"env_remove":["bad=name"]}))
                .is_err()
        );
        assert!(
            profile
                .validate(&json!({"argv":["program"],"cwd":false}))
                .is_err()
        );
        assert!(
            profile
                .validate(&json!({"argv":["program"],"env":null}))
                .is_err()
        );
        let error = profile
            .validate(&json!({"argv":["program","界".repeat(MAX_ARG_CHARS+1)]}))
            .unwrap_err();
        assert_eq!(error.pointer, "/argv/1");
        assert!(error.expected.contains("16384"));
        assert_eq!(
            spec.input_schema["properties"]["argv"]["items"]["maxLength"],
            MAX_ARG_CHARS
        );
    }

    fn value(outcome: ToolOutcome) -> ToolOutput {
        match outcome {
            ToolOutcome::Value(output) => output,
            ToolOutcome::PreparedEffect { .. }
            | ToolOutcome::RuntimeDirective { .. }
            | ToolOutcome::EngineQuery { .. } => panic!("process.run must return a plain value"),
        }
    }

    /// An argv that echoes its argument; platform-independent.
    fn echo_argv(text: &str) -> Vec<String> {
        #[cfg(windows)]
        {
            vec!["cmd".into(), "/C".into(), "echo".into(), text.into()]
        }
        #[cfg(not(windows))]
        {
            vec!["echo".into(), text.into()]
        }
    }

    /// A successful argv with no stdout/stderr on either supported platform.
    fn quiet_success_argv() -> Vec<String> {
        #[cfg(windows)]
        {
            vec![
                "cmd".into(),
                "/D".into(),
                "/S".into(),
                "/C".into(),
                "exit /b 0".into(),
            ]
        }
        #[cfg(not(windows))]
        {
            vec!["sh".into(), "-c".into(), ":".into()]
        }
    }

    fn ctx(run_id: RunId, arguments: &Value) -> agent_contracts::OperationEffectContext {
        crate::tools::test_process_effect_context(run_id, "c", "process.run", arguments)
    }

    #[tokio::test]
    async fn timeout_retains_unterminated_output_written_before_kill() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace.clone());
        #[cfg(windows)]
        let argv = vec![
            "cmd",
            "/D",
            "/S",
            "/C",
            "<NUL set /p =TAIL-BEFORE-TIMEOUT& echo started>started.txt& ping -n 30 127.0.0.1 >NUL",
        ];
        #[cfg(not(windows))]
        let argv = vec![
            "sh",
            "-c",
            "printf TAIL-BEFORE-TIMEOUT; printf started > started.txt; sleep 30",
        ];
        let arguments = json!({"argv":argv,"timeout_ms":2000});
        let run_id = RunId::new();
        let context = ctx(run_id, &arguments);
        let output = value(
            tokio::time::timeout(
                Duration::from_secs(15),
                tool.execute(
                    run_id,
                    "c",
                    arguments,
                    Some(context),
                    CancellationToken::new(),
                ),
            )
            .await
            .expect("timeout cleanup must be bounded")
            .unwrap(),
        );
        assert!(
            dir.path().join("started.txt").exists(),
            "the child reached its write before timeout"
        );
        assert_eq!(
            output.failure_class(),
            Some(agent_contracts::ToolFailureClass::Timeout)
        );
        assert!(
            output.model_content.contains("TAIL-BEFORE-TIMEOUT"),
            "unterminated evidence was lost: {output:?}"
        );
        assert_eq!(output.metadata["pipes_drained"], true);
        assert_eq!(
            output.metadata["artifact_bytes"],
            "TAIL-BEFORE-TIMEOUT".len()
        );
        assert!(
            !output.ok,
            "capturing output does not turn timeout into success"
        );
        assert!(output.artifact_ref.is_some());
    }

    /// Windows containment contract: a child created suspended cannot run
    /// (and cannot spawn descendants) until `resume_suspended_process`
    /// confirms the resume — this is what pins the host-death job
    /// assignment ahead of any descendant birth.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_suspended_child_runs_only_after_the_confirmed_resume() {
        use std::time::Instant;

        let mut command = Command::new("cmd");
        command
            .args(["/D", "/S", "/C", "exit /b 0"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_SUSPENDED);
        let mut child = command.spawn().unwrap();
        let pid = child.id().unwrap();
        // A suspended process cannot exit: its code has not run.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            child.try_wait().unwrap().is_none(),
            "a suspended child must not have executed"
        );
        assert!(
            host_death_job::resume_suspended_process(pid),
            "the initial thread of a fresh suspended process must resume"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            assert!(
                Instant::now() < deadline,
                "the resumed child must exit promptly"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn outcome_identity_normalizes_defaults_but_fences_semantics() {
        let omitted = json!({"argv": ["cargo", "fmt", "--", "--check"]});
        let explicit = json!({
            "argv": ["cargo", "fmt", "--", "--check"],
            "cwd": "",
            "env": {},
            "timeout_ms": 120_000
        });
        let dotted = json!({
            "argv": ["cargo", "fmt", "--", "--check"],
            "cwd": ".",
            "timeout_ms": 100
        });
        assert_ne!(
            agent_contracts::ArgumentDigest::from_json(&omitted),
            agent_contracts::ArgumentDigest::from_json(&explicit),
            "authority identity must continue to bind exact submitted JSON"
        );
        let expected = outcome_equivalence_material(&omitted).unwrap();
        assert_eq!(outcome_equivalence_material(&explicit).unwrap(), expected);
        assert_eq!(outcome_equivalence_material(&dotted).unwrap(), expected);
        assert_eq!(
            outcome_equivalence_material(&json!({
                "argv": ["cargo", "fmt", "--", "--check"],
                "cwd": "./"
            }))
            .unwrap(),
            expected
        );

        for different in [
            json!({"argv": ["cargo", "test"]}),
            json!({"argv": ["cargo", "fmt", "--", "--check"], "cwd": "src"}),
            json!({"argv": ["cargo", "fmt", "--", "--check"], "env": {"RUSTFLAGS": "-Dwarnings"}}),
        ] {
            assert_ne!(
                outcome_equivalence_material(&different).unwrap(),
                expected,
                "argv, effective cwd and environment remain semantic fences"
            );
        }
        assert!(
            outcome_equivalence_material(&json!({
                "argv": ["cargo", "fmt"],
                "cwd": "../outside"
            }))
            .is_none(),
            "invalid cwd values must fail closed to raw argument identity"
        );
        assert_ne!(
            outcome_equivalence_material(&json!({
                "argv": ["cargo", "fmt", "--", "--check"],
                "cwd": " "
            }))
            .unwrap(),
            expected,
            "whitespace is a legal path component and must not collapse to workspace root"
        );
    }

    /// TOOL-PROC-01 回归：cwd 里真实存在的可执行文件，`.\` / `./` /
    /// 绝对路径三种写法都能跑（Windows CreateProcess 不搜子进程 cwd
    /// 的平台行为被 resolver 显式抹平）；裸名命中 cwd 内的工作区文件
    /// 属于 shadow，被授权绑定拒绝；不存在的名字返回类型化失败并附
    /// 尝试过的候选。
    #[tokio::test]
    async fn resolution_forms_for_a_binary_in_cwd_all_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let program_name = if cfg!(windows) { "probe.exe" } else { "probe" };
        let program = dir.path().join(program_name);
        #[cfg(windows)]
        {
            let src = std::env::var("ComSpec")
                .unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".into());
            std::fs::copy(src, &program).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // A distribution's echo may dispatch by its executable name.
            std::fs::write(&program, b"#!/bin/sh\nprintf '%s\\n' \"$1\"\n").unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let tool = ProcessRunTool::new(workspace.clone());
        // 显式相对/绝对拼写不受 shadow 限制：`.\`、`./`、绝对路径照常执行。
        for form in [
            format!(".\\{program_name}"),
            format!("./{program_name}"),
            dir.path().join(program_name).to_string_lossy().to_string(),
        ] {
            let run_id = RunId::new();
            let arguments = json!({"argv": [form, "hi"], "cwd": "."});
            let context = ctx(run_id, &arguments);
            let output = tool
                .execute(
                    run_id,
                    "c",
                    arguments,
                    Some(context),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            let output = value(output);
            assert!(
                output.ok,
                "argv0 [{form}] must resolve inside cwd: {}",
                output.model_content
            );
            assert!(
                output.metadata["resolution_scope_key"].is_string()
                    && !output.metadata["resolution_scope_key"]
                        .as_str()
                        .unwrap()
                        .is_empty(),
                "success metadata carries the resolution identity"
            );
        }

        // 裸名命中 cwd 内的工作区文件：与同名外部程序形成 shadow，
        // 授权绑定拒绝并要求用显式相对拼写表达意图。
        let run_id = RunId::new();
        let arguments = json!({"argv": [program_name, "hi"], "cwd": "."});
        let context = ctx(run_id, &arguments);
        let error = tool
            .execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .expect_err("bare-name workspace shadow must be refused");
        let message = error.to_string();
        assert!(
            message.contains("shadow"),
            "the refusal must name the shadow mechanism: {message}"
        );
        assert!(
            message.contains(program_name),
            "the refusal must name the program: {message}"
        );

        // 不存在的名字：类型化失败，候选列表里能看到 resolver 试过的路径。
        let run_id = RunId::new();
        let arguments = json!({"argv": ["nope.exe"], "cwd": "."});
        let context = ctx(run_id, &arguments);
        let output = tool
            .execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let output = value(output);
        assert!(!output.ok);
        let attempted: Vec<String> =
            serde_json::from_value(output.metadata["attempted"].clone()).unwrap();
        assert!(
            attempted.iter().any(|candidate| candidate.contains("nope")),
            "tried candidates are reported: {attempted:?}"
        );
        assert!(output.model_content.contains("executable argv directly"));
        assert!(output.model_content.contains("shell.exec"));
        assert!(
            !output.model_content.contains("tried:"),
            "full resolver candidates stay in metadata instead of consuming the model budget"
        );
        // 失败与成功使用同一套身份语义：scope 稳定，指纹随目录状态变化。
        assert!(output.metadata["resolution_scope_key"].is_string());
        assert!(output.metadata["resolution_fingerprint"].is_string());
    }

    #[tokio::test]
    async fn execution_control_env_override_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace);
        let run_id = RunId::new();
        let arguments = json!({
            "argv": echo_argv("hi"),
            "env": {"PYTHONPATH": "/tmp/injected"}
        });
        let context = ctx(run_id, &arguments);
        let error = tool
            .execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .expect_err("execution-control env override must be refused");
        let message = error.to_string();
        assert!(
            message.contains("PYTHONPATH"),
            "the refusal must name the variable: {message}"
        );
        assert!(
            message.contains("execution-control"),
            "the refusal must name the mechanism: {message}"
        );
    }

    /// The pre-spawn seal recheck fails closed when the resolved target
    /// disappears or its canonical identity changes (symlink re-point)
    /// inside the resolve-to-spawn window. A stable target keeps passing.
    #[test]
    fn executable_seal_intact_rejects_deleted_and_repointed_targets() {
        let dir = tempfile::tempdir().unwrap();
        let target_a = dir.path().join("target-a");
        let target_b = dir.path().join("target-b");
        std::fs::write(&target_a, b"a").unwrap();
        std::fs::write(&target_b, b"b").unwrap();

        // A plain file path: the canonical identity is stable, and it
        // fails closed once the file is gone.
        let plain = dir.path().join("plain-tool");
        std::fs::write(&plain, b"plain").unwrap();
        let plain_seal = std::fs::canonicalize(&plain).unwrap();
        assert!(executable_seal_intact(&plain, &plain_seal));
        std::fs::remove_file(&plain).unwrap();
        assert!(!executable_seal_intact(&plain, &plain_seal));

        // A symlinked program path: the seal is the canonicalized target,
        // so re-pointing the link to a different target invalidates it.
        // Windows may refuse to create symlinks without the developer
        // mode; that environment skips the re-point scenario.
        let link = dir.path().join("tool");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target_a, &link).unwrap();
            let seal = std::fs::canonicalize(&link).unwrap();
            assert_eq!(seal, std::fs::canonicalize(&target_a).unwrap());
            assert!(executable_seal_intact(&link, &seal));

            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&target_b, &link).unwrap();
            assert!(
                !executable_seal_intact(&link, &seal),
                "a re-pointed symlink must fail the seal recheck"
            );
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::symlink_file;
            if symlink_file(&target_a, &link).is_ok() {
                let seal = std::fs::canonicalize(&link).unwrap();
                assert_eq!(seal, std::fs::canonicalize(&target_a).unwrap());
                assert!(executable_seal_intact(&link, &seal));

                let _ = std::fs::remove_file(&link);
                if symlink_file(&target_b, &link).is_ok() {
                    assert!(!executable_seal_intact(&link, &seal));
                }
            }
        }
    }

    /// 指纹 v2：目录状态超过 preview 的 20 个名字后，第 25 个条目变化
    /// 也必须改变指纹（identity ≠ 显示窗口）；env 顺序不影响指纹；
    /// scope 在内容变化时保持稳定。
    #[test]
    fn fingerprint_covers_full_directory_state_and_canonical_env() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..30 {
            std::fs::write(dir.path().join(format!("file{index:02}.txt")), "x").unwrap();
        }
        let env_a: HashMap<String, String> =
            [("K1".into(), "v1".into()), ("K2".into(), "v2".into())].into();
        let family_a = candidate_family("probe", dir.path(), &env_a);
        let (scope_a, fp_a) = resolution_identity(&family_a, dir.path(), &env_a);

        // 同一状态：指纹稳定（HashMap 迭代顺序无关）。
        let env_b: HashMap<String, String> =
            [("K2".into(), "v2".into()), ("K1".into(), "v1".into())].into();
        let family_b = candidate_family("probe", dir.path(), &env_b);
        let (scope_b, fp_b) = resolution_identity(&family_b, dir.path(), &env_b);
        assert_eq!(scope_a, scope_b);
        assert_eq!(fp_a, fp_b);

        // 第 25 个条目消失：preview 前 20 名不变，但指纹必须变。
        // （目录状态指纹覆盖名字集合——解析域的前置是“存在与否”，
        // 同名文件的字节重建不属于解析前置。）
        std::fs::remove_file(dir.path().join("file24.txt")).unwrap();
        let family_c = candidate_family("probe", dir.path(), &env_a);
        let (_scope_c, fp_c) = resolution_identity(&family_c, dir.path(), &env_a);
        assert_ne!(fp_a, fp_c, "beyond-preview changes must move the epoch");
        assert_eq!(scope_a, _scope_c, "content changes never move the scope");

        // 新增文件同样推进 epoch，scope 不变。
        std::fs::write(dir.path().join("zz_new.bin"), "y").unwrap();
        let family_d = candidate_family("probe", dir.path(), &env_a);
        let (_scope_d, fp_d) = resolution_identity(&family_d, dir.path(), &env_a);
        assert_ne!(fp_c, fp_d);
        assert_eq!(scope_a, _scope_d);
    }

    #[test]
    fn resolution_scope_binds_normalized_program_and_candidate_family() {
        let dir = tempfile::tempdir().unwrap();
        let env = HashMap::new();
        let foo_before = candidate_family("foo", dir.path(), &env);
        let bar = candidate_family("bar", dir.path(), &env);
        let (foo_scope_before, foo_fingerprint_before) =
            resolution_identity(&foo_before, dir.path(), &env);
        let (bar_scope, _) = resolution_identity(&bar, dir.path(), &env);
        assert_ne!(
            foo_scope_before, bar_scope,
            "different argv0 candidate families must never share a blocker scope"
        );

        // Installing the requested candidate moves its world fingerprint but
        // not its lineage. A later successful `foo` can therefore resolve
        // the exact `foo` blocker without becoming equivalent to `bar`.
        std::fs::write(dir.path().join("foo"), "program").unwrap();
        let foo_after = candidate_family("foo", dir.path(), &env);
        let (foo_scope_after, foo_fingerprint_after) =
            resolution_identity(&foo_after, dir.path(), &env);
        assert_eq!(foo_scope_before, foo_scope_after);
        assert_ne!(foo_fingerprint_before, foo_fingerprint_after);

        let slash_form = candidate_family("./foo", dir.path(), &env);
        let backslash_form = candidate_family(".\\foo", dir.path(), &env);
        let (slash_scope, _) = resolution_identity(&slash_form, dir.path(), &env);
        let (backslash_scope, _) = resolution_identity(&backslash_form, dir.path(), &env);
        assert_eq!(
            slash_scope, backslash_scope,
            "the model-visible slash aliases normalize to one candidate family"
        );

        let absolute = dir.path().join("foo");
        let dotted_absolute = dir.path().join(".").join("foo");
        let direct_family = candidate_family(&absolute.to_string_lossy(), dir.path(), &env);
        let dotted_family = candidate_family(&dotted_absolute.to_string_lossy(), dir.path(), &env);
        let (direct_scope, _) = resolution_identity(&direct_family, dir.path(), &env);
        let (dotted_scope, _) = resolution_identity(&dotted_family, dir.path(), &env);
        assert_eq!(
            direct_scope, dotted_scope,
            "lexical dot segments are normalized"
        );

        #[cfg(windows)]
        {
            let upper = candidate_family("FOO", dir.path(), &env);
            let (upper_scope, _) = resolution_identity(&upper, dir.path(), &env);
            assert_eq!(
                foo_scope_after, upper_scope,
                "Windows lookup is case-insensitive"
            );
        }
        #[cfg(not(windows))]
        {
            let upper = candidate_family("FOO", dir.path(), &env);
            let (upper_scope, _) = resolution_identity(&upper, dir.path(), &env);
            assert_ne!(
                foo_scope_after, upper_scope,
                "Unix lookup is case-sensitive"
            );
        }
    }

    #[test]
    fn explicit_path_and_platform_extensions_define_the_resolved_family() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        #[cfg(windows)]
        let source = std::path::PathBuf::from(
            std::env::var("ComSpec").unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".into()),
        );
        #[cfg(not(windows))]
        let source = std::path::PathBuf::from("/bin/echo");
        let file_name = if cfg!(windows) {
            "family.exe"
        } else {
            "family"
        };
        std::fs::copy(source, bin.join(file_name)).unwrap();

        let mut env = HashMap::new();
        env.insert(
            "PATH".into(),
            std::env::join_paths([std::path::Path::new("bin")])
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        );
        #[cfg(windows)]
        env.insert("PATHEXT".into(), ".EXE".into());

        let resolution = resolve_program("family", dir.path(), &env)
            .expect("the requested-cwd-relative PATH candidate must resolve");
        assert_eq!(
            normalized_path_identity(&resolution.executable),
            normalized_path_identity(&bin.join(file_name))
        );

        let other_family = candidate_family("other", dir.path(), &env);
        let (other_scope, _) = resolution_identity(&other_family, dir.path(), &env);
        assert_ne!(resolution.scope_key, other_scope);
    }

    #[tokio::test]
    async fn process_run_executes_argv_without_a_shell() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace.clone());
        let run_id = RunId::new();
        let arguments = json!({"argv": echo_argv("argv no shell")});
        let context = ctx(run_id, &arguments);
        let output = tool
            .execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let output = value(output);
        assert!(output.ok, "command failed: {}", output.summary);
        assert!(
            output.model_content.contains("argv no shell"),
            "the arg must arrive verbatim: {}",
            output.model_content
        );
        assert_eq!(output.metadata["cwd"], ".");
        assert_eq!(output.metadata["timeout_source"], "default");
        assert_eq!(output.metadata["default_timeout_ms"], 30_000);
        assert_eq!(output.metadata["timeout_ms"], 30_000);
        assert_eq!(output.metadata["timeout_limit_ms"], 120_000);
    }

    #[tokio::test]
    async fn empty_process_capture_does_not_publish_an_unreadable_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace);
        let run_id = RunId::new();
        let arguments = json!({"argv": quiet_success_argv()});
        let context = ctx(run_id, &arguments);
        let output = value(
            tool.execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );

        assert!(output.ok, "quiet command failed: {}", output.summary);
        assert_eq!(output.metadata["output_bytes"], 0);
        assert_eq!(output.metadata["artifact_bytes"], 0);
        assert!(output.artifact_ref.is_none());
        assert_eq!(
            output.model_content, "process produced no stdout/stderr",
            "zero-byte success must be terminal without inviting artifact.read"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn absolute_comspec_preserves_a_verbatim_command_string() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace);
        let run_id = RunId::new();
        let arguments = json!({
            "argv": [
                std::env::var("ComSpec")
                    .unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".into()),
                "/D",
                "/C",
                "exit /b 0"
            ]
        });
        let context = ctx(run_id, &arguments);
        let output = value(
            tool.execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );

        assert!(output.ok, "absolute ComSpec command failed: {output:?}");
    }

    fn write_marker_argv() -> Vec<String> {
        #[cfg(windows)]
        {
            vec!["cmd".into(), "/C".into(), "echo spawned> marker.txt".into()]
        }
        #[cfg(not(windows))]
        {
            vec!["sh".into(), "-c".into(), "echo spawned > marker.txt".into()]
        }
    }

    #[tokio::test]
    async fn process_run_missing_program_lists_the_cwd_instead_of_a_dead_end() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        std::fs::write(dir.path().join("src.rs"), "fn main() {}\n").unwrap();
        let tool = ProcessRunTool::new(workspace);
        let run_id = RunId::new();
        let arguments = json!({"argv": ["protocol_tests.exe"]});
        let context = ctx(run_id, &arguments);
        let output = tool
            .execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let output = value(output);
        assert!(!output.ok, "a missing program must fail the call");
        assert_eq!(
            output.metadata[agent_contracts::TOOL_FAILURE_CLASS_KEY],
            json!("path_not_found")
        );
        assert!(
            output.model_content.contains("protocol_tests.exe"),
            "the invented name must be echoed: {}",
            output.model_content
        );
        assert!(
            output.model_content.contains("src.rs"),
            "the cwd listing must show what exists: {}",
            output.model_content
        );
        assert_eq!(output.metadata["entries"], json!(["src.rs"]));
    }

    #[tokio::test]
    async fn process_run_without_effect_identity_does_not_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace);
        let marker = dir.path().join("marker.txt");
        let error = tool
            .execute(
                RunId::new(),
                "c",
                json!({"argv": write_marker_argv()}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("cannot spawn without Core-issued effect identity"),
            "{error}"
        );
        assert!(
            !marker.exists(),
            "fail-closed admission must happen before the child can mutate"
        );
    }

    #[tokio::test]
    async fn process_run_rejects_a_mismatched_identity_before_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace);
        let marker = dir.path().join("marker.txt");
        let run_id = RunId::new();
        let arguments = json!({"argv": write_marker_argv()});
        let stolen =
            crate::tools::test_process_effect_context(run_id, "c", "shell.exec", &arguments);
        let error = tool
            .execute(
                run_id,
                "c",
                arguments,
                Some(stolen),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("process spawn identity is for 'shell.exec'"),
            "{error}"
        );
        assert!(
            !marker.exists(),
            "a shell.exec lease must not start a process.run child"
        );
    }

    #[tokio::test]
    async fn process_run_ignores_an_unused_command_field() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace.clone());
        let run_id = RunId::new();
        let arguments = json!({
            "command": "this must not run",
            "argv": echo_argv("argv wins")
        });
        let context = ctx(run_id, &arguments);
        let output = value(
            tool.execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert!(output.ok, "command failed: {}", output.summary);
        assert!(
            output.model_content.contains("argv wins"),
            "spawn must follow argv, not an unused command field: {}",
            output.model_content
        );
        assert!(
            !output.model_content.contains("this must not run"),
            "the unused command field must not be executed: {}",
            output.model_content
        );
    }

    #[tokio::test]
    async fn process_run_honors_cwd_and_env() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        let tool = ProcessRunTool::new(workspace.clone());
        let run_id = RunId::new();

        // Print the cwd and an env override through the platform echo.
        #[cfg(windows)]
        let argv: Vec<String> = vec![
            "cmd".into(),
            "/C".into(),
            "echo %CD% && echo %TOOLS_06_VAR%".into(),
        ];
        #[cfg(not(windows))]
        let argv: Vec<String> = vec!["sh".into(), "-c".into(), "pwd && echo $TOOLS_06_VAR".into()];

        let arguments = json!({
            "argv": argv,
            "cwd": "sub",
            "env": {"TOOLS_06_VAR": "injected"},
            "timeout_ms": 15000
        });
        let context = ctx(run_id, &arguments);
        let output = tool
            .execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let output = value(output);
        assert!(output.ok, "command failed: {}", output.summary);
        assert_eq!(output.metadata["cwd"], "sub");
        assert!(
            output.model_content.contains("injected"),
            "the env override must reach the process: {}",
            output.model_content
        );
    }

    #[tokio::test]
    async fn process_run_rejects_escaping_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace.clone());
        let run_id = RunId::new();
        let result = tool
            .execute(
                run_id,
                "c",
                json!({"argv": echo_argv("x"), "cwd": "../escape"}),
                None,
                CancellationToken::new(),
            )
            .await;
        assert!(
            result.is_err(),
            "a cwd escaping the workspace must be refused"
        );
    }

    #[tokio::test]
    async fn process_run_cancellation_kills_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace.clone());

        #[cfg(windows)]
        let argv = vec![
            "ping".to_string(),
            "-n".to_string(),
            "20".to_string(),
            "127.0.0.1".to_string(),
        ];
        #[cfg(not(windows))]
        let argv = vec!["sleep".to_string(), "30".to_string()];

        let cancel = CancellationToken::new();
        let cancel_for_task = cancel.clone();
        let run_id = RunId::new();
        let arguments = json!({"argv": argv, "timeout_ms": 60000});
        let context = ctx(run_id, &arguments);
        let handle = tokio::spawn(async move {
            let started = std::time::Instant::now();
            let output = tool
                .execute(run_id, "c", arguments, Some(context), cancel_for_task)
                .await
                .unwrap();
            (output, started.elapsed())
        });

        tokio::time::sleep(Duration::from_millis(400)).await;
        cancel.cancel();

        let (output, elapsed) = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("tool did not stop after cancellation")
            .unwrap();
        let output = value(output);
        assert!(!output.ok, "cancelled process must report failure");
        assert!(
            output.summary.contains("cancel"),
            "summary should mention cancellation: {}",
            output.summary
        );
        assert!(
            elapsed < Duration::from_secs(8),
            "cancellation took too long: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn cancelled_process_run_does_not_roll_back_a_file_the_child_already_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace.clone());
        let marker = dir.path().join("landed.txt");

        #[cfg(windows)]
        let argv: Vec<String> = vec![
            "cmd".into(),
            "/C".into(),
            "<NUL set /p =TAIL-BEFORE-CANCEL& echo landed> landed.txt & ping -n 20 127.0.0.1 >NUL"
                .into(),
        ];
        #[cfg(not(windows))]
        let argv: Vec<String> = vec![
            "sh".into(),
            "-c".into(),
            "printf TAIL-BEFORE-CANCEL; echo landed > landed.txt; sleep 30".into(),
        ];

        let cancel = CancellationToken::new();
        let cancel_for_task = cancel.clone();
        let run_id = RunId::new();
        let arguments = json!({"argv": argv, "timeout_ms": 60000});
        let context = ctx(run_id, &arguments);
        let reconcile_context = context.clone();
        let handle = tokio::spawn(async move {
            tool.execute(run_id, "c", arguments, Some(context), cancel_for_task)
                .await
                .unwrap()
        });

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if marker.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        cancel.cancel();
        assert!(
            marker.exists(),
            "the child must write the file before cancellation"
        );

        let output = value(
            tokio::time::timeout(Duration::from_secs(10), handle)
                .await
                .expect("tool did not stop after cancellation")
                .unwrap(),
        );
        assert!(!output.ok, "cancelled process must report failure");
        assert!(
            marker.exists(),
            "cancellation kills the tree; it does not roll back mutations the child already performed"
        );
        match workspace.reconcile(&reconcile_context).unwrap() {
            EffectReconciliation::NotApplied { .. } => {
                panic!("a spawned process must not look like it never started")
            }
            EffectReconciliation::NotManaged => {
                panic!("process.run is a managed non-transactional process effect")
            }
            EffectReconciliation::CompletedValue { .. }
            | EffectReconciliation::Ambiguous { .. }
            | EffectReconciliation::Applied { .. } => {}
        }
        assert!(output.model_content.contains("TAIL-BEFORE-CANCEL"));
        assert_eq!(output.metadata["pipes_drained"], true);
    }

    /// EOF-before-exit argv: the child closes stdout/stderr and keeps
    /// running for 30 seconds. Windows closes the real std handles via
    /// kernel32 (argv is passed without a shell, so the quoting is safe);
    /// Unix uses the classic `exec 1>&-` fd close.
    fn eof_before_exit_argv() -> Vec<String> {
        #[cfg(windows)]
        {
            vec![
                "powershell".into(),
                "-NoProfile".into(),
                "-Command".into(),
                "$k=Add-Type -MemberDefinition '[DllImport(\"kernel32.dll\")] public static extern IntPtr GetStdHandle(int nStdHandle); [DllImport(\"kernel32.dll\")] public static extern bool CloseHandle(IntPtr hObject);' -Name K -Namespace W -PassThru; [void]$k::CloseHandle($k::GetStdHandle(-11)); [void]$k::CloseHandle($k::GetStdHandle(-12)); Start-Sleep 30".into(),
            ]
        }
        #[cfg(not(windows))]
        {
            vec!["sh".into(), "-c".into(), "exec 1>&- 2>&-; sleep 30".into()]
        }
    }

    #[tokio::test]
    async fn process_run_output_eof_before_exit_still_times_out() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace.clone());
        let run_id = RunId::new();
        let arguments = json!({"argv": eof_before_exit_argv(), "timeout_ms": 8000});
        let context = ctx(run_id, &arguments);
        let started = std::time::Instant::now();
        // Watchdog: the old code waited `child.wait()` inside the EOF arm,
        // which would run the full 30s child and trip this bound.
        let output = value(
            tokio::time::timeout(
                Duration::from_secs(20),
                tool.execute(
                    run_id,
                    "c",
                    arguments,
                    Some(context),
                    CancellationToken::new(),
                ),
            )
            .await
            .expect("EOF-before-exit must stay bounded by the timeout (watchdog tripped)")
            .unwrap(),
        );
        let elapsed = started.elapsed();
        assert!(
            !output.ok,
            "a timed-out process must report failure: {}",
            output.summary
        );
        assert!(
            output.summary.to_ascii_lowercase().contains("timed out"),
            "the deadline arm must fire after output EOF: {}",
            output.summary
        );
        assert_eq!(output.metadata["timeout_source"], "explicit");
        assert_eq!(output.metadata["default_timeout_ms"], 30_000);
        assert_eq!(output.metadata["timeout_limit_ms"], 120_000);
        assert_eq!(
            output.failure_class(),
            Some(agent_contracts::ToolFailureClass::Timeout)
        );
        let mut projected = output.clone();
        let diagnosis = agent_contracts::take_runtime_diagnosis(&mut projected);
        agent_contracts::apply_runtime_diagnosis(&mut projected, diagnosis);
        assert!(
            projected.metadata["_runtime"]["recovery_hint"]
                .as_str()
                .unwrap()
                .contains("process.session")
        );
        assert!(projected.model_content.contains("8000ms explicit deadline"));
        assert!(
            !projected
                .metadata
                .as_object()
                .unwrap()
                .contains_key(agent_contracts::TOOL_RECOVERY_HINT_KEY)
        );
        assert!(
            elapsed >= Duration::from_secs(6),
            "the run must hold its budget: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn process_run_output_eof_before_exit_still_honors_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessRunTool::new(workspace.clone());

        let cancel = CancellationToken::new();
        let cancel_for_task = cancel.clone();
        let run_id = RunId::new();
        let arguments = json!({"argv": eof_before_exit_argv(), "timeout_ms": 60000});
        let context = ctx(run_id, &arguments);
        let handle = tokio::spawn(async move {
            let started = std::time::Instant::now();
            let output = tool
                .execute(run_id, "c", arguments, Some(context), cancel_for_task)
                .await
                .unwrap();
            (output, started.elapsed())
        });

        // Give the child time to reach the handle-close (PowerShell's
        // Add-Type cold start dominates); a cancel that lands earlier still
        // passes through the same select, it just exercises the open-output
        // path the existing cancellation test already covers.
        tokio::time::sleep(Duration::from_secs(8)).await;
        cancel.cancel();

        let (output, elapsed) = tokio::time::timeout(Duration::from_secs(20), handle)
            .await
            .expect("tool did not stop after cancellation (watchdog tripped)")
            .unwrap();
        let output = value(output);
        assert!(!output.ok, "cancelled process must report failure");
        assert!(
            output.summary.contains("cancel"),
            "summary should mention cancellation: {}",
            output.summary
        );
        assert!(
            elapsed <= Duration::from_secs(12),
            "EOF-before-exit must not delay cancellation: {elapsed:?}"
        );
    }
}
