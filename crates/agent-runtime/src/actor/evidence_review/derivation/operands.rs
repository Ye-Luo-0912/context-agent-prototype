//! A request-local dictionary of references. Values are re-read from
//! the admitted turn, never copied from the proposed arithmetic.
use super::*;
use serde_json::Map;

const MAX_CONSTANTS: usize = 48;
const MAX_STEPS: usize = 6;

struct Constant {
    page: usize,
    line: u32,
    column: usize,
    value: i64,
    key: Option<String>,
}

pub(super) struct Book {
    rows: Value,
    constants: Vec<Constant>,
}

// Lexical decimal tokens only. A token's position is evidence of its
// spelling, not evidence that a particular branch applies.
fn numbers(line: &str) -> Vec<(usize, i64)> {
    let bytes = line.as_bytes();
    let boundary = |b: u8| b.is_ascii() && !b.is_ascii_alphanumeric() && !matches!(b, b'_' | b'.');
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'#' => break,
            b'"' | b'\'' => {
                i += 1;
                while let Some(&ch) = bytes.get(i) {
                    i += 1;
                    if ch == b {
                        break;
                    }
                    if ch == b'\\' {
                        i += 1;
                    }
                }
            }
            b'0'..=b'9' => {
                let start = i;
                while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                if (start == 0 || boundary(bytes[start - 1]))
                    && bytes.get(i).is_none_or(|next| boundary(*next))
                    && (i - start == 1 || b != b'0')
                    && let Ok(n) = line[start..i].parse::<i64>()
                {
                    out.push((start + 1, n));
                }
            }
            _ => i += 1,
        }
    }
    out
}

impl Book {
    pub(super) fn from_frame(
        frame: &TurnFrame,
        basis: &ReviewBasis,
        targets: &[String],
    ) -> Option<Self> {
        let rows = input_rows(
            &frame.user_message,
            super::super::peer::proposal(frame)?,
            targets,
        )?;
        // Only select this role for an unambiguous input table. The
        // original peer comparison remains available on any mismatch.
        let mut book = Self {
            rows,
            constants: vec![],
        };
        for i in 1..=targets.len() {
            book.arguments(i)?;
        }
        let mut pages = basis.pages().enumerate();
        for step in &frame.steps {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = step
            else {
                continue;
            };
            let (page, w) = pages.next()?;
            if admitted_file_window(output, facts).as_ref() != Some(w)
                || output.artifact_ref.is_some()
            {
                return None;
            }
            let mut lines = output.model_content.lines().skip(1);
            for line in w.start_line?..=w.end_line? {
                let (n, body) = lines.next()?.split_once(" | ")?;
                if n.trim().parse::<u32>().ok()? != line {
                    return None;
                }
                book.add_line(page + 1, line, body);
            }
        }
        if pages.next().is_some() || book.constants.is_empty() {
            return None;
        }
        Some(book)
    }

    fn add_line(&mut self, page: usize, line: u32, body: &str) {
        if self.constants.len() >= MAX_CONSTANTS {
            return;
        }
        // A keyed data row must not lend another record's numbers to this
        // calculation. Only a literal key present as an input can match.
        let key = body
            .trim_start()
            .strip_prefix('"')
            .and_then(|tail| tail.split_once('"'))
            .filter(|(_, after)| after.trim_start().starts_with(':'))
            .map(|(key, _)| key);
        if let Some(k) = key
            && (k.is_empty()
                || k.len() > 64
                || k.contains('\\')
                || !self.rows.as_object().is_some_and(|items| {
                    items.values().any(|row| {
                        row["input"]
                            .as_array()
                            .is_some_and(|args| args.iter().any(|x| x.as_str() == Some(k)))
                    })
                }))
        {
            return;
        }
        for (column, value) in numbers(body)
            .into_iter()
            .take(MAX_CONSTANTS - self.constants.len())
        {
            self.constants.push(Constant {
                page,
                line,
                column,
                value,
                key: key.map(str::to_owned),
            });
        }
    }

    fn arguments(&self, field: usize) -> Option<(&str, &[Value])> {
        let mut matches = self.rows.as_object()?.iter().filter(|(_, r)| {
            r["field_numbers"]
                .as_array()
                .is_some_and(|items| items.iter().any(|v| v.as_u64() == Some(field as u64)))
        });
        let (id, row) = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some((id, row["input"].as_array()?))
    }

