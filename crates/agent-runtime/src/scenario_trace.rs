use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

const MAX_LINES: usize = 32;
const MAX_STEPS: usize = 24;
const MAX_INTEGER_FIELDS: usize = 32;
const MAX_STEP_ID: usize = 32;
const MAX_BRANCH_BYTES: usize = 240;

pub(super) const GUIDE: &str = concat!(
    "Add a top-level review object keyed by each case id alongside cases. ",
    "Each review has input (exact original JSON), branch (the selected guard or early return), ",
    "lines ([[path,start,end],...] covering every cited path), steps and fields. ",
    "Each step is [name,op,[operands],claimed_integer]. Operands are integers, ",
    "\"i:/1\" for input JSON pointers, or \"s:name\" for earlier steps. ",
    "Ops: copy,add,sub,mul,floor_div,ceil_div,rem,min,max. ",
    "fields maps each integer result JSON pointer to its input or step reference. ",
    "Use empty steps and fields when no integer calculation or integer output is needed."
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
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Trace {
    input: Value,
    branch: String,
    lines: Vec<(String, u32, u32)>,
    steps: Vec<(String, Operation, Vec<Operand>, i64)>,
    fields: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Operand {
    Literal(i64),
    Reference(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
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
        if let Err(issue) = parsed.and_then(|trace| inspect_case(input, row, trace, &covered)) {
            problems.push((id.clone(), issue));
        }
    }
    problems
}

fn inspect_case(
    input: &Value,
    row: &Value,
    trace: Trace,
    covered: &impl Fn(&str, u32, u32) -> bool,
) -> Result<(), Issue> {
    if trace.input != *input {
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
    for (index, (name, operation, operands, reported)) in trace.steps.into_iter().enumerate() {
        let invalid = || Issue::InvalidStep { index: index + 1 };
        if name.is_empty()
            || name.len() > MAX_STEP_ID
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || steps.contains_key(&name)
        {
            return Err(invalid());
        }
        let resolve = |operand: &Operand| match operand {
            Operand::Literal(value) => Some(*value),
            Operand::Reference(reference) => resolve_reference(input, &steps, reference),
        };
        let expected = match (&operation, operands.as_slice()) {
            (Operation::Copy, [operand]) => resolve(operand),
            (_, [left, right]) => operation.calculate(
                resolve(left).ok_or_else(invalid)?,
                resolve(right).ok_or_else(invalid)?,
            ),
            _ => None,
        }
        .ok_or_else(invalid)?;
        if expected != reported {
            return Err(Issue::IncorrectArithmetic {
                step: name,
                expected,
                reported,
            });
        }
        steps.insert(name, expected);
    }

    let result = row
        .get("result")
        .filter(|v| v.is_object())
        .ok_or(Issue::InvalidShape)?;
    if integer_leaves(result) != trace.fields.len()
        || trace.fields.iter().any(|(pointer, reference)| {
            let found = result.pointer(pointer).and_then(Value::as_i64);
            found.is_none() || found != resolve_reference(input, &steps, reference)
        })
    {
        return Err(Issue::UnboundIntegerResults);
    }
    Ok(())
}

fn resolve_reference(input: &Value, steps: &BTreeMap<String, i64>, reference: &str) -> Option<i64> {
    if let Some(pointer) = reference
        .strip_prefix("i:")
        .filter(|pointer| pointer.starts_with('/'))
    {
        return input.pointer(pointer)?.as_i64();
    }
    steps.get(reference.strip_prefix("s:")?).copied()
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

fn integer_leaves(value: &Value) -> usize {
    match value {
        Value::Object(object) => object.values().map(integer_leaves).sum(),
        Value::Array(values) => values.iter().map(integer_leaves).sum(),
        Value::Number(number) if number.is_i64() || number.is_u64() => 1,
        _ => 0,
    }
}

impl Operation {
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
