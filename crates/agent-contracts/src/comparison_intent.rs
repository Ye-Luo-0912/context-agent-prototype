use super::{ComparisonCase, ComparisonObservation, NODE_COMPARISON_CANONICAL_REVISION};
use crate::{ArgumentDigest, ContentDigest, schema_profile::number_in_binary64_domain};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Applies only to a concrete example in the current user directive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExampleStatus {
    Matched,
    Contradicted,
    Unconfirmed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Example {
    module: String,
    export: String,
    args: Vec<Value>,
    expected: Value,
}

fn legacy_input_digest(module: &str, export: &str, args: &[Value]) -> ContentDigest {
    let mut input = json!([module, export, args]);
    input.sort_all_objects();
    ContentDigest::sha256_bytes(input.to_string().as_bytes())
}

fn admissible_number_values(value: &Value) -> bool {
    match value {
        Value::Number(number) => number_in_binary64_domain(number),
        Value::Array(items) => items.iter().all(admissible_number_values),
        Value::Object(object) => object.values().all(admissible_number_values),
        _ => true,
    }
}

fn plain_value(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok().or_else(|| {
        (!text.is_empty()
            && text.len() <= 128
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-[]".contains(&b)))
        .then(|| Value::String(text.to_owned()))
    })
}

fn plain_examples<'a>(
    text: &'a str,
    module: &'a str,
    export: &'a str,
) -> impl Iterator<Item = Example> + 'a {
    // A narrowly defined literal example. Arbitrary prose, quotes in a file,
    // and a model's explanation do not establish an expected value.
    let body = text
        .trim()
        .strip_prefix("For the public function ")
        .and_then(|s| s.split_once('('))
        .filter(|(name, _)| *name == export)
        .and_then(|(_, s)| s.split_once("), "))
        .map_or("", |(_, s)| s);
    body.split(". ").skip(1).filter_map(move |clause| {
        let example = clause.strip_prefix("For input ")?;
        let (arg, expected) = example.split_once(" the required ")?;
        let expected = expected
            .strip_prefix("new ")
            .unwrap_or(expected)
            .strip_prefix("output is exactly ")?;
        Some(Example {
            module: module.into(),
            export: export.into(),
            args: vec![plain_value(arg)?],
            expected: plain_value(expected.trim_end_matches('.'))?,
        })
    })
}

pub fn declared_example_status(
    row: &ComparisonObservation,
    directive: Option<&str>,
) -> ExampleStatus {
    let (Some(text), Some(actual), Some((module, export))) = (
        directive,
        row.case.observed,
        row.case.target.rsplit_once('/'),
    ) else {
        return ExampleStatus::Unconfirmed;
    };
    if text.len() > 64 * 1024 {
        return ExampleStatus::Unconfirmed;
    }
    let mut expected = None;
    let signed_zero = row.recipe.recipe_id == "node.compare"
        && row.recipe.recipe_revision == NODE_COMPARISON_CANONICAL_REVISION;
    let legacy_jcs =
        row.recipe.recipe_id == "node.compare" && row.recipe.recipe_revision == "node-compare-v7";
    let mut consider = |case: Example| {
        if case.module != module || case.export != export {
            return true;
        }
        let input = if signed_zero || legacy_jcs {
            if !case.args.iter().all(admissible_number_values)
                || !admissible_number_values(&case.expected)
            {
                return true;
            }
            if signed_zero {
                ComparisonCase::node_input_digest(module, export, &case.args)
            } else {
                let old = ArgumentDigest::from_json(&json!([module, export, case.args]));
                ContentDigest::from_bytes(*old.as_bytes())
            }
        } else {
            legacy_input_digest(module, export, &case.args)
        };
        if input == row.case.input {
            let digest = if signed_zero {
                ComparisonCase::node_value_digest(&case.expected)
            } else {
                ContentDigest::from_bytes(*ArgumentDigest::from_json(&case.expected).as_bytes())
            };
            if expected.is_some_and(|old| old != digest) {
                return false;
            }
            expected = Some(digest);
        }
        true
    };
    // An explicitly authored one-line JSON example in a standalone fenced block.
    let mut lines = text.lines();
    let mut enclosing: Option<(u8, usize)> = None;
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        if let Some((marker, length)) = enclosing {
            if trimmed.len() >= length && trimmed.bytes().all(|b| b == marker) {
                enclosing = None;
            }
            continue;
        }
        if trimmed != "```verify-example" {
            if let Some(first) = trimmed
                .as_bytes()
                .first()
                .copied()
                .filter(|b| *b == b'`' || *b == b'~')
            {
                let n = trimmed.bytes().take_while(|b| *b == first).count();
                if n >= 3 {
                    enclosing = Some((first, n));
                }
            }
            continue;
        }
        let Some(data) = lines.next().filter(|s| s.len() <= 8192) else {
            return ExampleStatus::Unconfirmed;
        };
        let Ok(case) = serde_json::from_str::<Example>(data) else {
            return ExampleStatus::Unconfirmed;
        };
        if lines.next().map(str::trim) != Some("```") || !consider(case) {
            return ExampleStatus::Unconfirmed;
        }
    }
    for example in plain_examples(text, module, export) {
        if !consider(example) {
            return ExampleStatus::Unconfirmed;
        }
    }
    match expected {
        Some(want) if want == actual => ExampleStatus::Matched,
        Some(_) => ExampleStatus::Contradicted,
        None => ExampleStatus::Unconfirmed,
    }
}
