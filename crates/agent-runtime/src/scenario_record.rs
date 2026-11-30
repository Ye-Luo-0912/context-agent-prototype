//! Opt-in checks for static, input-keyed source records. Never execute source.

use super::trace::Operation;
use super::{UniqueJson, valid_citation};
use agent_contracts::{ContentDigest, ToolOutput};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const MAX_SOURCE_BYTES: usize = 16 * 1024;
const MAX_SOURCE_LINES: u64 = 256;
const MAX_BINDINGS: usize = 16;
const MAX_CALCULATION_NODES: usize = 48;
const MAX_CALCULATION_DEPTH: usize = 8;

pub(super) const GUIDE: &str = concat!(
    "\nCite the complete declared scenario_record file. ",
    "Use r:<field> for record operands in the required output calculation. ",
    "Use the result prescribed by the missing-record or guard branch. ",
    "When calculations are declared, follow their operations and operand order. ",
    "Use i:<pointer> for a declared input operand. For o:<pointer>, use the ",
    "same step reference as the referenced field. Nested operations require ",
    "their own steps."
);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Contract {
    pub(super) path: String,
    table: Option<String>,
    key: String,
    pub(super) outputs: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) calculations: BTreeMap<String, Calculation>,
    on_absent: Option<Value>,
    guard: Option<Guard>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Calculation {
    pub(super) op: Operation,
    pub(super) operands: Vec<CalculationOperand>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum CalculationOperand {
    Literal(i64),
    Reference(String),
    Step(Calculation),
}

impl Calculation {
    fn validate(
        &self,
        outputs: &BTreeMap<String, Calculation>,
        nodes: &mut usize,
        depth: usize,
    ) -> bool {
        let Some(remaining) = nodes.checked_sub(1) else {
            return false;
        };
        *nodes = remaining;
        depth < MAX_CALCULATION_DEPTH
            && self.operands.len() == self.op.arity()
            && self.operands.iter().all(|operand| match operand {
                CalculationOperand::Literal(_) => true,
                CalculationOperand::Reference(reference) => {
                    reference.strip_prefix("i:").is_some_and(pointer)
                        || reference.strip_prefix("r:").is_some_and(identifier)
                        || reference
                            .strip_prefix("o:")
                            .is_some_and(|path| outputs.contains_key(path))
                }
                CalculationOperand::Step(step) => step.validate(outputs, nodes, depth + 1),
            })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Guard {
    input: String,
    field: String,
    op: Comparison,
    on_mismatch: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Comparison {
    Eq,
    Lt,
    Le,
    Gt,
    Ge,
}

pub(super) enum Selection<'a> {
    Record(&'a Map<String, Value>),
    EarlyResult(&'a Value),
}

pub(super) struct Table {
    rows: Map<String, Value>,
    pub(super) end_line: u32,
}

impl Contract {
    pub(super) fn parse(value: &Value) -> Option<Self> {
        let spec: Self = serde_json::from_value(value.clone()).ok()?;
        let valid_file = match spec.table.as_deref() {
            Some(name) => spec.path.ends_with(".py") && constant_name(name),
            None => spec.path.ends_with(".json"),
        };
        let mut nodes = MAX_CALCULATION_NODES;
        (valid_citation(&spec.path)
            && valid_file
            && pointer(&spec.key)
            && (1..=MAX_BINDINGS).contains(&spec.outputs.len())
            && spec
                .outputs
                .iter()
                .all(|(path, field)| pointer(path) && identifier(field))
            && spec.calculations.len() <= MAX_BINDINGS
            && spec.calculations.iter().all(|(path, step)| {
                pointer(path) && step.validate(&spec.calculations, &mut nodes, 0)
            })
            && spec.on_absent.as_ref().is_none_or(early_result)
            && spec.guard.as_ref().is_none_or(|guard| {
                pointer(&guard.input)
                    && identifier(&guard.field)
                    && early_result(&guard.on_mismatch)
            }))
        .then_some(spec)
    }

    /// Support a JSON object or a data-only Python file containing a single
    /// assignment of JSON-compatible strings and integers to a nested dict.
    pub(super) fn table(&self, output: &ToolOutput, revision: &str) -> Option<Table> {
        let source = observed_source(output, revision)?;
        let parsed: UniqueJson = if let Some(table) = &self.table {
            let (name, literal) = source.split_once('=')?;
            // JSON and Python use different escape semantics. A general
            // Python parser is outside the static data format supported here.
            if name.trim() != table || literal.contains('\\') {
                return None;
            }
            serde_json::from_slice(&without_trailing_commas(literal)).ok()?
        } else {
            serde_json::from_str(&source).ok()?
        };
        if parsed.duplicate_key {
            return None;
        }
        let table = parsed.value.as_object()?;
        if !table.values().all(|row| {
            row.as_object().is_some_and(|record| {
                record
                    .values()
                    .all(|value| value.is_string() || value.as_i64().is_some())
            })
        }) {
            return None;
        }
        match parsed.value {
            Value::Object(rows) => Some(Table {
                rows,
                end_line: u32::try_from(source.lines().count()).ok()?,
            }),
            _ => None,
        }
    }

    pub(super) fn select<'a>(&'a self, input: &Value, table: &'a Table) -> Option<Selection<'a>> {
        let key = input.pointer(&self.key)?.as_str()?;
        let Some(record) = table.rows.get(key) else {
            return self.on_absent.as_ref().map(Selection::EarlyResult);
        };
        let record = record.as_object()?;
        if let Some(guard) = &self.guard {
            let actual = input.pointer(&guard.input)?;
            let expected = record.get(&guard.field)?;
            let matched = match guard.op {
                Comparison::Eq
                    if actual.is_string() == expected.is_string()
                        && (actual.is_string() || actual.as_i64().is_some()) =>
                {
                    actual == expected
                }
                Comparison::Eq => return None,
                Comparison::Lt => actual.as_i64()? < expected.as_i64()?,
                Comparison::Le => actual.as_i64()? <= expected.as_i64()?,
                Comparison::Gt => actual.as_i64()? > expected.as_i64()?,
                Comparison::Ge => actual.as_i64()? >= expected.as_i64()?,
            };
            if !matched {
                return Some(Selection::EarlyResult(&guard.on_mismatch));
            }
        }
        Some(Selection::Record(record))
    }
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn constant_name(value: &str) -> bool {
    // The supported Python form is a module-level ASCII constant. This also
    // excludes reserved Python keywords and malformed numeric identifiers.
    identifier(value)
        && value.bytes().all(|byte| !byte.is_ascii_lowercase())
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_uppercase() || byte == b'_')
}

fn pointer(value: &str) -> bool {
    value.starts_with('/') && value.len() <= 128 && !value.chars().any(char::is_control)
}

fn early_result(value: &Value) -> bool {
    value.is_object() && value.to_string().len() <= 1024
}

pub(super) fn observed_source(output: &ToolOutput, revision: &str) -> Option<String> {
    let count = output.metadata["line_count"].as_u64()?;
    let bytes = output.metadata["bytes"].as_u64()?;
    if !(1..=MAX_SOURCE_LINES).contains(&count)
        || bytes > MAX_SOURCE_BYTES as u64
        || output.metadata["covers_file"].as_bool() != Some(true)
        || output.metadata["start_line"].as_u64() != Some(1)
        || output.metadata["end_line"].as_u64() != Some(count)
        || output.model_content.len() > MAX_SOURCE_BYTES + 4096
    {
        return None;
    }
    let eol = match output.metadata["line_ending"].as_str()? {
        "none" | "lf" => "\n",
        "crlf" => "\r\n",
        _ => return None,
    };
    let eof = match output.metadata["eof"].as_str()? {
        "none" => "",
        "lf" if eol == "\n" => eol,
        "crlf" if eol == "\r\n" => eol,
        _ => return None,
    };
    let mut lines = output.model_content.lines();
    if !lines.next()?.starts_with("file=") {
        return None;
    }
    let mut source = String::new();
    for number in 1..=count {
        let (prefix, body) = lines.next()?.split_once(" | ")?;
        if prefix.trim().parse::<u64>().ok()? != number {
            return None;
        }
        source.push_str(body);
        source.push_str(if number < count { eol } else { eof });
    }
    (lines.next().is_none()
        && source.len() as u64 == bytes
        && ContentDigest::sha256_bytes(source.as_bytes()).to_string() == revision)
        .then_some(source)
}

fn without_trailing_commas(literal: &str) -> Vec<u8> {
    // Escape-free strings were checked above. JSON does the actual parsing
    // and rejects everything other than these optional Python commas.
    let mut normalized = Vec::with_capacity(literal.len());
    let mut quoted = false;
    let mut previous = None;
    for (index, byte) in literal.bytes().enumerate() {
        if byte == b'"' {
            quoted = !quoted;
        }
        if !quoted
            && byte == b','
            && matches!(previous, Some(b'}' | b']' | b'"' | b'0'..=b'9'))
            && matches!(
                literal.as_bytes()[index + 1..]
                    .iter()
                    .copied()
                    .find(|b| !b.is_ascii_whitespace()),
                Some(b'}' | b']')
            )
        {
            previous = Some(byte);
            continue;
        }
        if !byte.is_ascii_whitespace() {
            previous = Some(byte);
        }
        normalized.push(byte);
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn observed(path: &str, source: &str) -> (ToolOutput, String) {
        let revision = ContentDigest::sha256_bytes(source.as_bytes()).to_string();
        let line_count = source.lines().count();
        let mut body = format!("file=\"{path}\" revision={revision}");
        for (index, line) in source.lines().enumerate() {
            body.push_str(&format!("\n{:>6} | {line}", index + 1));
        }
        let output = ToolOutput {
            call_id: "catalog-read".into(),
            tool_name: "fs.read".into(),
            ok: true,
            summary: String::new(),
            model_content: body,
            artifact_ref: None,
            metadata: json!({
                "path":path, "revision":revision, "covers_file":true, "bytes":source.len(),
                "start_line":1, "end_line":line_count, "line_count":line_count,
                "line_ending":"lf", "eof":if source.ends_with('\n') {"lf"} else {"none"},
            }),
        };
        (output, revision)
    }

    #[test]
    fn accepts_exact_json_data_and_rejects_duplicates_partial_or_executable_sources() {
        let spec = Contract::parse(&json!({
            "path":"stock.json", "key":"/sku", "outputs":{"/weight":"grams"},
        }))
        .unwrap();
        let (mut output, revision) = observed("stock.json", r#"{"reed":{"grams":250}}"#);
        let table = spec.table(&output, &revision).unwrap();
        assert!(matches!(spec.select(&json!({"sku":"reed"}), &table),
            Some(Selection::Record(row)) if row["grams"] == 250));
        output.metadata["covers_file"] = json!(false);
        assert!(spec.table(&output, &revision).is_none());
        let (output, revision) = observed(
            "stock.json",
            r#"{"reed":{"grams":250},"reed":{"grams":501}}"#,
        );
        assert!(spec.table(&output, &revision).is_none());

        let spec = Contract::parse(&json!({
            "path":"stock.py","table":"ITEMS","key":"/sku","outputs":{"/weight":"grams"},
        }))
        .unwrap();
        for source in [
            "ITEMS = {,}",
            "ITEMS = {\"reed\":{\"grams\":250}}\nITEMS[\"reed\"] = {\"grams\":501}\n",
            "\"docstring\"\nITEMS = {}",
            "ITEMS = {\"escape\\u0064\": {\"grams\": 250}}",
        ] {
            let (output, revision) = observed("stock.py", source);
            assert!(spec.table(&output, &revision).is_none(), "{source}");
        }
    }

    #[test]
    fn calculation_contract_checks_operand_shape_and_output_references() {
        let mut declaration = json!({
            "path":"stock.json", "key":"/sku", "outputs":{"/grams":"grams"},
            "calculations":{
                "/grams":{"op":"mul","operands":["r:grams","i:/quantity"]},
                "/charge":{"op":"add","operands":[395,{"op":"ceil_div","operands":["o:/grams",1000]}]},
            },
        });
        assert!(Contract::parse(&declaration).is_some());
        for wrong in [
            json!({"op":"mul","operands":["r:grams"]}),
            json!({"op":"mul","operands":["r:grams","o:/missing"]}),
            json!({"op":"mul","operands":["r:grams","s:draft"]}),
            json!({"op":"mul","operands":["r:grams","i:quantity"]}),
        ] {
            declaration["calculations"]["/grams"] = wrong;
            assert!(Contract::parse(&declaration).is_none(), "{declaration}");
        }
    }
}
