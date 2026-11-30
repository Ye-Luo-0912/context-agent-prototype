use super::record::{
    Calculation, CalculationOperand, Contract as RecordContract, Selection, Table as RecordTable,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

const MAX_LINES: usize = 32;
const MAX_STEPS: usize = 24;
const MAX_INTEGER_FIELDS: usize = 32;
const MAX_STEP_ID: usize = 32;
const MAX_BRANCH_BYTES: usize = 240;

pub(super) const GUIDE: &str = concat!(
    "Private reply: {\"cases\":[...],\"review\":{\"case-id\":{\"branch\":\"actual guard or return\",\"lines\":[[\"file.py\",1,3]]}}}. ",
    "Use each original case ID exactly once. Its ID binds the exact original input. ",
    "For each case, give a short branch and at least one [path,start,end] for every path in that case's sources, with no other paths. ",
    "Use a verified range from source_windows or read the missing range first. ",
    "For results without integers and without a record declaration, branch and lines suffice."
);

pub(super) const INTEGER_GUIDE: &str = concat!(
    " For integer results or a record declaration, include input (exact original JSON), steps and fields. ",
    "Each step is [name,op,[operands],claimed_integer]. Operands are integers, ",
    "\"i:/1\" for an input JSON pointer or \"s:name\" for a prior step. ",
    "Ops: copy,add,sub,mul,floor_div,ceil_div,rem,min,max. ",
    "fields maps each integer result JSON pointer to an input or step reference. ",
    "Use empty steps and fields when no integer calculation or output is needed."
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "check", rename_all = "snake_case")]
pub(super) enum Issue {
    Missing,
    Unexpected,
    InvalidShape,
    InputMismatch,
    MissingBranch,
    MissingSourceRange {
        path: String,
    },
    UnconfirmedSourceRange {
        path: String,
        start: u32,
        end: u32,
    },
    InvalidStep {
        index: usize,
    },
    IncorrectArithmetic {
        step: String,
        expected: i64,
        reported: i64,
    },
    UnboundIntegerResults,
    UnconfirmedRecordSelection,
    RecordSourceMissing {
        path: String,
    },
    RecordEarlyResultMismatch,
    UnboundRecordOutput {
        pointer: String,
        field: String,
    },
    CalculationMismatch {
        pointer: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Trace {
    #[serde(default, deserialize_with = "claimed_input")]
    input: Option<Value>,
    branch: String,
    lines: Vec<(String, u32, u32)>,
    #[serde(default)]
    steps: Vec<TraceStep>,
    #[serde(default)]
    fields: BTreeMap<String, String>,
}

fn claimed_input<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

type TraceStep = (String, Operation, Vec<Operand>, i64);

#[derive(Deserialize)]
#[serde(untagged)]
enum Operand {
    Literal(i64),
    Reference(String),
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operation {
    Copy,
    Add,
    Sub,
    Mul,
    FloorDiv,
    CeilDiv,
    Rem,
    Min,
    Max,
}

pub(super) fn inspect(
    inputs: &BTreeMap<String, Value>,
    rows: &[Value],
    mut reviews: Map<String, Value>,
    covered: impl Fn(&str, u32, u32) -> bool,
    record_evidence: Option<(&RecordContract, &RecordTable)>,
) -> Vec<(String, Issue)> {
    let mut problems = Vec::new();
    if reviews.keys().any(|id| !inputs.contains_key(id)) {
        problems.push((String::new(), Issue::Unexpected));
    }
    for (id, input) in inputs {
        let Some(row) = rows
            .iter()
            .find(|row| row["id"].as_str() == Some(id.as_str()))
        else {
            continue; // The delivery verifier records the missing case.
        };
        let parsed = reviews.remove(id).ok_or(Issue::Missing).and_then(|value| {
            serde_json::from_value::<Trace>(value).map_err(|_| Issue::InvalidShape)
        });
        if let Err(issue) =
            parsed.and_then(|trace| inspect_case(input, row, trace, &covered, record_evidence))
        {
            problems.push((id.clone(), issue));
        }
    }
    problems
}

pub(super) fn has_integer_result(value: &Value) -> bool {
    integer_leaves(value) != 0
}

fn inspect_case(
    input: &Value,
    row: &Value,
    trace: Trace,
    covered: &impl Fn(&str, u32, u32) -> bool,
    record_evidence: Option<(&RecordContract, &RecordTable)>,
) -> Result<(), Issue> {
    let requires_input = record_evidence.is_some()
        || has_integer_result(&row["result"])
        || !trace.steps.is_empty()
        || !trace.fields.is_empty();
    if trace.input.as_ref().is_some_and(|claimed| claimed != input)
        || (requires_input && trace.input.is_none())
    {
        return Err(Issue::InputMismatch);
    }
    if trace.branch.trim().is_empty()
        || trace.branch.len() > MAX_BRANCH_BYTES
        || trace.branch.chars().any(char::is_control)
    {
        return Err(Issue::MissingBranch);
    }
    if trace.lines.len() > MAX_LINES
        || trace.steps.len() > MAX_STEPS
        || trace.fields.len() > MAX_INTEGER_FIELDS
    {
        return Err(Issue::InvalidShape);
    }
    let paths: BTreeSet<_> = row["sources"]
        .as_array()
        .ok_or(Issue::InvalidShape)?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let result = row
        .get("result")
        .filter(|v| v.is_object())
        .ok_or(Issue::InvalidShape)?;
    let selected = if let Some((contract, table)) = record_evidence {
        if !paths.contains(contract.path.as_str()) {
            return Err(Issue::RecordSourceMissing {
                path: contract.path.clone(),
            });
        }
        if !trace.lines.iter().any(|(path, start, end)| {
            path == &contract.path && *start == 1 && *end == table.end_line
        }) {
            return Err(Issue::UnconfirmedSourceRange {
                path: contract.path.clone(),
                start: 1,
                end: table.end_line,
            });
        }
        match contract
            .select(input, table)
            .ok_or(Issue::UnconfirmedRecordSelection)?
        {
            Selection::Record(record) => Some((contract, record)),
            Selection::EarlyResult(expected) if result == expected => None,
            Selection::EarlyResult(_) => return Err(Issue::RecordEarlyResultMismatch),
        }
    } else {
        None
    };
    let mut checked = BTreeSet::new();
    for (path, start, end) in trace.lines {
        if !paths.contains(path.as_str()) {
            return Err(Issue::InvalidShape);
        }
        if start == 0 || end < start || !covered(&path, start, end) {
            return Err(Issue::UnconfirmedSourceRange { path, start, end });
        }
        checked.insert(path);
    }
    for path in paths {
        if !checked.contains(path) {
            return Err(Issue::MissingSourceRange { path: path.into() });
        }
    }

    let mut steps = BTreeMap::new();
    for (index, (name, operation, operands, reported)) in trace.steps.iter().enumerate() {
        let invalid = || Issue::InvalidStep { index: index + 1 };
        if name.is_empty()
            || name.len() > MAX_STEP_ID
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || steps.contains_key(name)
        {
            return Err(invalid());
        }
        let resolve = |operand: &Operand| match operand {
            Operand::Literal(value) => Some(BoundInteger::literal(*value)),
            Operand::Reference(reference) => resolve_reference(input, &steps, selected, reference),
        };
        let expected = match (operation, operands.as_slice()) {
            (Operation::Copy, [operand]) => resolve(operand),
            (_, [left, right]) => {
                let left = resolve(left).ok_or_else(invalid)?;
                let right = resolve(right).ok_or_else(invalid)?;
                operation
                    .calculate(left.value, right.value)
                    .map(|value| BoundInteger {
                        value,
                        record_outputs: left.record_outputs | right.record_outputs,
                    })
            }
            _ => None,
        }
        .ok_or_else(invalid)?;
        if expected.value != *reported {
            return Err(Issue::IncorrectArithmetic {
                step: name.clone(),
                expected: expected.value,
                reported: *reported,
            });
        }
        steps.insert(name.clone(), expected);
    }

    if integer_leaves(result) != trace.fields.len()
        || trace.fields.iter().any(|(pointer, reference)| {
            let found = result.pointer(pointer).and_then(Value::as_i64);
            found.is_none()
                || found
                    != resolve_reference(input, &steps, selected, reference)
                        .map(|bound| bound.value)
        })
    {
        return Err(Issue::UnboundIntegerResults);
    }
    if let Some((contract, _)) = selected {
        for (index, (pointer, field)) in contract.outputs.iter().enumerate() {
            let bound = trace
                .fields
                .get(pointer)
                .and_then(|reference| resolve_reference(input, &steps, selected, reference));
            if !bound.is_some_and(|bound| bound.record_outputs & (1 << index) != 0) {
                return Err(Issue::UnboundRecordOutput {
                    pointer: pointer.clone(),
                    field: field.clone(),
                });
            }
        }
        for (pointer, calculation) in &contract.calculations {
            if !trace.fields.get(pointer).is_some_and(|reference| {
                matches_calculation(reference, calculation, &trace.steps, &trace.fields)
            }) {
                return Err(Issue::CalculationMismatch {
                    pointer: pointer.clone(),
                });
            }
        }
    }
    Ok(())
}

/// The arithmetic above ensures every referenced step and value is real
/// within this witness. Here compare the declared operations and ordered
/// operand identities, including equal-valued but distinct inputs.
fn matches_calculation(
    reference: &str,
    calculation: &Calculation,
    steps: &[TraceStep],
    fields: &BTreeMap<String, String>,
) -> bool {
    let Some(name) = reference.strip_prefix("s:") else {
        return false;
    };
    let Some((_, operation, operands, _)) = steps.iter().find(|step| step.0 == name) else {
        return false;
    };
    *operation == calculation.op
        && operands.len() == calculation.operands.len()
        && operands
            .iter()
            .zip(&calculation.operands)
            .all(|(actual, expected)| match (actual, expected) {
                (Operand::Literal(actual), CalculationOperand::Literal(expected)) => {
                    actual == expected
                }
                (Operand::Reference(actual), CalculationOperand::Reference(expected)) => {
                    if let Some(pointer) = expected.strip_prefix("o:") {
                        fields.get(pointer) == Some(actual)
                    } else {
                        actual == expected
                    }
                }
                (Operand::Reference(actual), CalculationOperand::Step(expected)) => {
                    matches_calculation(actual, expected, steps, fields)
                }
                _ => false,
            })
}

#[derive(Clone, Copy)]
struct BoundInteger {
    value: i64,
    // Each bit represents a declared output that requires this source field.
    record_outputs: u32,
}

impl BoundInteger {
    fn literal(value: i64) -> Self {
        Self {
            value,
            record_outputs: 0,
        }
    }
}

fn resolve_reference(
    input: &Value,
    steps: &BTreeMap<String, BoundInteger>,
    selected: Option<(&RecordContract, &Map<String, Value>)>,
    reference: &str,
) -> Option<BoundInteger> {
    if let Some(pointer) = reference
        .strip_prefix("i:")
        .filter(|pointer| pointer.starts_with('/'))
    {
        return input.pointer(pointer)?.as_i64().map(BoundInteger::literal);
    }
    if let Some(field) = reference.strip_prefix("r:") {
        let (contract, record) = selected?;
        let value = record.get(field)?.as_i64()?;
        let record_outputs =
            contract
                .outputs
                .values()
                .enumerate()
                .fold(0, |mask, (index, name)| {
                    if name == field {
                        mask | (1 << index)
                    } else {
                        mask
                    }
                });
        return Some(BoundInteger {
            value,
            record_outputs,
        });
    }
    steps.get(reference.strip_prefix("s:")?).copied()
}

fn integer_leaves(value: &Value) -> usize {
    match value {
        Value::Object(object) => object.values().map(integer_leaves).sum(),
        Value::Array(values) => values.iter().map(integer_leaves).sum(),
        Value::Number(number) if number.is_i64() || number.is_u64() => 1,
        _ => 0,
    }
}

impl Operation {
    pub(super) fn arity(&self) -> usize {
        if *self == Self::Copy { 1 } else { 2 }
    }

    fn calculate(&self, left: i64, right: i64) -> Option<i64> {
        match self {
            Self::Copy => None,
            Self::Add => left.checked_add(right),
            Self::Sub => left.checked_sub(right),
            Self::Mul => left.checked_mul(right),
            Self::Min => Some(left.min(right)),
            Self::Max => Some(left.max(right)),
            Self::FloorDiv | Self::CeilDiv | Self::Rem => {
                let quotient = left.checked_div(right)?;
                let remainder = left.checked_rem(right)?;
                let opposite_sign = (left < 0) != (right < 0);
                match self {
                    Self::FloorDiv if remainder != 0 && opposite_sign => quotient.checked_sub(1),
                    Self::CeilDiv if remainder != 0 && !opposite_sign => quotient.checked_add(1),
                    Self::Rem if remainder != 0 && opposite_sign => remainder.checked_add(right),
                    Self::Rem => Some(remainder),
                    _ => Some(quotient),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Operation;

    #[test]
    fn rounds_signed_operands_exactly_and_rejects_undefined_integer_steps() {
        assert_eq!(Operation::FloorDiv.calculate(-5, 2), Some(-3));
        assert_eq!(Operation::CeilDiv.calculate(-5, 2), Some(-2));
        assert_eq!(Operation::FloorDiv.calculate(-5, -2), Some(2));
        assert_eq!(Operation::CeilDiv.calculate(-5, -2), Some(3));
        assert_eq!(Operation::Rem.calculate(-5, 2), Some(1));
        assert_eq!(Operation::CeilDiv.calculate(5, 0), None);
        assert_eq!(Operation::FloorDiv.calculate(i64::MIN, -1), None);
        assert_eq!(Operation::Mul.calculate(i64::MAX, 2), None);
    }
}