    pub(super) fn targets(&self, data: &mut Value) {
        data["input_rows"] = self.rows.clone();
        if let Some(rows) = data["input_rows"].as_object_mut() {
            for row in rows.values_mut() {
                let inputs: Map<_, _> = row["input"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .filter_map(|(i, arg)| Some((format!("A{}", i + 1), json!(arg.as_i64()?))))
                    .collect();
                row["integer_slots"] = Value::Object(inputs);
            }
        }
        let map: Map<_, _> = self
            .constants
            .iter()
            .enumerate()
            .map(|(i, k)| (format!("K{}", i + 1), json!([k.value, k.page, k.line])))
            .collect();
        data["constants"] = Value::Object(map);
    }

    // A plain expression is shorthand only when every decimal has exactly
    // one possible binding among this row and its cited source ranges.
    // Never infer a binding from a partial constant catalog.
    fn bind_literal(&self, text: &str, args: &[Value], sources: &[Citation]) -> Option<String> {
        if text.len() > 128
            || self.constants.len() >= MAX_CONSTANTS
            || !text
                .bytes()
                .all(|b| b.is_ascii_digit() || b" ()+-*/<>=!".contains(&b))
        {
            return None;
        }
        let mut output = String::new();
        let mut remaining = text;
        while let Some(first) = remaining.find(|c: char| c.is_ascii_digit()) {
            output.push_str(&remaining[..first]);
            remaining = &remaining[first..];
            let len = remaining.bytes().take_while(|c| c.is_ascii_digit()).count();
            if len > 1 && remaining.starts_with('0') {
                return None;
            }
            let n = remaining[..len].parse::<i64>().ok()?;
            let inputs = args
                .iter()
                .enumerate()
                .filter(|(_, v)| v.as_i64() == Some(n))
                .map(|(i, _)| ('A', i));
            let constants = self
                .constants
                .iter()
                .enumerate()
                .filter(|(_, k)| {
                    k.value == n
                        && k.key
                            .as_ref()
                            .is_none_or(|s| args.iter().any(|v| v.as_str() == Some(s.as_str())))
                        && sources
                            .iter()
                            .any(|s| s.page == k.page && (s.first..=s.last).contains(&k.line))
                })
                .map(|(i, _)| ('K', i));
            let mut matches = inputs.chain(constants);
            let (kind, i) = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            output.push_str(&format!("{kind}{}", i + 1));
            remaining = &remaining[len..];
        }
        output.push_str(remaining);
        Some(output)
    }

    pub(super) fn check(
        &self,
        index: usize,
        expression: Value,
        mut sources: Vec<Citation>,
    ) -> Option<Calculation> {
        let (id, arguments) = self.arguments(index)?;
        let inferred = expression.is_string();
        let expression = if let Some(text) = expression.as_str() {
            json!([self.bind_literal(text, arguments, &sources)?])
        } else {
            expression
        };
        let steps = expression.as_array()?;
        if !(1..=MAX_STEPS).contains(&steps.len()) {
            return None;
        }
        let mut intermediate: Vec<i64> = vec![];
        let mut referenced = BTreeSet::new();
        let mut bound = json!({"id":id});
        if inferred {
            bound["matched_literals"] = json!(true);
        }
        let mut has_source = false;
        let mut result = Value::Null;
        for (i, step) in steps.iter().enumerate() {
            let step = step.as_str()?;
            if step.len() > 128 {
                return None;
            }
            let mut number = |text: &str| {
                arithmetic::bound(text, |kind, slot| {
                    let at = slot.checked_sub(1)?;
                    let key = format!("{}{slot}", kind as char);
                    match kind {
                        b'A' => {
                            let value = arguments.get(at)?.as_i64()?;
                            bound[key] = json!(value);
                            Some(value)
                        }
                        b'K' => {
                            let k = self.constants.get(at)?;
                            if let Some(label) = &k.key
                                && !arguments.iter().any(|a| a.as_str() == Some(label.as_str()))
                            {
                                return None;
                            }
                            if !sources
                                .iter()
                                .any(|s| s.page == k.page && (s.first..=s.last).contains(&k.line))
                            {
                                if sources.len() == 8 {
                                    return None;
                                }
                                sources.push(Citation {
                                    page: k.page,
                                    first: k.line,
                                    last: k.line,
                                });
                            }
                            has_source = true;
                            bound[key] = json!([k.value, k.page, k.line, k.column]);
                            Some(k.value)
                        }
                        b'T' => {
                            let value = *intermediate.get(at)?;
                            referenced.insert(at);
                            bound[key] = json!(value);
                            Some(value)
                        }
                        _ => None,
                    }
                })
            };
            if let Some((op, left, right)) = [">=", "<=", "==", "!=", ">", "<"]
                .into_iter()
                .find_map(|op| {
                    let (left, right) = step.split_once(op)?;
                    Some((op, left, right))
                })
            {
                if i + 1 != steps.len() {
                    return None;
                }
                let (a, b) = (number(left)?, number(right)?);
                result = json!(match op {
                    ">=" => a >= b,
                    "<=" => a <= b,
                    "==" => a == b,
                    "!=" => a != b,
                    ">" => a > b,
                    _ => a < b,
                });
            } else {
                let value = number(step)?;
                intermediate.push(value);
                result = json!(value);
            }
        }
        // No forward links, cross-case links or disconnected filler steps.
        if !has_source || referenced.len() + 1 != steps.len() {
            return None;
        }
        Some(Calculation {
            index,
            expression,
            value: result,
            sources,
            bindings: Some(bound),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Book {
        let mut b = Book {
            rows: json!({
                "a":{"field_numbers":[1],"input":["blue",3]},
                "b":{"field_numbers":[2],"input":["green",5]}
            }),
            constants: vec![],
        };
        b.add_line(1, 4, r#"   "blue": {"units": 40},"#);
        b.add_line(1, 5, r#"   "green": {"units": 80},"#);
        b.add_line(2, 9, "cutoff = 125");
        b
    }

    #[test]
    fn keyed_rows_and_intermediate_results_are_local_to_one_check() {
        let b = catalog();
        let row = b.check(1, json!(["A2*K1", "T1//A2"]), vec![]).unwrap();
        assert_eq!(row.value, 40);
        let bindings = row.bindings.unwrap();
        assert_eq!(bindings["id"], "a");
        assert_eq!(bindings["T1"], 120);
        assert_eq!(bindings["K1"][1], 1);
        assert_eq!(row.sources[0].first, 4);
        assert_eq!(
            b.check(2, json!(["A2*K2", "T1>=K3"]), vec![])
                .unwrap()
                .value,
            true
        );
        assert_eq!(
            b.check(1, json!(["A2*K1", "T1>=K3"]), vec![])
                .unwrap()
                .value,
            false
        );
        for invalid in [
            json!(["K2*A2"]),
            json!(["3*K1"]),
            json!(["A1*K1"]),
            json!(["A3*K1"]),
            json!(["K1*B2"]),
            json!(["K0"]),
            json!(["K01"]),
            json!(["T1*K1"]),
            json!(["K1", "T2"]),
            json!(["K1", "K3"]),
            json!(["A2>=K1", "T1*K3"]),
            json!(["K1", "T1//(A2-A2)"]),
            json!(["A2+A2"]),
            json!(["K1", "T1", "T2", "T3", "T4", "T5", "T6"]),
            json!("K1+A2"),
        ] {
            assert!(b.check(1, invalid.clone(), vec![]).is_none(), "{invalid}");
        }
        assert!(b.check(3, json!(["K1"]), vec![]).is_none());
    }

    #[test]
    fn literal_matching_needs_a_single_location_and_a_current_case() {
        let mut b = catalog();
        let refs = || {
            vec![Citation {
                page: 1,
                first: 4,
                last: 5,
            }]
        };
        let row = b.check(1, json!("3*40"), refs()).unwrap();
        assert_eq!(row.expression, json!(["A2*K1"]));
        assert_eq!(row.value, 120);
        assert_eq!(row.bindings.unwrap()["matched_literals"], true);
        for invalid in ["5*40", "3*80", "3*125", "3*040", "3*40+999", "A2*40"] {
            assert!(b.check(1, json!(invalid), refs()).is_none(), "{invalid}");
        }
        b.add_line(1, 5, "factor=3");
        assert!(b.check(1, json!("3*40"), refs()).is_none());
    }

    #[test]
    fn decimal_token_positions_exclude_labels_strings_and_partial_numbers() {
        assert_eq!(
            numbers("k2=11 + 0.5 + 1_000 + 0x32 + 6e4 # 7"),
            vec![(4, 11)]
        );
        assert_eq!(numbers(r#""18" '20' 04 23"#), vec![(14, 23)]);
        let mut b = catalog();
        b.add_line(3, 4, r#""unused": 123"#);
        assert_eq!(b.constants.len(), 3);
        b.add_line(4, 5, &"3 + ".repeat(100));
        assert_eq!(b.constants.len(), MAX_CONSTANTS);
    }
}
