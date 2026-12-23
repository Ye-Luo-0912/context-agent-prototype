//! Optional evidence links and conditional counterexamples. Recognize only
//! a small source shape. Never load a module, execute a file or borrow a
//! number from the disputed claim itself.
use super::*;
use agent_contracts::schema_profile::parse_arguments_strict;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_LINKS: usize = 8;
const MAX_BYTES: usize = 1152;

fn ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 48
        && !s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

// A numbered whole native page with exactly one conventional definition.
// Links are hints. More complex layouts simply keep the ordinary review.
struct Page<'a> {
    path: &'a str,
    lines: Vec<&'a str>,
    def: usize,
    name: &'a str,
    args: Vec<&'a str>,
}

impl<'a> Page<'a> {
    fn read(output: &'a agent_contracts::ToolOutput, w: &'a FileBodyWindow) -> Option<Self> {
        if !w.covers_file
            || w.start_line != Some(1)
            || !w.path.ends_with(".py")
            || w.path.len() > 128
            || w.end_line? > 128
        {
            return None;
        }
        let mut lines = vec![""];
        let mut def = None;
        let mut raw = output.model_content.lines().skip(1);
        for n in 1..=w.end_line? {
            let (label, body) = raw.next()?.split_once(" | ")?;
            if label.trim().parse::<u32>().ok()? != n
                || body.len() > 512
                || body.contains(['\\', '\t', '#', ';'])
                || body.contains("\"\"\"")
                || body.contains("'''")
            {
                return None;
            }
            if body.starts_with("def ") {
                if def.is_some() {
                    return None;
                }
                def = Some(n as usize);
            } else if !body.is_empty()
                && if def.is_some() {
                    !body.starts_with("    ")
                } else {
                    !body.starts_with("from ")
                }
            {
                return None;
            }
            lines.push(body);
        }
        let def = def?;
        let (name, args) = lines[def]
            .strip_prefix("def ")?
            .strip_suffix("):")?
            .split_once('(')?;
        let args: Vec<_> = args.split(',').map(str::trim).collect();
        if !ident(name)
            || args.len() > 16
            || args
                .iter()
                .enumerate()
                .any(|(i, v)| !ident(v) || args[..i].contains(v))
        {
            return None;
        }
        Some(Self {
            path: &w.path,
            lines,
            def,
            name,
            args,
        })
    }

    fn fields(&self) -> Option<(usize, BTreeMap<String, String>)> {
        let n = self
            .lines
            .iter()
            .rposition(|s| s.starts_with("    return "))?;
        if self.lines.len() - n > 4
            || self.lines[n + 1..]
                .iter()
                .any(|s| !s.is_empty() && !s.starts_with("        "))
        {
            return None;
        }
        let statement = self.lines[n..].join(" ");
        let text = statement.trim_end().strip_prefix("    return ")?;
        let (body, pair) = if let Some(d) = text.strip_prefix("dict(") {
            (d.strip_suffix(')')?, '=')
        } else {
            (text.strip_prefix('{')?.strip_suffix('}')?, ':')
        };
        let mut out = BTreeMap::new();
        let mut depth = 0usize;
        let mut start = 0;
        for (pos, c) in body
            .char_indices()
            .chain(std::iter::once((body.len(), ',')))
        {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.checked_sub(1)?,
                ',' if depth == 0 => {
                    let (key, expr) = body[start..pos].trim().split_once(pair)?;
                    let key = key.trim();
                    let key = if pair == ':' {
                        key.strip_prefix('"')?.strip_suffix('"')?
                    } else {
                        key
                    };
                    if !ident(key) || out.insert(key.to_owned(), expr.trim().to_owned()).is_some() {
                        return None;
                    }
                    start = pos + 1;
                }
                _ => {}
            }
        }
        (depth == 0).then_some((n, out))
    }

    fn assignment(&self, key: &str) -> Option<(usize, &str)> {
        let mut matches = self.lines.iter().enumerate().filter_map(|(n, line)| {
            let (names, expr) = line.strip_prefix("    ")?.split_once(" = ")?;
            let fields: Vec<_> = names.split(',').map(str::trim).collect();
            (fields.iter().all(|v| ident(v)) && fields.contains(&key)).then_some((n, expr))
        });
        let hit = matches.next()?;
        matches.next().is_none().then_some(hit)
    }

    // Source links are also useful for complex branches, but an early
    // return or a reassignment can invalidate a later expression. Never
    // use that kind of entry to take a field out of the draft.
    fn straight_line(&self, result: usize) -> bool {
        let mut bound = self
            .args
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>();
        for line in &self.lines[self.def + 1..result] {
            if line.is_empty() {
                continue;
            }
            let Some((lhs, rhs)) = line.strip_prefix("    ").and_then(|s| s.split_once(" = "))
            else {
                return false;
            };
            if rhs.is_empty()
                || lhs.starts_with(' ')
                || !lhs
                    .split(',')
                    .map(str::trim)
                    .all(|n| ident(n) && bound.insert(n))
            {
                return false;
            }
        }
        true
    }

    fn imports(&self, other: &Self) -> bool {
        let Some(path) = other.path.strip_suffix(".py") else {
            return false;
        };
        let module = path.replace('/', ".");
        let line = format!("from {module} import {}", other.name);
        let mut declarations = self.lines[..self.def]
            .iter()
            .filter(|s| s.split_whitespace().last() == Some(other.name));
        declarations.next().is_some_and(|s| *s == line) && declarations.next().is_none()
    }
}

