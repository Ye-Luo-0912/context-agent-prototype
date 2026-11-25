use serde_json::json;
use sha2::{Digest, Sha256};

use super::{
    DISCOVERY_MAX_QUERY_CHARS, DISCOVERY_MAX_RESULT_CHARS, DiscoveryMiss, ResourceDescriptor,
    compact_tool_purpose, search_tool_catalog_filtered,
};
use crate::{
    AgentError, AgentResult, CAPABILITY_MANAGE, CAPABILITY_SEARCH_DEFAULT_LIMIT,
    CAPABILITY_SEARCH_MAX_LIMIT, ContentDigest, MAX_TOOL_METADATA_BYTES, ToolCatalogEntry,
    ToolFailureClass, ToolOutput, ToolSemanticRole, tool_failure_output,
};

// Slash cannot appear in the legacy tool-name cursor.
const CURSOR_PREFIX: &str = "tool-page/v1:";
const PAGE_SUFFIX_RESERVE: usize = 320;
const PAGE_METADATA_RESERVE: usize = 1_024;

/// Read-only paging over one relevance-ranked result. A cursor addresses a
/// position in that result and never loads or authorizes a tool.
pub struct ToolCatalogSearchPage {
    entries: Vec<ToolCatalogEntry>,
    offset: usize,
    inline: String,
    descriptors: Vec<ResourceDescriptor>,
    active: usize,
    next_cursor: Option<String>,
    legacy_cursor: bool,
}

impl ToolCatalogSearchPage {
    /// A combined request can only choose from the full first-page search.
    pub fn validate_find_load(query: Option<&str>, cursor: Option<&str>) -> AgentResult<()> {
        if cursor.is_some()
            || query.is_none_or(|query| {
                query.trim().is_empty() || query.chars().count() > DISCOVERY_MAX_QUERY_CHARS
            })
        {
            return Err(AgentError::InvalidRequest(
                "capability.manage find_load requires a nonempty bounded query and no cursor"
                    .into(),
            ));
        }
        Ok(())
    }

    /// Report the argument error and offer a direct `load` call when the
    /// caller supplied one exact catalog name in place of a query.
    pub fn find_load_argument_feedback(
        call_id: &str,
        catalog: &[ToolCatalogEntry],
        query: Option<&str>,
        cursor: Option<&str>,
        name: Option<&str>,
        role: Option<ToolSemanticRole>,
    ) -> AgentResult<Option<ToolOutput>> {
        let Err(error) = Self::validate_find_load(query, cursor) else {
            return Ok(None);
        };
        let Some(name) = name.filter(|name| {
            cursor.is_none()
                && query.is_none_or(|query| query.trim().is_empty())
                && !name.is_empty()
                && name.len() <= crate::MAX_TOOL_REQUIREMENT_NAME_CHARS
                && !name.chars().any(char::is_control)
        }) else {
            return Err(error);
        };
        let mut matching = catalog.iter().filter(|entry| entry.name == name);
        let Some(entry) = matching.next() else {
            return Err(error);
        };
        if matching.next().is_some()
            || role.is_some_and(|role| !entry.effective_roles().contains(&role))
        {
            return Err(error);
        }
        let arguments = json!({"op":"load", "name":entry.name});
        let hint = format!("Call capability.manage {arguments} if this tool is still needed.");
        let class = ToolFailureClass::InvalidRequest;
        let output = tool_failure_output(
            call_id,
            CAPABILITY_MANAGE,
            class,
            "capability.manage find_load refused: missing query",
            format!("find_load needs a query. {hint}"),
            json!({
                "op":"find_load",
                "load_status":"invalid_arguments",
                "suggested_call":{"tool":CAPABILITY_MANAGE,"arguments":arguments},
                "recovery_hint":hint,
            }),
        );
        Ok(Some(
            output.with_native_execution_facts(
                crate::ToolExecutionFacts::empty()
                    .with_verification(false)
                    .with_mutation_bound(false)
                    .with_failure(crate::RuntimeDiagnosis { class, hint }),
            ),
        ))
    }

    /// Prefer an unambiguous exact name, then a case/separator variant,
    /// then a sole search result. The display limit never decides uniqueness.
    pub fn find_load_target(&self, query: &str) -> Option<String> {
        let query = query.trim();
        let mut exact = self.entries.iter().filter(|entry| entry.name == query);
        if let Some(first) = exact.next() {
            return exact.next().is_none().then(|| first.name.clone());
        }
        let label = catalog_name_label(query);
        let mut aliases = self
            .entries
            .iter()
            .filter(|entry| catalog_name_label(&entry.name) == label);
        if let Some(first) = aliases.next() {
            return aliases.next().is_none().then(|| first.name.clone());
        }
        match self.entries.as_slice() {
            [entry] => Some(entry.name.clone()),
            _ => None,
        }
    }

