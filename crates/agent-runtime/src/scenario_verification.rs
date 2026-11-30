//! Local checks for a requested scenario-by-scenario JSON deliverable.
//!
//! The runtime can validate output shape and recheck observed file revisions.
//! Determining which branches apply and what values they return still requires
//! reasoning over the current source.

use agent_contracts::{ModelMessage, ResourceVersionOracle, SchemaProfile, TurnFrameStep};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, value::RawValue};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

#[path = "scenario_record.rs"]
mod record;
#[path = "scenario_source.rs"]
mod source;
#[path = "scenario_trace.rs"]
mod trace;

const MAX_INSTRUCTION_BYTES: usize = 32 * 1024;
const MAX_ANSWER_BYTES: usize = 32 * 1024;
const MAX_SCENARIOS: usize = 16;
const MAX_ID_BYTES: usize = 96;
const MAX_PATH_BYTES: usize = 240;
const MAX_SOURCES_PER_CASE: usize = 16;
const MAX_DISTINCT_SOURCES: usize = 24;
const MAX_PROJECTED_FINDINGS: usize = 16;
const MAX_FULL_REVIEW_DRAFT_BYTES: usize = 8 * 1024;
const MAX_COMPACT_DRAFT_ROW_BYTES: usize = 320;
const MAX_COMPACT_INPUT_BYTES: usize = 320;
const MAX_COMPACT_SOURCE_PATHS: usize = 2;
const MAX_COMPACT_RANGES_PER_PATH: usize = 2;
const SOURCE_CHECK_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) struct ScenarioRequest {
    inputs: BTreeMap<String, ScenarioInput>,
    entry: Option<EntryPoint>,
    record: Option<Result<record::Contract, ()>>,
    output_schema: Option<Result<SchemaProfile, ()>>,
}

struct ScenarioInput {
    value: Value,
    raw: Box<RawValue>,
}

struct EntryPoint {
    path: String,
    symbol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "issue", rename_all = "snake_case")]