#[derive(Clone)]
struct Operand {
    value: Value,
    origin: &'static str,
}
type Bindings = BTreeMap<String, Operand>;

#[derive(Clone)]
struct Predicate {
    index: usize,
    case: String,
    field: String,
    address: String,
    condition: String,
    inputs: Value,
    holds: bool,
    conditional: Option<i64>,
    left: i64,
    right: i64,
}

impl Predicate {
    fn comparison_row(&self) -> Value {
        json!([
            self.index,
            self.case,
            self.field,
            self.address,
            self.condition,
            self.inputs,
            self.holds,
            self.left,
            self.right,
            self.conditional
        ])
    }

    fn independent(&self) -> bool {
        self.conditional.is_some()
            && self.inputs.as_object().is_some_and(|m| {
                !m.is_empty() && m.values().all(|v| v[0] == "computed" || v[0] == "input")
            })
    }

    fn same_rule(&self, other: &Self) -> bool {
        self.independent()
            && other.independent()
            && self.address == other.address
            && self.field == other.field
            && self.condition == other.condition
    }
}

fn integer(text: &str, vars: &Bindings, used: &mut Bindings) -> Option<i64> {
    let mut expanded = String::new();
    let mut token = String::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_alphanumeric() || c == '_' {
            token.push(c);
            continue;
        }
        if !token.is_empty() {
            if ident(&token) {
                let v = vars.get(&token)?;
                let n = v.value.as_i64()?;
                expanded.push_str(&format!("({n})"));
                used.insert(token.clone(), v.clone());
            } else {
                if !token.bytes().all(|b| b.is_ascii_digit())
                    || token.len() > 1 && token.starts_with('0')
                {
                    return None;
                }
                expanded.push_str(&token);
            }
            token.clear();
        }
        if !matches!(c, ' ' | '-' | '+' | '*' | '/' | '(' | ')') {
            return None;
        }
        expanded.push(c);
        if expanded.len() > 128 {
            return None;
        }
    }
    arithmetic::calculate(&expanded)
}

fn predicate(text: &str, vars: &Bindings, used: &mut Bindings) -> Option<bool> {
    let mut parts = text.split_whitespace();
    let key = parts.next()?;
    let binding = vars.get(key)?;
    used.insert(key.into(), binding.clone());
    let Some(op) = parts.next() else {
        return binding.value.as_bool();
    };
    let rhs = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if matches!(op, "==" | "!=") && rhs.starts_with('"') {
        let literal = rhs.strip_prefix('"')?.strip_suffix('"')?;
        if !ident(literal) {
            return None;
        }
        return Some((binding.value.as_str()? == literal) == (op == "=="));
    }
    let a = binding.value.as_i64()?;
    let b = rhs.parse::<i64>().ok()?;
    Some(match op {
        "==" => a == b,
        "!=" => a != b,
        ">" => a > b,
        ">=" => a >= b,
        "<" => a < b,
        "<=" => a <= b,
        _ => return None,
    })
}