    pub fn new(
        entries: &[ToolCatalogEntry],
        query: Option<&str>,
        role: Option<ToolSemanticRole>,
        limit: Option<usize>,
        cursor: Option<&str>,
    ) -> Result<Self, ToolCatalogCursorError> {
        let query = query.unwrap_or_default().trim().to_lowercase();
        let mut entries = search_tool_catalog_filtered(entries, Some(&query), role, usize::MAX);
        if query.is_empty() {
            entries.sort_by(|left, right| left.name.cmp(&right.name));
        }
        let limit = limit
            .unwrap_or(CAPABILITY_SEARCH_DEFAULT_LIMIT)
            .clamp(1, CAPABILITY_SEARCH_MAX_LIMIT);
        let revision = || {
            // A change outside the exact ranked result cannot invalidate it.
            let mut hash = Sha256::new();
            serde_json::to_writer(&mut hash, &(&query, role, &entries))
                .expect("catalog rows serialize as JSON");
            ContentDigest::from_bytes(hash.finalize().into())
        };
        let mut resolved_revision = None;
        let (offset, legacy_cursor) = match cursor {
            Some(cursor) if cursor.starts_with(CURSOR_PREFIX) => {
                let (requested, offset) = parse_cursor(cursor)?;
                let current = revision();
                if requested != current {
                    return Err(ToolCatalogCursorError::Stale { requested, current });
                }
                if offset >= entries.len() {
                    return Err(ToolCatalogCursorError::Invalid);
                }
                resolved_revision = Some(current);
                (offset, false)
            }
            Some(name) => {
                // Older callers passed the exact final name from the
                // previous page. Find it in relevance order, not name order.
                let index = entries
                    .iter()
                    .position(|entry| entry.name == name)
                    .ok_or(ToolCatalogCursorError::Invalid)?;
                (index + 1, true)
            }
            None => (0, false),
        };
        let (inline, descriptors) = inline_listing(&entries[offset..], limit);
        let end = offset + descriptors.len();
        let next_cursor = (end < entries.len()).then(|| {
            let revision = resolved_revision.unwrap_or_else(revision);
            format!("{CURSOR_PREFIX}{revision}:{end}")
        });
        let active = entries
            .iter()
            .filter(|entry| entry.state.in_surface())
            .count();
        Ok(Self {
            entries,
            offset,
            inline,
            descriptors,
            active,
            next_cursor,
            legacy_cursor,
        })
    }

    /// Keep the existing complete result artifact on the first page. Further
    /// pages can recover their position from the cursor without re-sealing it.
    pub fn listing_to_spill(&self) -> Option<String> {
        (self.offset == 0 && self.next_cursor.is_some()).then(|| catalog_listing(&self.entries))
    }

    pub fn into_output(self, call_id: String, artifact_ref: Option<String>) -> ToolOutput {
        let mut model_content = if self.descriptors.is_empty() {
            if self.offset == 0 {
                "no tools match".to_owned()
            } else {
                "end of tool search results".to_owned()
            }
        } else {
            self.inline
        };
        if let Some(cursor) = &self.next_cursor {
            model_content.push_str(&format!(
                "\nnext_cursor={cursor}\nReuse the same query and role."
            ));
        }
        if let Some(artifact) = &artifact_ref {
            model_content.push_str(&format!(
                "\nRanked results: artifact.read reference={artifact}"
            ));
        }
        ToolOutput {
            call_id,
            tool_name: CAPABILITY_MANAGE.into(),
            ok: true,
            summary: format!(
                "{} tools matched ({} loaded)",
                self.entries.len(),
                self.active
            ),
            model_content,
            artifact_ref,
            metadata: json!({
                "op": "search",
                "kind": "tool",
                "total": self.entries.len(),
                "active": self.active,
                "returned": self.descriptors.len(),
                "has_more": self.next_cursor.is_some(),
                "next_cursor": self.next_cursor,
                "legacy_cursor": self.legacy_cursor,
                "descriptors": self.descriptors,
            }),
        }
    }

    pub fn into_find_load_miss(self, call_id: String, artifact_ref: Option<String>) -> ToolOutput {
        let reason = if self.entries.is_empty() {
            "not_found"
        } else {
            "ambiguous"
        };
        let mut output = self.into_output(call_id, artifact_ref);
        output.metadata["requested_op"] = json!("find_load");
        output.metadata["load_status"] = json!(reason);
        let notice = if reason == "ambiguous" {
            "No unique tool loaded. Choose an exact listed tool and use capability.manage with op=load and its name.\n"
        } else {
            "No unique tool loaded.\n"
        };
        if output.model_content.chars().count() + notice.len() <= DISCOVERY_MAX_RESULT_CHARS {
            output.model_content.insert_str(0, notice);
        }
        output.summary = format!("no unique tool loaded; {}", output.summary);
        output
    }
}