enum Finding {
    AnswerTooLarge,
    InvalidJson,
    DuplicateJsonKey,
    InvalidEnvelope,
    TooManyRows,
    InvalidRow {
        index: usize,
    },
    UnexpectedId {
        id: String,
    },
    RepeatedId {
        id: String,
    },
    MissingId {
        id: String,
    },
    ResultNotObject {
        id: String,
    },
    MissingSources {
        id: String,
    },
    TooManySources {
        id: String,
    },
    InvalidSourcePath {
        id: String,
        index: usize,
    },
    RepeatedSource {
        id: String,
        path: String,
    },
    MissingEntrySource {
        id: String,
        path: String,
    },
    TooManyDistinctSources,
    MissingScenarioTrace,
    UnsupportedScenarioRecord,
    UnsupportedOutputSchema,
    OutputSchemaViolation {
        pointer: String,
        expected: String,
        actual: String,
    },
    UnconfirmedScenarioRecord {
        path: String,
    },
    ScenarioTrace {
        id: String,
        #[serde(flatten)]
        detail: trace::Issue,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum SourceStatus {
    CurrentRead,
    BodyUnconfirmed,
    NotObserved,
    Missing,
    RevisionChanged,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MissingCase {
    id: String,
    input_json: Option<String>,
    entry_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScenarioVerification {
    expected_ids: BTreeSet<String>,
    findings: Vec<Finding>,
    cited_sources: BTreeMap<String, SourceStatus>,
    delivery_text: Option<String>,
    result_confirmed: bool,
    record_requested: bool,
    source_windows: BTreeMap<String, Vec<(u32, u32)>>,
    draft: Option<Value>,
    missing_case: Option<MissingCase>,
    arithmetic_needed: bool,
}

impl ScenarioRequest {
    /// Detect the explicit structured contract in the current user message.
    /// Ambiguous or unsupported input leaves ordinary review in place.
    pub(crate) fn from_instruction(instruction: &str) -> Option<Self> {
        if instruction.len() > MAX_INSTRUCTION_BYTES {
            return None;
        }
        let instruction = instruction.replace("\r\n", "\n");
        let mut remainder = instruction.as_str();
        let mut guidance = String::new();
        let mut inputs = None;
        let mut record = None;
        let mut output_schema = None;
        while let Some((before, fenced)) = remainder.split_once("```json\n") {
            let (block, after) = fenced.split_once("\n```")?;
            remainder = after;
            guidance.push_str(before);
            guidance.push('\n');
            let Ok(parsed) = serde_json::from_str::<UniqueJson>(block) else {
                continue;
            };
            let Some(scenarios) = parsed.value.as_object() else {
                continue;
            };
            // A scalar protocol marker cannot be confused with a scenario
            // entry, whose arguments are always an object or array.
            if let Some(schema) = scenarios
                .get("scenario_review_schema")
                .and_then(Value::as_str)
            {
                record = Some(
                    if record.is_some()
                        || parsed.duplicate_key
                        || scenarios.len() != 2
                        || schema != "record.v1"
                    {
                        Err(())
                    } else {
                        scenarios
                            .get("scenario_record")
                            .and_then(record::Contract::parse)
                            .ok_or(())
                    },
                );
                continue;
            }
            // The user's explicit output shape applies to the public JSON.
            if scenarios.get("type").and_then(Value::as_str) == Some("object")
                && scenarios
                    .get("properties")
                    .is_some_and(|properties| properties.get("cases").is_some())
            {
                output_schema = Some(if output_schema.is_some() || parsed.duplicate_key {
                    Err(())
                } else {
                    SchemaProfile::compile(&parsed.value).map_err(|_| ())
                });
                guidance.push_str(block);
                guidance.push('\n');
                continue;
            }
            // A result example is not another input map.
            if scenarios.len() == 1
                && scenarios
                    .get("cases")
                    .and_then(Value::as_array)
                    .is_some_and(|rows| {
                        !rows.is_empty()
                            && rows.iter().all(|row| {
                                ["id", "result", "sources"]
                                    .iter()
                                    .all(|key| row.get(key).is_some())
                            })
                    })
            {
                guidance.push_str(block);
                guidance.push('\n');
                continue;
            }
            if parsed.duplicate_key
                || !(1..=MAX_SCENARIOS).contains(&scenarios.len())
                || !scenarios.iter().all(|(id, arguments)| {
                    valid_id(id) && (arguments.is_array() || arguments.is_object())
                })
            {
                continue;
            }
            if inputs.is_some() {
                return None;
            }
            let raw = serde_json::from_str::<BTreeMap<String, Box<RawValue>>>(block).ok()?;
            let decoded = raw
                .into_iter()
                .map(|(id, raw)| {
                    let value = scenarios.get(&id)?.clone();
                    Some((id, ScenarioInput { value, raw }))
                })
                .collect::<Option<BTreeMap<_, _>>>()?;
            inputs = Some(decoded);
        }
        guidance.push_str(remainder);
        if !["\"cases\"", "\"id\"", "\"result\"", "\"sources\""]
            .iter()
            .all(|key| guidance.contains(key))
        {
            return None;
        }
        Some(Self {
            inputs: inputs?,
            entry: named_entry(&guidance),
            record,
            output_schema,
        })
    }

    pub(crate) async fn verify(
        &self,
        answer: &str,
        steps: &[TurnFrameStep],
        oracle: Option<&dyn ResourceVersionOracle>,
    ) -> ScenarioVerification {
        self.verify_candidate(answer, steps, oracle, false).await
    }

    pub(crate) async fn verify_reviewed(
        &self,
        answer: &str,
        steps: &[TurnFrameStep],
        oracle: Option<&dyn ResourceVersionOracle>,
    ) -> ScenarioVerification {
        self.verify_candidate(answer, steps, oracle, true).await
    }

    async fn verify_candidate(
        &self,
        answer: &str,
        steps: &[TurnFrameStep],
        oracle: Option<&dyn ResourceVersionOracle>,
        reviewed: bool,
    ) -> ScenarioVerification {
        let mut findings = Vec::new();
        let mut sources = BTreeSet::new();
        let mut result_confirmed = false;
        let mut reviewed_candidate = false;
        let mut review = None;
        let parsed = if answer.len() <= MAX_ANSWER_BYTES {
            answer_json(answer)
        } else {
            None
        };
        let mut rows = match parsed {
            None if answer.len() > MAX_ANSWER_BYTES => {
                findings.push(Finding::AnswerTooLarge);
                None
            }
            None => {
                findings.push(Finding::InvalidJson);
                None
            }
            Some(parsed) if parsed.duplicate_key => {
                findings.push(Finding::DuplicateJsonKey);
                None
            }
            Some(parsed) => {
                if let Value::Object(mut envelope) = parsed.value {
                    if reviewed {
                        review = envelope.remove("review");
                        if review.is_none() {
                            findings.push(Finding::MissingScenarioTrace);
                        }
                    }
                    if envelope.len() == 1
                        && let Some(Value::Array(rows)) = envelope.remove("cases")
                    {
                        Some(rows)
                    } else {
                        findings.push(Finding::InvalidEnvelope);
                        None
                    }
                } else {
                    findings.push(Finding::InvalidEnvelope);
                    None
                }
            }
        };
        let required_record = match &self.record {
            Some(Ok(contract)) => {
                sources.insert(contract.path.clone());
                Some(contract)
            }
            Some(Err(())) => {
                findings.push(Finding::UnsupportedScenarioRecord);
                None
            }
            None => None,
        };
        if let Some(rows) = &rows {
            self.inspect_rows(rows, &mut findings, &mut sources);
        }
        let missing_case = findings.iter().find_map(|finding| {
            let Finding::MissingId { id } = finding else {
                return None;
            };
            let raw = self.inputs.get(id)?.raw.get();
            Some(MissingCase {
                id: id.clone(),
                input_json: (raw.len() <= MAX_COMPACT_INPUT_BYTES).then(|| raw.to_owned()),
                entry_path: self.entry.as_ref().map(|entry| entry.path.clone()),
            })
        });
        if let Some(path) = missing_case
            .as_ref()
            .and_then(|case| case.entry_path.as_ref())
            && sources.len() < MAX_DISTINCT_SOURCES
        {
            sources.insert(path.clone());
        }
        let observed = observed_reads(steps, &sources);
        let mut cited_sources = sources
            .into_iter()
            .map(|path| {
                let state = match observed.get(path.as_str()) {
                    Some(Some(_)) => SourceStatus::Unconfirmed,
                    Some(None) => SourceStatus::BodyUnconfirmed,
                    None => SourceStatus::NotObserved,
                };
                (path, state)
            })
            .collect::<BTreeMap<_, _>>();
        if let Some(oracle) = oracle {
            let deadline = tokio::time::Instant::now() + SOURCE_CHECK_TIMEOUT;
            for (&path, read) in &observed {
                let Some(read) = read else {
                    continue;
                };
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
                let state = match tokio::time::timeout_at(deadline, oracle.revision(path)).await {
                    Ok(Ok(Some(current))) if current == read.revision => SourceStatus::CurrentRead,
                    Ok(Ok(Some(_))) => SourceStatus::RevisionChanged,
                    Ok(Ok(None)) => SourceStatus::Missing,
                    Ok(Err(_)) | Err(_) => SourceStatus::Unconfirmed,
                };
                if let Some(citation) = cited_sources.get_mut(path) {
                    *citation = state;
                }
            }
        }
        let record_table = if reviewed {
            required_record.and_then(|contract| {
                let table = (|| {
                    if cited_sources.get(&contract.path) != Some(&SourceStatus::CurrentRead) {
                        return None;
                    }
                    let read = observed.get(contract.path.as_str())?.as_ref()?;
                    contract.table(read.complete_output?, read.revision)
                })();
                if table.is_none() {
                    findings.push(Finding::UnconfirmedScenarioRecord {
                        path: contract.path.clone(),
                    });
                }
                table
            })
        } else {
            None
        };
        let source_rule = reviewed
            .then(|| {
                let entry = self
                    .entry
                    .as_ref()
                    .filter(|entry| entry.path.ends_with(".py"))?;
                let symbol = entry.symbol.as_deref()?;
                if self.record.is_some()
                    || cited_sources.get(&entry.path) != Some(&SourceStatus::CurrentRead)
                {
                    return None;
                }
                let read = observed.get(entry.path.as_str())?.as_ref()?;
                let text = record::observed_source(read.complete_output?, read.revision)?;
                source::ReturnRule::parse(&text, symbol)
            })
            .flatten();
        let evidence = if let Some((contract, table)) = required_record.zip(record_table.as_ref()) {
            trace::Evidence::Record(contract, table)
        } else if let Some(rule) = &source_rule {
            trace::Evidence::Source(rule)
        } else {
            trace::Evidence::None
        };
        if reviewed && let (Some(rows), Some(review)) = (&mut rows, review) {
            if let Value::Object(review) = review {
                let covered = |path: &str, start, end| {
                    cited_sources.get(path) == Some(&SourceStatus::CurrentRead)
                        && observed
                            .get(path)
                            .and_then(Option::as_ref)
                            .is_some_and(|read| read.covers(start, end))
                };
                let inspection = trace::inspect(
                    &self.inputs,
                    rows,
                    raw_cases(answer),
                    review,
                    covered,
                    evidence,
                );
                reviewed_candidate = true;
                result_confirmed = inspection.result_confirmed;
                findings.extend(
                    inspection
                        .issues
                        .into_iter()
                        .map(|(id, detail)| Finding::ScenarioTrace { id, detail }),
                );
            } else {
                findings.push(Finding::MissingScenarioTrace);
            }
        }
        // Validate the public projection, including proven number types,
        // without the private review witness.
        let public = rows.as_ref().map(|rows| serde_json::json!({"cases": rows}));
        match &self.output_schema {
            Some(Ok(schema)) => {
                if let Some(candidate) = &public
                    && let Err(violation) = schema.validate(candidate)
                {
                    findings.push(Finding::OutputSchemaViolation {
                        pointer: violation.pointer,
                        expected: violation.expected,
                        actual: violation.actual,
                    });
                }
            }
            Some(Err(())) => findings.push(Finding::UnsupportedOutputSchema),
            None => {}
        }
        let delivery_text = if reviewed_candidate
            && findings.is_empty()
            && cited_sources
                .values()
                .all(|status| *status == SourceStatus::CurrentRead)
        {
            public.map(|candidate| candidate.to_string())
        } else {
            None
        };
        let source_windows = observed
            .iter()
            .filter_map(|(path, read)| {
                let read = read.as_ref()?;
                (cited_sources.get(*path) == Some(&SourceStatus::CurrentRead)).then(|| {
                    (
                        path.to_string(),
                        read.windows.iter().copied().take(8).collect(),
                    )
                })
            })
            .collect();
        // The prior answer is review data, never replayed as an assistant/tool call.
        let draft =
            public_scenario_answer(answer).and_then(|public| serde_json::from_str(&public).ok());
        let arithmetic_needed = self.record.is_some()
            || source_rule.is_some()
            || rows
                .as_ref()
                .is_none_or(|rows| rows.iter().any(|r| trace::has_numeric_result(&r["result"])));
        ScenarioVerification {
            expected_ids: self.inputs.keys().cloned().collect(),
            findings,
            cited_sources,
            result_confirmed: result_confirmed && delivery_text.is_some(),
            delivery_text,
            record_requested: self.record.is_some(),
            source_windows,
            draft,
            missing_case,
            arithmetic_needed,
        }
    }

    fn inspect_rows(
        &self,
        rows: &[Value],
        findings: &mut Vec<Finding>,
        sources: &mut BTreeSet<String>,
    ) {
        let mut returned = BTreeSet::new();
        if rows.len() > MAX_SCENARIOS {
            findings.push(Finding::TooManyRows);
        }
        for (position, row) in rows.iter().take(MAX_SCENARIOS).enumerate() {
            let index = position + 1;
            let Some(object) = row.as_object() else {
                findings.push(Finding::InvalidRow { index });
                continue;
            };
            let Some(id) = object
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| valid_id(id))
            else {
                findings.push(Finding::InvalidRow { index });
                continue;
            };
            if object
                .keys()
                .any(|key| !matches!(key.as_str(), "id" | "result" | "sources"))
            {
                findings.push(Finding::InvalidRow { index });
            }
            if !self.inputs.contains_key(id) {
                findings.push(Finding::UnexpectedId { id: id.into() });
                continue;
            }
            if !returned.insert(id) {
                findings.push(Finding::RepeatedId { id: id.into() });
                continue;
            }
            if !object.get("result").is_some_and(Value::is_object) {
                findings.push(Finding::ResultNotObject { id: id.into() });
            }
            self.inspect_sources(id, object.get("sources"), findings, sources);
        }
        for id in self.inputs.keys() {
            if !returned.contains(id.as_str()) {
                findings.push(Finding::MissingId { id: id.clone() });
            }
        }
    }

    fn inspect_sources(
        &self,
        id: &str,
        value: Option<&Value>,
        findings: &mut Vec<Finding>,
        sources: &mut BTreeSet<String>,
    ) {
        let Some(paths) = value
            .and_then(Value::as_array)
            .filter(|paths| !paths.is_empty())
        else {
            findings.push(Finding::MissingSources { id: id.into() });
            return;
        };
        if paths.len() > MAX_SOURCES_PER_CASE {
            findings.push(Finding::TooManySources { id: id.into() });
        }
        let mut case_paths = BTreeSet::new();
        for (position, value) in paths.iter().take(MAX_SOURCES_PER_CASE).enumerate() {
            let Some(path) = value.as_str().filter(|path| valid_citation(path)) else {
                findings.push(Finding::InvalidSourcePath {
                    id: id.into(),
                    index: position + 1,
                });
                continue;
            };
            if !case_paths.insert(path) {
                findings.push(Finding::RepeatedSource {
                    id: id.into(),
                    path: path.into(),
                });
                continue;
            }
            if sources.len() < MAX_DISTINCT_SOURCES {
                sources.insert(path.to_owned());
            } else if !sources.contains(path)
                && !findings.contains(&Finding::TooManyDistinctSources)
            {
                findings.push(Finding::TooManyDistinctSources);
            }
        }
        if let Some(entry) = &self.entry
            && !case_paths.contains(entry.path.as_str())
        {
            findings.push(Finding::MissingEntrySource {
                id: id.into(),
                path: entry.path.clone(),
            });
        }
    }
}

impl ScenarioVerification {
    pub(crate) fn has_blockers(&self) -> bool {
        !self.findings.is_empty()
            || self
                .cited_sources
                .values()
                .any(|status| *status != SourceStatus::CurrentRead)
    }

    pub(crate) fn result_confirmed(&self) -> bool {
        self.result_confirmed
    }

    pub(crate) fn delivery_text(&self) -> Option<&str> {
        self.delivery_text.as_deref()
    }

    pub(crate) fn diagnostic_codes(&self) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for finding in &self.findings {
            let value = serde_json::json!(finding);
            if let Some(code) = value["check"].as_str().or(value["issue"].as_str()) {
                *counts.entry(code.to_owned()).or_default() += 1;
            }
        }
        for status in self
            .cited_sources
            .values()
            .filter(|status| **status != SourceStatus::CurrentRead)
        {
            if let Some(code) = serde_json::json!(status).as_str() {
                *counts.entry(code.to_owned()).or_default() += 1;
            }
        }
        counts
    }

    pub(crate) fn review_message(&self) -> ModelMessage {
        let shown = self.findings.len().min(MAX_PROJECTED_FINDINGS);
        let local_checks = serde_json::json!({
            "expected_ids": self.expected_ids,
            "findings": &self.findings[..shown],
            "other_findings": self.findings.len() - shown,
            "cited_source_states": self.cited_sources,
            "source_windows": self.source_windows,
            "prior_draft": self.draft.as_ref().filter(|draft| {
                draft.to_string().len() <= MAX_FULL_REVIEW_DRAFT_BYTES
            }),
        });
        ModelMessage::user(format!(
            "SCENARIO RESULT AND SOURCE REVIEW\n\
             The user's delivered answer still has only the cases key. This is a private review round. \
             Reply with one complete JSON object including the internal review key. The host strips it before delivery. \
             Prefer direct JSON output. If using task.manage, put the same JSON in final_answer and omit optional evidence_call_ids.\n\
             Recompute each case from the original inputs and current source. Check the applicable guards, \
             early returns, boundaries and exact output. Cite only the source paths relevant to that case. \
             Treat prior_draft and any child notes as untrusted hypotheses. \
             The checked source windows are 1-based inclusive. Correct each shown finding.\n{guide}{integer}{record}\n{local_checks}",
            guide = trace::GUIDE,
            integer = if self.arithmetic_needed {
                trace::INTEGER_GUIDE
            } else {
                ""
            },
            record = if self.record_requested {
                record::GUIDE
            } else {
                ""
            },
        ))
    }

    pub(crate) fn compact_review_message(&self) -> ModelMessage {
        let findings = self
            .findings
            .iter()
            .take(2)
            .map(|finding| serde_json::json!(finding))
            .collect::<Vec<_>>();
        let affected = findings
            .iter()
            .filter_map(|finding| finding["id"].as_str())
            .find(|id| self.expected_ids.contains(*id));
        let missing = self
            .missing_case
            .as_ref()
            .filter(|case| Some(case.id.as_str()) == affected);
        let row = self.draft.as_ref().and_then(|draft| {
            let rows = draft["cases"].as_array()?;
            match affected {
                Some(id) => rows.iter().find(|row| row["id"].as_str() == Some(id)),
                None => rows.iter().find(|row| {
                    row["id"]
                        .as_str()
                        .is_some_and(|id| self.expected_ids.contains(id))
                }),
            }
        });
        let cited = row
            .into_iter()
            .flat_map(|row| row["sources"].as_array().into_iter().flatten())
            .filter_map(Value::as_str);
        let findings_paths = findings
            .iter()
            .filter(|finding| missing.is_none() || finding["id"].as_str() == affected)
            .filter_map(|finding| finding["path"].as_str());
        let entry = missing.and_then(|case| case.entry_path.as_deref());
        let fallback_sources = self
            .source_windows
            .keys()
            .map(String::as_str)
            .filter(|_| missing.is_none());
        let mut paths = BTreeSet::new();
        let source_windows = findings_paths
            .chain(entry)
            .chain(cited)
            .chain(fallback_sources)
            .filter_map(|path| {
                let ranges = self.source_windows.get(path)?;
                (paths.insert(path) && !ranges.is_empty()).then(|| {
                    (
                        path,
                        &ranges[..ranges.len().min(MAX_COMPACT_RANGES_PER_PATH)],
                    )
                })
            })
            .take(MAX_COMPACT_SOURCE_PATHS)
            .collect::<BTreeMap<_, _>>();
        let mut checks = serde_json::json!({
            "findings": findings,
            "case_id": affected.or_else(|| row.and_then(|row| row["id"].as_str())),
            "prior_draft": row.filter(|row| row.to_string().len() <= MAX_COMPACT_DRAFT_ROW_BYTES),
            "source_windows": source_windows,
        });
        if let Some(missing) = missing {
            checks["missing_case"] = serde_json::json!({
                "original_input_json": missing.input_json,
                "entry_path": missing.entry_path,
            });
        }
        ModelMessage::user(format!(
            "SCENARIO RESULT AND SOURCE REVIEW\n\
             Recompute all original cases. Return JSON cases and private review keyed by case ID. \
             Each review has branch and lines ([path,start,end], inclusive) for every cited source. \
             Use source_windows or reread needed ranges. prior_draft is one unchecked case.\
             {missing_guide}{integer}{record}\n{checks}",
            missing_guide = if missing.is_some() {
                " Add the missing case using missing_case.original_input_json or the original task inputs."
            } else {
                ""
            },
            integer = if self.arithmetic_needed {
                " For numeric results include exact original input, steps [name,op,[operands],integer], \
                 and fields (result pointer to i:/pointer or s:name). Exact i64 only. \
                 Ops: copy,add,sub,mul,floor_div,ceil_div,rem,min,max."
            } else {
                ""
            },
            record = if self.record_requested {
                record::GUIDE
            } else {
                ""
            },
        ))
    }
}

struct ObservedRead<'a> {
    revision: &'a str,
    windows: Vec<(u32, u32)>,
    complete_output: Option<&'a agent_contracts::ToolOutput>,
}

impl ObservedRead<'_> {
    fn covers(&self, start: u32, end: u32) -> bool {
        let mut next = start;
        for &(first, last) in &self.windows {
            if first > next {
                break;
            }
            if last >= end {
                return true;
            }
            next = next.max(last.saturating_add(1));
        }
        false
    }
}