// Only one literal choice between integer constants inside a plain
// arithmetic statement. Conditional conclusions never imply reachability.
fn inspect(text: &str, vars: &Bindings) -> Option<(String, bool, Option<i64>, Value)> {
    let mut used = Bindings::new();
    let (condition, holds, value) =
        if let Some(guard) = text.strip_prefix("if ").and_then(|s| s.strip_suffix(':')) {
            (guard, predicate(guard, vars, &mut used)?, None)
        } else {
            let (left, rest) = text.split_once(" if ")?;
            let (guard, tail) = rest.split_once(" else ")?;
            let (prefix, a) = left.rsplit_once('(')?;
            let (b, suffix) = tail.split_once(')')?;
            let (a, b) = (a.trim().parse::<i64>().ok()?, b.trim().parse::<i64>().ok()?);
            let yes = predicate(guard, vars, &mut used)?;
            let reduced = format!("{prefix}({}){suffix}", if yes { a } else { b });
            (guard, yes, Some(integer(&reduced, vars, &mut used)?))
        };
    let inputs: BTreeMap<_, _> = used
        .into_iter()
        .map(|(n, v)| (n, json!([v.origin, v.value])))
        .collect();
    Some((condition.to_owned(), holds, value, json!(inputs)))
}

pub(super) struct Association {
    fields: usize,
    straight_line: bool,
    links: Vec<Value>,
    tests: Vec<Predicate>,
    results: Vec<Value>,
}

impl EvidenceReview {
    /// Only for a single parent request with both original comparison and
    /// complete checks already admitted. Keep the two original values in
    /// peer_comparison, and leave the stored draft and its digest untouched.
    pub(in crate::actor) fn reopened_draft(
        &self,
        input: &ModelInput,
    ) -> Option<(Value, Vec<usize>)> {
        let (_, basis) = self.started.as_ref()?;
        let draft = peer::proposal(&input.turn_frame)?;
        let ReviewReport::Full(comparison) = self.report.as_ref()? else {
            return None;
        };
        if !basis.is_derivation() || ContentDigest::sha256_bytes(draft.as_bytes()) != basis.digest {
            return None;
        }
        let links = self.links.as_ref()?;
        let (report, count) = links.render();
        if count == 0
            || count != links.results.len()
            || !input.current_state_frame.contains(&report)
            || !input
                .current_state_frame
                .contains(&peer::advice(&comparison.text))
        {
            return None;
        }
        links.reopen(draft, &comparison.text)
    }

    pub(in crate::actor) fn field_links(&self) -> Option<ModelMessage> {
        if !self.started.as_ref()?.1.is_peer() {
            return None;
        }
        self.links.as_ref()?.links()
    }
}

fn supported(value: &Value) -> bool {
    value.is_boolean() || value.as_i64().is_some() || value.as_str().is_some_and(ident)
}

// A simple helper that assigns integers, then returns names or arithmetic.
// Its inputs must come from the question, never from either candidate.
// This is bounded expression substitution, not a Python interpreter.
fn intermediate(page: &Page<'_>, inputs: Vec<&Operand>) -> Option<Vec<i64>> {
    let mut values = Bindings::new();
    for (key, source) in page.args.iter().zip(inputs) {
        if source.origin != "input" || source.value.as_i64().is_none() {
            return None;
        }
        values.insert((*key).to_owned(), source.clone());
    }
    let mut result = None;
    for text in page.lines[page.def + 1..]
        .iter()
        .filter(|s| !s.trim().is_empty())
    {
        if result.is_some() || values.len() > 24 {
            return None;
        }
        let statement = text.strip_prefix("    ")?;
        if let Some(body) = statement.strip_prefix("return ") {
            result = Some(
                body.split(',')
                    .map(|s| {
                        let expr = s.trim();
                        if ident(expr) {
                            values.get(expr)?.value.as_i64()
                        } else {
                            integer(expr, &values, &mut Bindings::new())
                        }
                    })
                    .collect::<Option<Vec<_>>>()?,
            );
        } else {
            let (name, expr) = statement.split_once(" = ")?;
            if !ident(name) || values.contains_key(name) {
                return None;
            }
            let n = integer(expr, &values, &mut Bindings::new())?;
            values.insert(
                name.into(),
                Operand {
                    origin: "computed",
                    value: json!(n),
                },
            );
        }
    }
    result
}

fn corresponding<'a>(
    call: &str,
    entry: &Page<'_>,
    pages: &'a [Page<'a>],
) -> Option<(&'a Page<'a>, Vec<String>)> {
    let (func, args) = call.strip_suffix(')')?.split_once('(')?;
    if !ident(func) || entry.args.contains(&func) || entry.assignment(func).is_some() {
        return None;
    }
    let mut found = pages.iter().filter(|p| p.name == func && entry.imports(p));
    let page = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let args: Vec<_> = args.split(',').map(|s| s.trim().to_owned()).collect();
    (page.args.len() == args.len()).then_some((page, args))
}