fn catalog_name_label(name: &str) -> String {
    name.split(|ch: char| ch.is_ascii_whitespace() || matches!(ch, '.' | ':' | '_' | '-'))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(".")
        .to_ascii_lowercase()
}

fn catalog_listing(entries: &[ToolCatalogEntry]) -> String {
    entries
        .iter()
        .map(catalog_row)
        .collect::<Vec<_>>()
        .join("\n")
}

fn inline_listing(entries: &[ToolCatalogEntry], limit: usize) -> (String, Vec<ResourceDescriptor>) {
    let mut rows = String::new();
    let mut descriptors = Vec::new();
    let mut text_remaining = DISCOVERY_MAX_RESULT_CHARS - PAGE_SUFFIX_RESERVE;
    let mut metadata_remaining = MAX_TOOL_METADATA_BYTES - PAGE_METADATA_RESERVE;
    for entry in entries.iter().take(limit) {
        let row = catalog_row(entry);
        let descriptor = ResourceDescriptor::from_tool(entry, None);
        let separator = usize::from(!descriptors.is_empty());
        let width = row.chars().count() + separator;
        let metadata_bytes = serde_json::to_string(&descriptor)
            .expect("catalog descriptor serializes as JSON")
            .len()
            + separator;
        // Admitted tool names and purposes fit a whole first row. Subsequent
        // rows share both budgets with the cursor and artifact metadata.
        if !descriptors.is_empty()
            && (width > text_remaining || metadata_bytes > metadata_remaining)
        {
            break;
        }
        text_remaining = text_remaining.saturating_sub(width);
        metadata_remaining = metadata_remaining.saturating_sub(metadata_bytes);
        if !descriptors.is_empty() {
            rows.push('\n');
        }
        rows.push_str(&row);
        descriptors.push(descriptor);
    }
    (rows, descriptors)
}

fn catalog_row(entry: &ToolCatalogEntry) -> String {
    let purpose = compact_tool_purpose(&entry.description).replace(
        |ch: char| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'),
        " ",
    );
    format!("{}\t{}\t{purpose}", entry.state.as_str(), entry.name)
}

fn parse_cursor(cursor: &str) -> Result<(ContentDigest, usize), ToolCatalogCursorError> {
    let (digest, offset) = cursor
        .strip_prefix(CURSOR_PREFIX)
        .and_then(|token| token.split_once(':'))
        .ok_or(ToolCatalogCursorError::Invalid)?;
    let digest = digest
        .parse()
        .map_err(|_| ToolCatalogCursorError::Invalid)?;
    let index = offset
        .parse::<usize>()
        .map_err(|_| ToolCatalogCursorError::Invalid)?;
    if index == 0 || index.to_string() != offset {
        return Err(ToolCatalogCursorError::Invalid);
    }
    Ok((digest, index))
}

#[derive(Debug)]
pub enum ToolCatalogCursorError {
    Invalid,
    Stale {
        requested: ContentDigest,
        current: ContentDigest,
    },
}