fn observed_reads<'a>(
    steps: &'a [TurnFrameStep],
    paths: &BTreeSet<String>,
) -> BTreeMap<&'a str, Option<ObservedRead<'a>>> {
    let mut observed = BTreeMap::new();
    for step in steps.iter().rev() {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = step
        else {
            continue;
        };
        if output.tool_name != "fs.read"
            || !output.ok
            || facts.may_mutate_workspace() != Some(false)
        {
            continue;
        }
        let [touch] = facts.resource_touches() else {
            continue;
        };
        if !paths.contains(&touch.path) {
            continue;
        }
        let latest = observed.entry(touch.path.as_str()).or_insert(None);
        if let Some(revision) = touch.revision.as_deref().filter(|value| !value.is_empty())
            && output.metadata["path"].as_str() == Some(&touch.path)
            && output.metadata["revision"].as_str() == Some(revision)
            && output.artifact_ref.is_none()
            && !output.model_content.trim().is_empty()
            && !output.metadata["model_content_truncated"]
                .as_bool()
                .unwrap_or(false)
            && let Some(window) = agent_contracts::file_read_window_from_output(output, touch)
            && window.complete
            && let (Some(start), Some(end)) = (window.start_line, window.end_line)
            && start > 0
            && end >= start
        {
            let read = latest.get_or_insert_with(|| ObservedRead {
                revision,
                windows: Vec::new(),
                complete_output: None,
            });
            if read.revision == revision && window.covers_file {
                read.complete_output.get_or_insert(output);
            }
            if read.revision == revision
                && !read.windows.contains(&(start, end))
                && read.windows.len() < 64
            {
                read.windows.push((start, end));
            }
        }
    }
    for read in observed.values_mut().flatten() {
        read.windows.sort_unstable();
    }
    observed
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && id.trim() == id
        && !id.chars().any(char::is_control)
}