fn bind_intermediates(entry: &Page<'_>, pages: &[Page<'_>], bindings: &mut Bindings) {
    for line in &entry.lines[entry.def + 1..] {
        let Some((lhs, call)) = line.strip_prefix("    ").and_then(|s| s.split_once(" = ")) else {
            continue;
        };
        let names: Vec<_> = lhs.split(',').map(str::trim).collect();
        if names.iter().any(|name| {
            !ident(name) || bindings.contains_key(*name) || entry.assignment(name).is_none()
        }) {
            continue;
        }
        let Some((helper, args)) = corresponding(call, entry, pages) else {
            continue;
        };
        let Some(inputs) = args
            .iter()
            .map(|v| bindings.get(v))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let Some(results) = intermediate(helper, inputs) else {
            continue;
        };
        if names.len() != results.len() {
            continue;
        }
        for (name, value) in names.into_iter().zip(results) {
            bindings.insert(
                name.into(),
                Operand {
                    origin: "computed",
                    value: json!(value),
                },
            );
        }
    }
}

type Rule = (String, String, Bindings);

fn locate(
    expr: &str,
    entry: &Page<'_>,
    pages: &[Page<'_>],
    vars: &Bindings,
) -> (Vec<String>, Vec<Rule>) {
    let mut addresses = vec![];
    let mut premises = vec![];
    for word in expr
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|s| ident(s))
        .take(8)
    {
        let (term, whole) = if let Some((line, value)) = entry.assignment(word) {
            let at = format!("{}:{line}", entry.path);
            // A subexpression (e.g. the tax in subtotal + tax) can be
            // linked but cannot disprove the entire field's numeric value.
            let whole = expr == word
                && entry.lines[line]
                    .trim_start()
                    .split_once(" = ")
                    .is_some_and(|(lhs, _)| lhs == word);
            if whole && value.contains(" if ") {
                premises.push((at.clone(), value.to_owned(), vars.clone()));
            }
            addresses.push(at);
            (value, whole)
        } else {
            (expr, true)
        };
        let Some((page, args)) = corresponding(term, entry, pages) else {
            continue;
        };
        let bound: Bindings = page
            .args
            .iter()
            .zip(args)
            .filter_map(|(key, arg)| vars.get(&arg).map(|v| ((*key).to_owned(), v.clone())))
            .collect();
        let mut simple = true;
        for (n, s) in page.lines.iter().enumerate().skip(page.def + 1) {
            if s.trim().is_empty() {
                continue;
            }
            let at = format!("{}:{n}", page.path);
            if s.starts_with("    if ") {
                addresses.push(at.clone());
                premises.push((at, s.trim().to_owned(), bound.clone()));
            } else if s.trim().starts_with("return ") {
                addresses.push(at.clone());
                if whole && simple && s.starts_with("    return ") && s.contains(" if ") {
                    premises.push((at, s.trim()[7..].to_owned(), bound.clone()));
                }
            }
            simple = false;
        }
    }
    let mut seen = std::collections::HashSet::new();
    addresses.retain(|a| seen.insert(a.clone()));
    addresses.truncate(5);
    (addresses, premises)
}