impl ToolCatalogCursorError {
    pub fn into_output(self, call_id: String) -> ToolOutput {
        let (status, message, mut metadata) = match self {
            Self::Invalid => (
                "invalid_cursor",
                "Invalid tool search cursor. Start a new search without cursor.",
                json!({}),
            ),
            Self::Stale { requested, current } => (
                "stale_cursor",
                "Tool search results changed. Restart the search without cursor.",
                DiscoveryMiss::StaleRevision {
                    requested: requested.to_string(),
                    current: current.to_string(),
                }
                .to_metadata(),
            ),
        };
        metadata["op"] = json!("search");
        metadata["kind"] = json!("tool");
        metadata["pagination_status"] = json!(status);
        tool_failure_output(
            call_id,
            CAPABILITY_MANAGE,
            ToolFailureClass::InvalidRequest,
            message,
            message,
            metadata,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToolLifecycle, ToolRisk};

    #[test]
    fn exact_name_repair_respects_catalog_role_and_cursor() {
        let row = entry("fs.list", "List workspace files");
        let catalog = std::slice::from_ref(&row);
        let output = ToolCatalogSearchPage::find_load_argument_feedback(
            "x",
            catalog,
            None,
            None,
            Some("fs.list"),
            None,
        )
        .unwrap()
        .unwrap();
        assert!(!output.ok);
        assert_eq!(
            output.metadata["suggested_call"]["arguments"],
            json!({"op":"load","name":"fs.list"}),
        );
        assert!(
            ToolCatalogSearchPage::find_load_argument_feedback(
                "x",
                catalog,
                Some("list"),
                None,
                Some("fs.list"),
                None,
            )
            .unwrap()
            .is_none()
        );
        for (name, cursor, role) in [
            ("fs.unknown", None, None),
            ("fs.list", Some("cursor"), None),
            ("fs.list", None, Some(ToolSemanticRole::Verify)),
        ] {
            assert!(
                ToolCatalogSearchPage::find_load_argument_feedback(
                    "x",
                    catalog,
                    None,
                    cursor,
                    Some(name),
                    role,
                )
                .is_err()
            );
        }
        let ambiguous = [row.clone(), row];
        assert!(
            ToolCatalogSearchPage::find_load_argument_feedback(
                "x",
                &ambiguous,
                None,
                None,
                Some("fs.list"),
                None,
            )
            .is_err()
        );
    }
    fn entry(name: &str, description: &str) -> ToolCatalogEntry {
        ToolCatalogEntry {
            name: name.into(),
            state: ToolLifecycle::Available,
            owner: "fixture".into(),
            description: description.into(),
            risk: ToolRisk::ReadOnly,
            roles: vec![ToolSemanticRole::Search],
        }
    }

    #[test]
    fn bounded_pages_cover_every_hit_once_and_reuse_the_ranked_listing() {
        let description = "目录检索\t项目\u{2028}源码".repeat(13);
        let entries: Vec<_> = (0..120)
            .rev()
            .map(|i| entry(&format!("source.{i:03}"), &description))
            .collect();
        let mut cursor = None;
        let mut found = Vec::new();
        loop {
            let page =
                ToolCatalogSearchPage::new(&entries, None, None, Some(50), cursor.as_deref())
                    .expect("ranked page");
            let spill = page.listing_to_spill();
            if found.is_empty() {
                assert_eq!(spill.unwrap().lines().count(), entries.len());
            } else {
                assert!(spill.is_none());
            }
            let output = page.into_output("page".into(), None);
            assert!(output.model_content.chars().count() <= DISCOVERY_MAX_RESULT_CHARS);
            assert!(output.metadata.to_string().len() <= MAX_TOOL_METADATA_BYTES);
            let hits = output.metadata["descriptors"].as_array().unwrap();
            assert!(!hits.is_empty());
            assert!(hits.len() < 50);
            for line in output
                .model_content
                .lines()
                .filter(|line| line.contains('\t'))
            {
                assert_eq!(line.split('\t').count(), 3);
            }
            found.extend(
                hits.iter()
                    .map(|hit| hit["ref"]["id"].as_str().unwrap().to_owned()),
            );
            cursor = output.metadata["next_cursor"].as_str().map(str::to_owned);
            if let Some(cursor) = &cursor {
                assert!(
                    output
                        .model_content
                        .contains(&format!("next_cursor={cursor}"))
                );
            } else {
                break;
            }
            assert!(found.len() < entries.len());
        }
        assert_eq!(
            found,
            (0..120)
                .map(|i| format!("source.{i:03}"))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn cursor_binds_to_query_role_and_matching_result() {
        let mut entries = vec![
            entry("aaa.find", "Find needle in indexed source."),
            entry("bbb.find", "Find needle in titles."),
            entry("zzz.needle", "Exact name."),
        ];
        let cursor = ToolCatalogSearchPage::new(&entries, Some("needle"), None, Some(1), None)
            .unwrap()
            .next_cursor
            .unwrap();
        entries.push(entry("other.no-match", "Print current time."));
        let next =
            ToolCatalogSearchPage::new(&entries, Some(" NEEDLE "), None, Some(2), Some(&cursor))
                .unwrap();
        assert!(next.next_cursor.is_none());
        for (query, role) in [("needle", Some(ToolSemanticRole::Search)), ("find", None)] {
            let stale =
                ToolCatalogSearchPage::new(&entries, Some(query), role, Some(1), Some(&cursor));
            assert!(matches!(stale, Err(ToolCatalogCursorError::Stale { .. })));
        }
        entries[0].state = ToolLifecycle::Loaded;
        assert!(matches!(
            ToolCatalogSearchPage::new(&entries, Some("needle"), None, Some(1), Some(&cursor)),
            Err(ToolCatalogCursorError::Stale { .. })
        ));
        assert!(matches!(
            ToolCatalogSearchPage::new(
                &entries,
                Some("needle"),
                None,
                Some(1),
                Some("tool-page/v1:bad")
            ),
            Err(ToolCatalogCursorError::Invalid)
        ));
        let legacy =
            ToolCatalogSearchPage::new(&entries, Some("needle"), None, Some(1), Some("zzz.needle"))
                .unwrap()
                .into_output("legacy".into(), None);
        assert_eq!(legacy.metadata["legacy_cursor"], true);
        assert_eq!(legacy.metadata["descriptors"][0]["ref"]["id"], "aaa.find");
    }
}