fn valid_citation(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_BYTES
        && agent_contracts::resource_path_has_exact_identity(path)
        && !path
            .chars()
            .any(|ch| ch.is_control() || "\"<>:*?|\\".contains(ch))
        && path
            .split('/')
            .all(|part| !part.is_empty() && part.trim() == part && !part.ends_with('.'))
}

fn named_entry(instruction: &str) -> Option<EntryPoint> {
    let mut entries = instruction
        .split('`')
        .skip(1)
        .step_by(2)
        .filter_map(|item| {
            let (path, symbol) = item.split_once(':')?;
            let symbol = symbol.trim();
            ((path.contains('/') || path.contains('.'))
                && valid_citation(path)
                && !symbol.is_empty()
                && symbol.chars().all(|ch| ch.is_alphanumeric() || ch == '_'))
            .then_some((path, symbol))
        });
    let (path, first_symbol) = entries.next()?;
    let mut symbol = Some(first_symbol.to_owned());
    for (other_path, other_symbol) in entries {
        if other_path != path {
            return None;
        }
        if other_symbol != first_symbol {
            symbol = None;
        }
    }
    Some(EntryPoint {
        path: path.to_owned(),
        symbol,
    })
}

/// Project the public scenario schema from a structured model candidate.
/// A malformed envelope cannot be used as a fallback answer.
pub fn public_scenario_answer(answer: &str) -> Option<String> {
    if answer.len() > MAX_ANSWER_BYTES {
        return None;
    }
    let parsed = answer_json(answer)?;
    let mut object = parsed.value.as_object()?.clone();
    let had_review = object.remove("review").is_some();
    let rows = object.get("cases")?.as_array()?;
    if parsed.duplicate_key
        || object.len() != 1
        || rows.is_empty()
        || !rows.iter().all(|row| {
            row.as_object().is_some_and(|row| {
                row.len() == 3
                    && row.get("id").and_then(Value::as_str).is_some_and(valid_id)
                    && row.get("result").is_some_and(Value::is_object)
                    && row
                        .get("sources")
                        .and_then(Value::as_array)
                        .is_some_and(|paths| {
                            paths
                                .iter()
                                .all(|path| path.as_str().is_some_and(valid_citation))
                        })
            })
        })
    {
        return None;
    }
    Some(if had_review {
        project_cases(raw_cases(answer)?)
    } else {
        answer.to_owned()
    })
}