impl Association {
    pub(super) fn collect(
        frame: &TurnFrame,
        basis: &ReviewBasis,
        targets: &[String],
        other: &str,
    ) -> Option<Self> {
        let question = &frame.user_message;
        let draft = peer::proposal(frame)?;
        let inputs = derivation::input_rows(question, draft, targets)?;
        let (left, right) = (
            parse_arguments_strict(draft).ok()?,
            parse_arguments_strict(peer::json_body(other)).ok()?,
        );
        let mut windows = basis.pages();
        let mut pages = vec![];
        for step in &frame.steps {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = step
            else {
                continue;
            };
            let window = windows.next()?;
            if admitted_file_window(output, facts).as_ref() != Some(window)
                || output.artifact_ref.is_some()
            {
                return None;
            }
            if let Some(page) = Page::read(output, window) {
                pages.push(page);
            }
        }
        if windows.next().is_some() {
            return None;
        }
        let mut entries = pages.iter().filter(|page| {
            question
                .match_indices(&format!("{}: {}", page.path, page.name))
                .any(|(start, s)| {
                    let end = start + s.len();
                    question[..start]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !c.is_alphanumeric() && !"_/.-".contains(c))
                        && question[end..]
                            .chars()
                            .next()
                            .is_none_or(|c| !c.is_alphanumeric() && c != '_')
                })
        });
        let entry = entries.next()?;
        if entries.next().is_some() {
            return None;
        }
        let (line, fields) = entry.fields()?;
        let mut links = vec![];
        let mut routes = Vec::new();
        let mut tests = vec![];
        for (i, path) in targets.iter().enumerate().take(MAX_LINKS) {
            let index = i + 1;
            let (record, key) = path.rsplit_once('/')?;
            let Some(term) = fields.get(key) else {
                continue;
            };
            let Some((id, row)) = inputs.as_object()?.iter().find(|(_, v)| {
                v["field_numbers"]
                    .as_array()
                    .is_some_and(|ns| ns.contains(&json!(index)))
            }) else {
                continue;
            };
            let args = row["input"].as_array()?;
            if entry.args.len() != args.len() {
                continue;
            }
            let mut vars: Bindings = entry
                .args
                .iter()
                .zip(args)
                .filter(|(key, value)| supported(value) && entry.assignment(key).is_none())
                .map(|(key, value)| {
                    (
                        (*key).to_owned(),
                        Operand {
                            value: value.clone(),
                            origin: "input",
                        },
                    )
                })
                .collect();
            bind_intermediates(entry, &pages, &mut vars);
            // Shared sibling values remain assumptions. Never take the
            // disputed number itself as a premise or reuse another case.
            let a = left.pointer(record)?.as_object()?;
            let b = right.pointer(record)?.as_object()?;
            for (s, alias) in &fields {
                if s == key
                    || vars.contains_key(alias)
                    || !ident(alias)
                    || entry.args.contains(&alias.as_str())
                {
                    continue;
                }
                if let Some(value) = a.get(s)
                    && supported(value)
                    && b.get(s) == Some(value)
                    && fields.values().filter(|v| *v == alias).count() == 1
                {
                    vars.insert(
                        alias.clone(),
                        Operand {
                            value: value.clone(),
                            origin: "shared",
                        },
                    );
                }
            }
            let (locations, rules) = locate(term, entry, &pages, &vars);
            let route = if let Some(existing) = routes.iter().position(|r| r == &locations) {
                existing + 1
            } else {
                routes.push(locations);
                routes.len()
            };
            links.push(json!([index, id, route]));
            let (Some(x), Some(y)) = (a.get(key)?.as_i64(), b.get(key)?.as_i64()) else {
                continue;
            };
            for (address, text, env) in rules {
                if tests.len() >= MAX_LINKS {
                    break;
                }
                let Some((condition, holds, conditional, inputs)) = inspect(&text, &env) else {
                    continue;
                };
                tests.push(Predicate {
                    index,
                    case: id.clone(),
                    field: key.to_owned(),
                    address,
                    condition,
                    inputs,
                    holds,
                    conditional,
                    left: x,
                    right: y,
                });
                break;
            }
        }
        if links.is_empty() {
            return None;
        }
        links.insert(
            0,
            json!({"return":format!("{}:{line}",entry.path),"routes":routes}),
        );
        Some(Self {
            fields: targets.len(),
            straight_line: entry.straight_line(line),
            links,
            tests,
            results: vec![],
        })
    }

    pub(super) fn links(&self) -> Option<ModelMessage> {
        let text = json!({"scope":"read pages only, possible dependencies, not coverage",
            "columns":["difference number","input id","route (1-based)"],"links":self.links})
        .to_string();
        if text.len() > MAX_BYTES {
            return None;
        }
        let mut m = ModelMessage::user(text);
        m.name = Some("evidence_links".into());
        Some(m)
    }

    // Give one selection to a reusable rule. Conditions with shared
    // assumptions or no numeric implication stay individual choices.
    fn groups(&self) -> Vec<Vec<&Predicate>> {
        let mut groups: Vec<Vec<&Predicate>> = Vec::new();
        for t in &self.tests {
            if let Some(group) = groups.iter_mut().find(|g| g[0].same_rule(t)) {
                group.push(t);
            } else {
                groups.push(vec![t]);
            }
        }
        groups
    }

    pub(super) fn menu(&self) -> Option<Value> {
        if self.tests.is_empty() {
            return None;
        }
        Some(Value::Array(
            self.groups()
                .iter()
                .enumerate()
                .map(|(i, group)| {
                    let first = group[0];
                    let rows: Vec<_> = group
                        .iter()
                        .map(|t| json!([t.index, t.inputs, [t.left, t.right]]))
                        .collect();
                    json!([i + 1, first.address, first.condition, rows])
                })
                .collect(),
        ))
    }

    pub(super) fn finish(&mut self, text: &str) {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Selection {
            tests: Vec<(usize, bool)>,
        }
        let Some(selection) = parse_arguments_strict(peer::json_body(text))
            .ok()
            .and_then(|v| serde_json::from_value::<Selection>(v).ok())
        else {
            return;
        };
        let groups = self.groups();
        let mut seen = std::collections::BTreeSet::new();
        if selection.tests.len() > 3
            || selection
                .tests
                .iter()
                .any(|(id, _)| !seen.insert(*id) || !(1..=groups.len()).contains(id))
        {
            return;
        }
        let mut results = Vec::new();
        // Prefer the requested cases if the advisory must be shortened.
        let selected = selection
            .tests
            .iter()
            .map(|(id, p)| (groups[id - 1][0], Some(*p)));
        let related = selection
            .tests
            .iter()
            .flat_map(|(id, _)| groups[id - 1].iter().skip(1).map(|t| (*t, None)));
        for (t, prediction) in selected.chain(related) {
            let mut witness = json!({"difference":t.index,"case":t.case,"field":t.field,
                "line":t.address,"condition":t.condition,"premises":t.inputs,"predicted":prediction,"holds":t.holds});
            if let Some(v) = t.conditional {
                witness["implied"] = json!(v);
                witness["conflicts"] = json!(match (v == t.left, v == t.right) {
                    (true, false) => "peer",
                    (false, true) => "draft",
                    (false, false) => "both",
                    _ => "neither",
                });
            }
            results.push(witness);
        }
        self.results = results;
    }

    pub(super) fn report(&self) -> ModelMessage {
        self.render().0
    }

    fn reopen(&self, draft: &str, comparison: &str) -> Option<(Value, Vec<usize>)> {
        let peer = parse_arguments_strict(comparison).ok()?;
        let differences = peer["numeric_differences"].as_array()?;
        if !self.straight_line
            || peer["omitted"] != 0
            || peer["other_differences"] != false
            || differences.len() != self.fields
        {
            return None;
        }
        let mut remainder = parse_arguments_strict(draft).ok()?;
        let mut reopened = Vec::new();
        for row in &self.results {
            let n = usize::try_from(row["difference"].as_u64()?).ok()?;
            let test = self.tests.iter().find(|t| t.index == n)?;
            // If either candidate is consistent, keep the ordinary comparison.
            // Changing the shape of the draft can disturb unrelated fields.
            if !test.independent()
                || test.conditional == Some(test.left)
                || test.conditional == Some(test.right)
            {
                continue;
            }
            let difference = differences.get(n.checked_sub(1)?)?;
            let (record, key) = difference[0].as_str()?.rsplit_once('/')?;
            if key != test.field || difference[1] != test.left || difference[2] != test.right {
                return None;
            }
            let previous = remainder
                .pointer_mut(record)?
                .as_object_mut()?
                .remove(key)?;
            if previous != test.left {
                return None;
            }
            reopened.push(n);
        }
        reopened.sort_unstable();
        (!reopened.is_empty()).then_some((remainder, reopened))
    }

    /// Rebuild from the provisional answer, never from a prior projection.
    /// A removed value must remain recoverable from its own comparison row.
    pub(super) fn focused(
        &self,
        draft: &str,
        targets: &[String],
        indices: &[usize],
        include_related: bool,
    ) -> Option<Vec<ModelMessage>> {
        if !self.straight_line || indices.is_empty() {
            return None;
        }
        let mut remainder = parse_arguments_strict(draft).ok()?;
        let remove = |draft: &mut Value, t: &Predicate| {
            let (record, key) = targets.get(t.index.checked_sub(1)?)?.rsplit_once('/')?;
            let value = draft.pointer_mut(record)?.as_object_mut()?.remove(key)?;
            (key == t.field && value == t.left).then_some(())
        };
        let mut checks = Vec::new();
        for &index in indices {
            let t = self.tests.iter().find(|row| row.index == index)?;
            if !t.independent()
                || t.conditional == Some(t.left)
                || t.conditional == Some(t.right)
                || !self
                    .results
                    .iter()
                    .any(|r| r["difference"] == index && r["conflicts"] == "both")
            {
                return None;
            }
            remove(&mut remainder, t)?;
            checks.push(t.comparison_row());
        }
        let render = |remainder: &Value, related: Vec<Value>| {
            let mut data = json!({
                "check":"Verify each missing field against its original rule, inputs and units. In checks both values conflict if the rule applies. In related only the draft conflicts. Preserve supported fields and return the complete requested answer.",
                "columns":["difference","case","field","line","condition","premises","holds","draft","peer","if_applicable"],
                "checks":checks,"draft_remainder":remainder
            });
            if !related.is_empty() {
                data["related"] = Value::Array(related);
            }
            let content = data.to_string();
            (content.len() <= 2048).then(|| {
                let mut message = ModelMessage::user(content);
                message.name = Some("review_focus".into());
                message
            })
        };
        let essential = render(&remainder, vec![]);
        let mut options = Vec::new();
        // The first decision must already have opened at least one two-sided
        // conflict. Keep the other checked contradictions together only on
        // an implicit follow-up. Never widen an explicit field selection.
        if include_related {
            let mut related = Vec::new();
            for t in &self.tests {
                if t.independent()
                    && t.conditional == Some(t.right)
                    && t.left != t.right
                    && self
                        .results
                        .iter()
                        .any(|r| r["difference"] == t.index && r["conflicts"] == "draft")
                {
                    remove(&mut remainder, t)?;
                    related.push(t.comparison_row());
                }
            }
            if !related.is_empty() {
                options.extend(render(&remainder, related));
            }
        }
        options.extend(essential);
        (!options.is_empty()).then_some(options)
    }

    fn render(&self) -> (ModelMessage, usize) {
        let mut rows = self.results.as_slice();
        loop {
            let mut rules = Vec::new();
            let mut tests = Vec::new();
            for row in rows {
                let mut inputs = Vec::new();
                let mut values = Vec::new();
                if let Some(map) = row["premises"].as_object() {
                    for (key, operand) in map {
                        inputs.push(json!([key, operand[0]]));
                        values.push(&operand[1]);
                    }
                }
                let rule = json!([row["field"], row["line"], row["condition"], inputs]);
                let index = if let Some(i) = rules.iter().position(|r| *r == rule) {
                    i + 1
                } else {
                    rules.push(rule);
                    rules.len()
                };
                tests.push(json!([
                    row["difference"],
                    row["case"],
                    index,
                    values,
                    row["predicted"],
                    row["holds"],
                    row["implied"],
                    row["conflicts"]
                ]));
            }
            let text=json!({
                "conditional_only":"Check units and reachability. Shared premises are assumptions. A null prediction marks a separate application of a selected rule. If both values conflict, recheck the implied value.",
                "rules":rules,"columns":["difference","case","rule","inputs","prediction","holds","implied","conflicts"],
                "tests":tests,"eligible":self.tests.len(),"untested":self.fields-rows.len()}).to_string();
            if serde_json::to_string(&text).is_ok_and(|s| s.len() <= MAX_BYTES) || rows.is_empty() {
                let mut m = ModelMessage::user(text);
                m.name = Some("challenge_review".into());
                return (m, rows.len());
            }
            rows = &rows[..rows.len() - 1];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(value: Value) -> Operand {
        Operand {
            origin: "input",
            value,
        }
    }

    #[test]
    fn exact_integer_rule_needs_every_premise_and_never_calls_code() {
        let mut vars = Bindings::from([
            ("count".into(), input(json!(6))),
            ("weight".into(), input(json!(19))),
            ("region".into(), input(json!("west"))),
        ]);
        let rule = "weight * count - (13 if count >= 6 else 2)";
        let (_, holds, value, _) = inspect(rule, &vars).unwrap();
        assert!(holds);
        assert_eq!(value, Some(101));
        assert_eq!(inspect("if region == \"east\":", &vars).unwrap().2, None);
        for invalid in [
            "run(count) + (3 if count > 1 else 0)",
            "weight // 0 + (3 if count > 1 else 0)",
            "weight + (1 if count > 2 and weight > 0 else 3)",
            "weight + (1 if count > 2 else variable)",
            "if missing:",
            "weight * 9223372036854775807 + (3 if count > 1 else 0)",
        ] {
            assert!(inspect(invalid, &vars).is_none(), "{invalid}");
        }
        vars.remove("weight");
        assert!(inspect(rule, &vars).is_none());
    }

    #[test]
    fn helper_arithmetic_cannot_use_guesses_or_overwrite_inputs() {
        let helper = Page {
            path: "units.py",
            name: "scale",
            args: vec!["n"],
            def: 1,
            lines: vec![
                "",
                "def scale(n):",
                "    lots = (n + 4) // 5",
                "    return lots, lots * 10",
            ],
        };
        let value = input(json!(11));
        assert_eq!(intermediate(&helper, vec![&value]), Some(vec![3, 30]));
        let guess = Operand {
            origin: "shared",
            value: json!(11),
        };
        assert!(intermediate(&helper, vec![&guess]).is_none());
        let mut bad = helper;
        bad.lines[2] = "    n = n + 4";
        assert!(intermediate(&bad, vec![&value]).is_none());
    }

    #[test]
    fn a_related_component_does_not_determine_the_total() {
        let module = Page {
            path: "rates.py",
            name: "tax",
            args: vec!["n"],
            def: 1,
            lines: vec!["", "def tax(n):", "    return 5*n + (4 if n > 2 else 1)"],
        };
        let mut entry = Page {
            path: "main.py",
            name: "bill",
            args: vec!["n"],
            def: 2,
            lines: vec![
                "",
                "from rates import tax",
                "def bill(n):",
                "    fee = tax(n)",
                "    return dict(total=n+fee)",
            ],
        };
        let vars = Bindings::from([("n".into(), input(json!(3)))]);
        let pages = [module];
        let (links, tests) = locate("n+fee", &entry, &pages, &vars);
        assert!(links.iter().any(|s| s == "rates.py:2"));
        assert!(tests.is_empty());
        assert_eq!(locate("fee", &entry, &pages, &vars).1.len(), 1);
        entry.lines[0] = "from shadow import tax";
        assert!(locate("fee", &entry, &pages, &vars).1.is_empty());
    }

    #[test]
    fn opening_fields_requires_an_unambiguous_independent_contradiction() {
        let mut page = Page {
            path: "x.py",
            name: "total",
            args: vec!["n"],
            def: 1,
            lines: vec![
                "",
                "def total(n):",
                "    x = n + 1",
                "    return dict(due=x)",
            ],
        };
        assert!(page.straight_line(3));
        for line in [
            "    if n:",
            "    n = 8",
            "    return dict(due=n)",
            "        x = n",
        ] {
            page.lines[2] = line;
            assert!(!page.straight_line(3));
        }
        let mut plan = Association {
            fields: 1,
            straight_line: true,
            links: vec![],
            results: vec![],
            tests: vec![Predicate {
                index: 1,
                case: "a".into(),
                field: "due".into(),
                address: "x.py:2".into(),
                condition: "n > 0".into(),
                inputs: json!({"n":["input",4]}),
                holds: true,
                conditional: Some(5),
                left: 6,
                right: 3,
            }],
        };
        let draft = r#"{"rows":[{"due":6,"unit":"s"}]}"#;
        let comparison = json!({"numeric_differences":[["/rows/0/due",6,3]],"omitted":0,"other_differences":false});
        let view = |plan: &Association| plan.reopen(draft, &comparison.to_string());
        assert!(view(&plan).is_none());
        plan.finish(r#"{"tests":[[1,false]]}"#);
        assert_eq!(view(&plan), Some((json!({"rows":[{"unit":"s"}]}), vec![1])));
        for key in ["omitted", "other_differences"] {
            let mut invalid = comparison.clone();
            invalid[key] = if key == "omitted" {
                json!(1)
            } else {
                json!(true)
            };
            assert!(plan.reopen(draft, &invalid.to_string()).is_none());
        }
        plan.straight_line = false;
        assert!(view(&plan).is_none());
        plan.straight_line = true;
        plan.tests[0].inputs = json!({"n":["shared",4]});
        assert!(view(&plan).is_none());
        plan.tests[0].inputs = json!({"n":["computed",4]});
        for value in [Some(6), Some(3), None] {
            plan.tests[0].conditional = value;
            assert!(view(&plan).is_none());
        }
    }

    #[test]
    fn invalid_or_duplicate_choices_abstain_and_prediction_cannot_set_result() {
        let mut plan = Association {
            fields: 3,
            straight_line: true,
            links: vec![],
            results: vec![],
            tests: vec![Predicate {
                index: 1,
                case: "sale".into(),
                field: "amount".into(),
                address: "x.py:1".into(),
                condition: "n > 3".into(),
                inputs: json!({}),
                holds: true,
                conditional: Some(28),
                left: 27,
                right: 29,
            }],
        };
        for text in [
            r#"{"tests":[]}"#,
            r#"{"tests":[[2,false]]}"#,
            r#"{"tests":[[1,false],[1,true]]}"#,
            r#"{"tests":[[1,"true"]]}"#,
            r#"{"tests":[[1,true]],"value":45}"#,
        ] {
            plan.finish(text);
            assert!(plan.results.is_empty());
        }
        plan.finish(r#"{"tests":[[1,false]]}"#);
        assert_eq!(plan.results[0]["holds"], true);
        assert_eq!(plan.results[0]["conflicts"], "both");
        assert_eq!(plan.results[0]["implied"], 28);
        assert_eq!(
            serde_json::from_str::<Value>(&plan.report().content).unwrap()["untested"],
            2
        );
    }
}