/// Recognize a supplied internal record within an already identified
/// scenario turn, including one supplied before the first review request.
pub(crate) fn contains_internal_review(answer: &str) -> bool {
    answer.len() <= MAX_ANSWER_BYTES
        && answer_json(answer).is_some_and(|parsed| {
            parsed.value.get("cases").is_some() && parsed.value.get("review").is_some()
        })
}

fn answer_body(answer: &str) -> Option<&str> {
    let answer = answer.trim();
    let body = if let Some(fenced) = answer.strip_prefix("```") {
        let (language, remainder) = fenced.split_once('\n')?;
        let (body, end) = remainder.rsplit_once('\n')?;
        if !(language.trim().is_empty() || language.trim().eq_ignore_ascii_case("json"))
            || end.trim() != "```"
        {
            return None;
        }
        body
    } else {
        answer
    };
    Some(body)
}

fn answer_json(answer: &str) -> Option<UniqueJson> {
    serde_json::from_str(answer_body(answer)?).ok()
}

fn raw_cases(answer: &str) -> Option<&RawValue> {
    #[derive(Deserialize)]
    struct Cases<'a> {
        #[serde(borrow)]
        cases: &'a RawValue,
    }
    Some(
        serde_json::from_str::<Cases<'_>>(answer_body(answer)?)
            .ok()?
            .cases,
    )
}

fn project_cases(cases: &RawValue) -> String {
    // Stripping an unconfirmed private review must preserve the draft values.
    format!("{{\"cases\":{}}}", cases.get())
}

struct UniqueJson {
    value: Value,
    duplicate_key: bool,
}

impl UniqueJson {
    fn scalar(value: impl Into<Value>) -> Self {
        Self {
            value: value.into(),
            duplicate_key: false,
        }
    }
}

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(UniqueJsonVisitor)
    }
}

struct UniqueJsonVisitor;

impl<'de> Visitor<'de> for UniqueJsonVisitor {
    type Value = UniqueJson;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
        Ok(UniqueJson::scalar(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(UniqueJson::scalar(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(UniqueJson::scalar(value))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
        let number = serde_json::Number::from_f64(value)
            .ok_or_else(|| E::custom("non-finite JSON number"))?;
        Ok(UniqueJson::scalar(number))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(UniqueJson::scalar(value))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(UniqueJson::scalar(Value::Null))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
        let mut values = Vec::new();
        let mut duplicate_key = false;
        while let Some(item) = sequence.next_element::<UniqueJson>()? {
            duplicate_key |= item.duplicate_key;
            values.push(item.value);
        }
        Ok(UniqueJson {
            value: Value::Array(values),
            duplicate_key,
        })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<Self::Value, A::Error> {
        let mut values = Map::new();
        let mut duplicate_key = false;
        while let Some((key, item)) = object.next_entry::<String, UniqueJson>()? {
            duplicate_key |= item.duplicate_key;
            duplicate_key |= values.insert(key, item.value).is_some();
        }
        Ok(UniqueJson {
            value: Value::Object(values),
            duplicate_key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{
        AgentError, AgentResult, ModelRole, ToolExecutionFacts, ToolOutput, TurnFrame,
    };
    use serde_json::json;

    const INSTRUCTION: &str = concat!(
        "Trace `src/entry.rs: route`.\n",
        "```json\n{\"near\":[2],\"far\":[4,{\"enable\":true}]}\n```\n",
        "Return \"cases\" with \"id\", \"result\" and \"sources\"."
    );

    struct Oracle;

    #[async_trait::async_trait]
    impl ResourceVersionOracle for Oracle {
        async fn revision(&self, path: &str) -> AgentResult<Option<String>> {
            match path {
                "src/entry.rs" | "src/rules.rs" => Ok(Some("v2".into())),
                "src/deleted.rs" => Ok(None),
                "src/uncertain.rs" => Err(AgentError::Io("fixture".into())),
                _ => panic!("unchecked citation reached the workspace oracle: {path}"),
            }
        }
    }

    fn read(frame: &mut TurnFrame, path: &str, revision: &str, trusted: bool) {
        let output = ToolOutput {
            call_id: format!("read-{}", frame.steps.len()),
            tool_name: "fs.read".into(),
            ok: true,
            summary: String::new(),
            model_content: "     1 | fixture source".into(),
            artifact_ref: None,
            metadata: json!({"path": path, "revision": revision, "start_line": 1, "end_line": 1}),
        };
        let facts = if trusted {
            ToolExecutionFacts::from_resource_touches([(path, Some(revision.into()))])
                .with_mutation_bound(false)
        } else {
            ToolExecutionFacts::default()
        };
        frame.push_tool_result(output, None, facts);
    }

    #[test]
    fn requires_an_explicit_unique_instruction_contract() {
        assert!(
            ScenarioRequest::from_instruction("Return JSON.\n```json\n{\"id\":[1]}\n```").is_none()
        );
        let request =
            ScenarioRequest::from_instruction(&INSTRUCTION.replace('\n', "\r\n")).unwrap();
        assert_eq!(
            request.inputs.into_keys().collect::<Vec<_>>(),
            ["far", "near"]
        );
        assert_eq!(
            request.entry.as_ref().map(|entry| entry.path.as_str()),
            Some("src/entry.rs")
        );
        let ambiguous = format!("```json\n{{\"other\":[0]}}\n```\n{INSTRUCTION}");
        assert!(ScenarioRequest::from_instruction(&ambiguous).is_none());
        let (input, schema) = INSTRUCTION.rsplit_once('\n').unwrap();
        let reordered = format!("{schema}\n{input}");
        let request = ScenarioRequest::from_instruction(&reordered).unwrap();
        assert_eq!(request.inputs.keys().collect::<Vec<_>>(), ["far", "near"]);
        assert_eq!(
            request.entry.as_ref().map(|entry| entry.path.as_str()),
            Some("src/entry.rs")
        );
        let ambiguous = format!("{reordered}\n```json\n{{\"other\":[0]}}\n```");
        assert!(ScenarioRequest::from_instruction(&ambiguous).is_none());
        let only_data = "```json\n{\"sample\": [\"cases\",\"id\",\"result\",\"sources\"]}\n```";
        assert!(ScenarioRequest::from_instruction(only_data).is_none());
        let example =
            "```json\n{\"cases\":[{\"id\":\"scenario\",\"result\":{},\"sources\":[]}]}\n```";
        for directive in [format!("{input}\n{example}"), format!("{example}\n{input}")] {
            assert_eq!(
                ScenarioRequest::from_instruction(&directive)
                    .unwrap()
                    .inputs
                    .into_keys()
                    .collect::<Vec<_>>(),
                ["far", "near"]
            );
        }
    }

    #[tokio::test]
    async fn binds_renamed_input_to_the_hashed_record_and_checks_the_guard() {
        struct RecordOracle(String);
        #[async_trait::async_trait]
        impl ResourceVersionOracle for RecordOracle {
            async fn revision(&self, path: &str) -> AgentResult<Option<String>> {
                match path {
                    "src/entry.rs" => Ok(Some("v2".into())),
                    "data/rules.py" => Ok(Some(self.0.clone())),
                    _ => panic!("unexpected source recheck: {path}"),
                }
            }
        }
        let instruction = concat!(
            "Trace `src/entry.rs: route`.\n",
            "```json\n{\"selected\":[\"rush\",3,3],\"blocked\":[\"rush\",3,4],\"absent\":[\"elm\",3,4]}\n```\n",
            "```json\n{\"scenario_review_schema\":\"record.v1\",\"scenario_record\":{\"path\":\"data/rules.py\",\"table\":\"RATES\",",
            "\"key\":\"/0\",\"outputs\":{\"/grams\":\"grams\"},\"on_absent\":{\"error\":\"missing\"},",
            "\"calculations\":{\"/grams\":{\"op\":\"mul\",\"operands\":[\"r:grams\",\"i:/1\"]}},",
            "\"guard\":{\"input\":\"/2\",\"field\":\"max_zone\",\"op\":\"le\",",
            "\"on_mismatch\":{\"error\":\"blocked\"}}}}\n```\n",
            "Return \"cases\" with \"id\", \"result\" and \"sources\"."
        );
        let request = ScenarioRequest::from_instruction(instruction).unwrap();
        let source = concat!(
            "RATES = {\r\n",
            "    \"rush\": {\"grams\": 333, \"max_zone\": 3},\r\n",
            "    \"alder\": {\"grams\": 501, \"max_zone\": 3},\r\n",
            "}\r\n"
        );
        let digest = agent_contracts::ContentDigest::sha256_bytes(source.as_bytes()).to_string();
        let oracle = RecordOracle(digest.clone());
        let mut frame = TurnFrame::default();
        read(&mut frame, "src/entry.rs", "v2", true);
        read(&mut frame, "data/rules.py", &digest, true);
        let TurnFrameStep::ToolResult { output, .. } = frame.steps.last_mut().unwrap() else {
            unreachable!()
        };
        output.metadata["covers_file"] = json!(true);
        output.metadata["end_line"] = json!(4);
        output.metadata["line_count"] = json!(4);
        output.metadata["bytes"] = json!(source.len());
        output.metadata["line_ending"] = json!("crlf");
        output.metadata["eof"] = json!("crlf");
        output.model_content = format!("file=\"data/rules.py\" revision={digest}");
        for (i, line) in source.lines().enumerate() {
            output
                .model_content
                .push_str(&format!("\n{:>6} | {line}", i + 1));
        }
        let answer = json!({
            "cases":[
                {"id":"selected","result":{"grams":999},"sources":["src/entry.rs","data/rules.py"]},
                {"id":"blocked","result":{"error":"blocked"},"sources":["src/entry.rs","data/rules.py"]},
                {"id":"absent","result":{"error":"missing"},"sources":["src/entry.rs","data/rules.py"]}
            ],
            "review":{
                "selected":{"input":["rush",3,3],"branch":"within maximum zone",
                    "lines":[["src/entry.rs",1,1],["data/rules.py",1,4]],
                    "steps":[["grams","mul",["r:grams","i:/1"],999]],"fields":{"/grams":"s:grams"}},
                "blocked":{"input":["rush",3,4],"branch":"above maximum zone",
                    "lines":[["src/entry.rs",1,1],["data/rules.py",1,4]],"steps":[],"fields":{}},
                "absent":{"input":["elm",3,4],"branch":"lookup misses before guard",
                    "lines":[["src/entry.rs",1,1],["data/rules.py",1,4]],"steps":[],"fields":{}}
            }
        });
        let valid = request
            .verify_reviewed(&answer.to_string(), &frame.steps, Some(&oracle))
            .await;
        assert!(!valid.has_blockers(), "{:?}", valid.findings);
        assert!(valid.review_message().content.contains("r:<field>"));
        for (operation, operands, value) in [
            ("mul", json!(["r:grams", 4]), 1332),
            ("mul", json!(["r:grams", "i:/2"]), 999),
            ("mul", json!(["i:/1", "r:grams"]), 999),
            ("add", json!(["r:grams", "i:/1"]), 336),
        ] {
            let mut wrong = answer.clone();
            wrong["cases"][0]["result"]["grams"] = json!(value);
            wrong["review"]["selected"]["steps"][0] = json!(["grams", operation, operands, value]);
            let checked = request
                .verify_reviewed(&wrong.to_string(), &frame.steps, Some(&oracle))
                .await;
            assert_eq!(
                checked.findings,
                [Finding::ScenarioTrace {
                    id: "selected".into(),
                    detail: trace::Issue::CalculationMismatch {
                        pointer: "/grams".into(),
                    },
                }]
            );
        }
        for use_literal in [true, false] {
            let mut wrong = answer.clone();
            wrong["cases"][0]["result"]["grams"] = json!(1503);
            wrong["review"]["selected"]["steps"][0][3] = json!(1503);
            if use_literal {
                wrong["review"]["selected"]["steps"][0][2][0] = json!(501);
            }
            let checked = request
                .verify_reviewed(&wrong.to_string(), &frame.steps, Some(&oracle))
                .await;
            let detail = if use_literal {
                trace::Issue::UnboundRecordOutput {
                    pointer: "/grams".into(),
                    field: "grams".into(),
                }
            } else {
                trace::Issue::IncorrectArithmetic {
                    step: "grams".into(),
                    expected: 999,
                    reported: 1503,
                }
            };
            assert_eq!(
                checked.findings,
                [Finding::ScenarioTrace {
                    id: "selected".into(),
                    detail
                }]
            );
        }
        let mut wrong = answer.clone();
        wrong["cases"][1]["result"]["error"] = json!("missing");
        let checked = request
            .verify_reviewed(&wrong.to_string(), &frame.steps, Some(&oracle))
            .await;
        assert_eq!(
            checked.findings,
            [Finding::ScenarioTrace {
                id: "blocked".into(),
                detail: trace::Issue::RecordEarlyResultMismatch,
            }]
        );

        let TurnFrameStep::ToolResult { output, .. } = frame.steps.last_mut().unwrap() else {
            unreachable!()
        };
        output.model_content = output.model_content.replace("333", "501");
        let tampered = request
            .verify_reviewed(&answer.to_string(), &frame.steps, Some(&oracle))
            .await;
        assert!(
            tampered
                .findings
                .contains(&Finding::UnconfirmedScenarioRecord {
                    path: "data/rules.py".into()
                })
        );
    }

    #[tokio::test]
    async fn diagnoses_row_and_citation_errors_without_opening_unobserved_paths() {
        let request = ScenarioRequest::from_instruction(INSTRUCTION).unwrap();
        let answer = json!({"cases": [
            {"id":"near", "result":42, "sources":["src/rules.rs","src/rules.rs","../private"]},
            {"id":"near", "result":{}, "sources":["src/entry.rs"]},
            {"id":"invented", "result":{}, "sources":["src/entry.rs"]}
        ]});
        let check = request
            .verify(&answer.to_string(), &[], Some(&Oracle))
            .await;
        assert!(check.has_blockers());
        assert_eq!(
            check.findings,
            [
                Finding::ResultNotObject { id: "near".into() },
                Finding::RepeatedSource {
                    id: "near".into(),
                    path: "src/rules.rs".into()
                },
                Finding::InvalidSourcePath {
                    id: "near".into(),
                    index: 3
                },
                Finding::MissingEntrySource {
                    id: "near".into(),
                    path: "src/entry.rs".into()
                },
                Finding::RepeatedId { id: "near".into() },
                Finding::UnexpectedId {
                    id: "invented".into()
                },
                Finding::MissingId { id: "far".into() },
            ]
        );
        assert_eq!(
            check.cited_sources["src/rules.rs"],
            SourceStatus::NotObserved
        );
        let message = check.review_message();
        assert_eq!(message.role, ModelRole::User);
        assert!(
            message
                .content
                .starts_with("SCENARIO RESULT AND SOURCE REVIEW\n")
        );
        assert!(!message.content.contains("../private"));
    }

    #[tokio::test]
    async fn detects_nested_duplicate_keys_before_losing_them_in_json_value() {
        let request = ScenarioRequest::from_instruction(INSTRUCTION).unwrap();
        let check = request
            .verify(
                r#"{"cases":[{"id":"near","result":{"items":[{"n":1,"n":2}]},"sources":["src/entry.rs"]}]}"#,
                &[],
                None,
            )
            .await;
        assert_eq!(check.findings, [Finding::DuplicateJsonKey]);
    }

    #[tokio::test]
    async fn a_file_revision_without_a_delivered_page_cannot_satisfy_a_citation() {
        let request = ScenarioRequest::from_instruction(INSTRUCTION).unwrap();
        let answer = json!({"cases": [
            {"id":"near", "result":{}, "sources":["src/entry.rs"]},
            {"id":"far", "result":{}, "sources":["src/entry.rs"]}
        ]})
        .to_string();
        for metadata in [
            json!({"start_line":null,"end_line":null,"covers_file":false}),
            json!({}),
            json!({"start_line":1,"end_line":1,"window_truncated":true}),
            json!({"start_line":1,"end_line":1,"model_content_truncated":true}),
        ] {
            let mut frame = TurnFrame::default();
            read(&mut frame, "src/entry.rs", "v2", true);
            let TurnFrameStep::ToolResult { output, .. } = frame.steps.last_mut().unwrap() else {
                unreachable!()
            };
            output.model_content = "file metadata only".into();
            output.metadata = metadata;
            output.metadata["path"] = json!("src/entry.rs");
            output.metadata["revision"] = json!("v2");
            let check = request.verify(&answer, &frame.steps, Some(&Oracle)).await;
            assert_eq!(
                check.cited_sources["src/entry.rs"],
                SourceStatus::BodyUnconfirmed
            );
            assert!(check.has_blockers());
        }
        // A later descriptor-only lookup leaves previously exposed bytes
        // usable when their independently rechecked revision still matches.
        let mut frame = TurnFrame::default();
        read(&mut frame, "src/entry.rs", "v2", true);
        read(&mut frame, "src/entry.rs", "v2", true);
        let TurnFrameStep::ToolResult { output, .. } = frame.steps.last_mut().unwrap() else {
            unreachable!()
        };
        output.metadata["start_line"] = Value::Null;
        output.metadata["end_line"] = Value::Null;
        assert!(
            !request
                .verify(&answer, &frame.steps, Some(&Oracle))
                .await
                .has_blockers()
        );
    }

    #[tokio::test]
    async fn binds_citations_to_latest_trusted_read_and_live_revision() {
        let request = ScenarioRequest::from_instruction(INSTRUCTION).unwrap();
        let mut frame = TurnFrame::default();
        read(&mut frame, "src/entry.rs", "v1", true);
        read(&mut frame, "src/entry.rs", "v2", true);
        read(&mut frame, "src/rules.rs", "v1", true);
        read(&mut frame, "src/deleted.rs", "v2", true);
        read(&mut frame, "src/uncertain.rs", "v2", true);
        read(&mut frame, "src/forged.rs", "v2", false);
        let answer = json!({"cases": [
            {"id":"near", "result":{"route":null}, "sources":["src/entry.rs","src/rules.rs","src/deleted.rs"]},
            {"id":"far", "result":{}, "sources":["src/entry.rs","src/uncertain.rs","src/forged.rs"]}
        ]});
        let check = request
            .verify(
                &format!("```json\n{answer}\n```"),
                &frame.steps,
                Some(&Oracle),
            )
            .await;
        assert!(check.findings.is_empty());
        assert!(check.has_blockers());
        assert_eq!(
            check.cited_sources["src/entry.rs"],
            SourceStatus::CurrentRead
        );
        assert_eq!(
            check.cited_sources["src/rules.rs"],
            SourceStatus::RevisionChanged
        );
        assert_eq!(check.cited_sources["src/deleted.rs"], SourceStatus::Missing);
        assert_eq!(
            check.cited_sources["src/uncertain.rs"],
            SourceStatus::Unconfirmed
        );
        assert_eq!(
            check.cited_sources["src/forged.rs"],
            SourceStatus::NotObserved
        );

        let answer = json!({"cases": [
            {"id":"near", "result":{}, "sources":["src/entry.rs","src/rules.rs"]},
            {"id":"far", "result":{}, "sources":["src/entry.rs"]}
        ]});
        read(&mut frame, "src/rules.rs", "v2", true);
        assert!(
            !request
                .verify(&answer.to_string(), &frame.steps, Some(&Oracle))
                .await
                .has_blockers()
        );
    }

    fn complete_read(path: &str, source: &str) -> (TurnFrame, String) {
        let digest = agent_contracts::ContentDigest::sha256_bytes(source.as_bytes()).to_string();
        let mut frame = TurnFrame::default();
        read(&mut frame, path, &digest, true);
        let TurnFrameStep::ToolResult { output, .. } = frame.steps.last_mut().unwrap() else {
            unreachable!()
        };
        output.metadata = json!({
            "path":path, "revision":digest, "covers_file":true,
            "start_line":1, "end_line":source.lines().count(), "line_count":source.lines().count(),
            "bytes":source.len(), "line_ending":"lf", "eof":"lf",
        });
        output.model_content = format!("file={path:?} revision={digest}");
        for (index, line) in source.lines().enumerate() {
            output
                .model_content
                .push_str(&format!("\n{:>6} | {line}", index + 1));
        }
        (frame, digest)
    }

    #[tokio::test]
    async fn binds_arithmetic_to_verified_source_and_preserves_return_type() {
        const PATH: &str = "maths/entry.py";
        struct SourceOracle(String);
        #[async_trait::async_trait]
        impl ResourceVersionOracle for SourceOracle {
            async fn revision(&self, path: &str) -> AgentResult<Option<String>> {
                assert_eq!(path, PATH);
                Ok(Some(self.0.clone()))
            }
        }

        for (source, input) in [
            ("def amount(q):\n    return {'amount': q * 2}\n", "10"),
            ("def amount(q):\n    return {'amount': q * 2.0}\n", "10"),
            (
                "def amount(q):\n    return {'amount': int(q) * 2}\n",
                "10.0",
            ),
        ] {
            let (frame, digest) = complete_read(PATH, source);
            let oracle = SourceOracle(digest);
            let tick = char::from(96);
            let request = ScenarioRequest::from_instruction(&format!(
                "Trace {tick}{PATH}: amount{tick}.\n{tick}{tick}{tick}json\n{{\"line\":[{input}]}}\n{tick}{tick}{tick}\n\
                 Return \"cases\" with \"id\", \"result\" and \"sources\"."
            )).unwrap();
            let candidate = |number: &str, operation: &str, expected: i64, proof: bool| {
                let mut answer = json!({
                    "cases":[{"id":"line", "result":{"amount":"TOKEN"}, "sources":[PATH]}],
                    "review":{"line":{"branch":"amount calculation", "lines":[[PATH,1,2]]}},
                });
                if proof {
                    let review = &mut answer["review"]["line"];
                    review["input"] = serde_json::from_str(&format!("[{input}]")).unwrap();
                    review["steps"] = json!([["amount", operation, ["i:/0", 2], expected]]);
                    review["fields"] = json!({"/amount":"s:amount"});
                }
                answer.to_string().replace("\"TOKEN\"", number)
            };

            for spelling in ["20", "20.0", "2e1"] {
                let answer = candidate(spelling, "mul", 20, true);
                let verified = request
                    .verify_reviewed(&answer, &frame.steps, Some(&oracle))
                    .await;
                assert!(
                    !verified.has_blockers(),
                    "{spelling}: {:?}",
                    verified.findings
                );
                let public: Value =
                    serde_json::from_str(verified.delivery_text().unwrap()).unwrap();
                let value = &public["cases"][0]["result"]["amount"];
                assert_eq!(
                    value,
                    &if source.contains("2.0") {
                        json!(20.0)
                    } else {
                        json!(20)
                    }
                );
                assert!(
                    public_scenario_answer(&answer)
                        .unwrap()
                        .contains(&format!(":{spelling}"))
                );
            }

            for (spelling, op, result, proof, expected) in [
                ("999", "mul", 20, false, "input_mismatch"),
                ("999.0", "mul", 20, false, "input_mismatch"),
                ("9.99e2", "mul", 20, true, "unbound_integer_results"),
                (
                    "20.0000000000000001",
                    "mul",
                    20,
                    true,
                    "unsupported_numeric_result",
                ),
                ("20.5", "mul", 20, true, "unsupported_numeric_result"),
                (
                    "9223372036854775808.0",
                    "mul",
                    20,
                    true,
                    "unsupported_numeric_result",
                ),
                ("1e-400", "mul", 20, true, "unsupported_numeric_result"),
                ("12", "add", 12, true, "source_result_mismatch"),
            ] {
                let answer = candidate(spelling, op, result, proof);
                let verified = request
                    .verify_reviewed(&answer, &frame.steps, Some(&oracle))
                    .await;
                assert!(verified.delivery_text().is_none());
                assert_eq!(
                    verified.diagnostic_codes(),
                    BTreeMap::from([(expected.into(), 1)]),
                    "{spelling}: {:?}",
                    verified.findings
                );
            }
        }
    }

    #[tokio::test]
    async fn checks_integer_trace_consistency_and_ranges_without_a_source_rule() {
        let request = ScenarioRequest::from_instruction(concat!(
            "Trace `src/entry.rs: estimate`.\n",
            "```json\n{\"bulk\":[4],\"empty\":[0]}\n```\n",
            "Return \"cases\" with \"id\", \"result\" and \"sources\"."
        ))
        .unwrap();
        let mut frame = TurnFrame::default();
        for (first, last) in [(1, 2), (3, 6), (8, 10)] {
            read(&mut frame, "src/entry.rs", "v2", true);
            let TurnFrameStep::ToolResult { output, .. } = frame.steps.last_mut().unwrap() else {
                unreachable!()
            };
            output.metadata["start_line"] = json!(first);
            output.metadata["end_line"] = json!(last);
        }
        let answer = json!({
            "cases":[
                {"id":"bulk", "result":{"bill":705,"adjustment":-5}, "sources":["src/entry.rs"]},
                {"id":"empty", "result":{"error":"empty_order"}, "sources":["src/entry.rs"]}
            ],
            "review":{
                "bulk":{"input":[4], "branch":"quantity allowed", "lines":[["src/entry.rs",1,6]],
                        "steps":[["grams","mul",["i:/0",333],1332],
                                 ["units","ceil_div",["s:grams",1000],2],
                                 ["variable","mul",["s:units",137],274],
                                 ["bill","add",[431,"s:variable"],705],
                                 ["adjustment","floor_div",[-9,2],-5]],
                        "fields":{"/bill":"s:bill","/adjustment":"s:adjustment"}},
                "empty":{"input":[0], "branch":"empty early return", "lines":[["src/entry.rs",1,2]],
                         "steps":[], "fields":{}}
            }
        });
        let check = request
            .verify_reviewed(&answer.to_string(), &frame.steps, Some(&Oracle))
            .await;
        let unverified = Finding::ScenarioTrace {
            id: "bulk".into(),
            detail: trace::Issue::UnverifiedNumericRule,
        };
        assert_eq!(check.findings, [unverified]);
        assert!(check.delivery_text().is_none());
        assert_eq!(
            serde_json::from_str::<Value>(&public_scenario_answer(&answer.to_string()).unwrap())
                .unwrap(),
            json!({"cases": answer["cases"]})
        );

        let mut wrong = answer.clone();
        // The alternative result remains internally chained to a wrong ceil.
        wrong["review"]["bulk"]["steps"][1][3] = json!(3);
        wrong["review"]["bulk"]["steps"][2][3] = json!(411);
        wrong["review"]["bulk"]["steps"][3][3] = json!(842);
        wrong["cases"][0]["result"]["bill"] = json!(842);
        let check = request
            .verify_reviewed(&wrong.to_string(), &frame.steps, Some(&Oracle))
            .await;
        assert_eq!(
            check.findings,
            [Finding::ScenarioTrace {
                id: "bulk".into(),
                detail: trace::Issue::IncorrectArithmetic {
                    step: "units".into(),
                    expected: 2,
                    reported: 3
                },
            }]
        );

        let mut wrong = answer.clone();
        wrong["review"]["bulk"]["lines"][0] = json!(["src/entry.rs", 4, 9]);
        wrong["review"]["empty"]["input"][0] = json!(1);
        let check = request
            .verify_reviewed(&wrong.to_string(), &frame.steps, Some(&Oracle))
            .await;
        assert_eq!(
            check.findings,
            [
                Finding::ScenarioTrace {
                    id: "bulk".into(),
                    detail: trace::Issue::UnconfirmedSourceRange {
                        path: "src/entry.rs".into(),
                        start: 4,
                        end: 9
                    },
                },
                Finding::ScenarioTrace {
                    id: "empty".into(),
                    detail: trace::Issue::InputMismatch
                },
            ]
        );

        let mut wrong = answer.clone();
        wrong["cases"][0]["result"]["bill"] = json!(706);
        let check = request
            .verify_reviewed(&wrong.to_string(), &frame.steps, Some(&Oracle))
            .await;
        assert_eq!(
            check.findings,
            [Finding::ScenarioTrace {
                id: "bulk".into(),
                detail: trace::Issue::UnboundIntegerResults,
            }]
        );

        let mut wrong = answer.clone();
        wrong["cases"][0]["result"]["adjustment"] = json!(-4);
        let check = request
            .verify_reviewed(&wrong.to_string(), &frame.steps, Some(&Oracle))
            .await;
        assert_eq!(
            check.findings,
            [Finding::ScenarioTrace {
                id: "bulk".into(),
                detail: trace::Issue::UnboundIntegerResults,
            }]
        );
    }
}
