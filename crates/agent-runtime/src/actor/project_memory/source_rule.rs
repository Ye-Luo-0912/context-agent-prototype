//! Read-only recognition of a deliberately small integer pipeline.
//! Only whole, version-bound pages may enter. No module loading or Python
//! execution. A recognized formula remains a conditional interpretation.
use agent_contracts::{IntegerStep, MAX_TASK_NOTE_SOURCES, RuleExample, RuleStep, TaskNotePlan};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Pages = BTreeMap<String, String>;
const MAX_STEPS: usize = 8;
const MAX_FILE_BYTES: usize = 8192;
const MAX_LINES: usize = 128;

#[derive(Clone, Debug)]
struct Located {
    step: RuleStep,
    path: String,
    line: usize,
}

#[derive(Debug)]
pub(super) struct Trace {
    pub entry: String,
    pub function: String,
    pub paths: Vec<String>,
    pub early: Option<i64>,
    steps: Vec<Located>,
}

impl Trace {
    pub fn locations(&self) -> Vec<String> {
        self.steps
            .iter()
            .map(|s| format!("{}:{}", s.path, s.line))
            .collect()
    }

    pub fn same_operations(&self, plan: &TaskNotePlan) -> bool {
        matches!(plan, TaskNotePlan::Rule{if_true,steps,..}
            if *if_true==self.early && self.steps.iter().map(|s|&s.step).eq(steps.iter()))
    }

    pub fn plan(&self, input_unit: &str, output_unit: &str) -> TaskNotePlan {
        TaskNotePlan::Rule {
            input_unit: input_unit.into(),
            output_unit: output_unit.into(),
            if_true: self.early,
            steps: self.steps.iter().map(|s| s.step).collect(),
            examples: Vec::new(),
            applies_when: format!(
                "The input maps to {} in {} with the same units and flag semantics.",
                self.function, self.entry
            ),
        }
    }

    /// Build probes from the formula only. Neither task input values nor
    /// model answers are copied to a proposed reusable example.
    pub fn probes(&self) -> Vec<i64> {
        let mut values = BTreeSet::from([0, 1, 2]);
        for (i, s) in self.steps.iter().enumerate() {
            let Some(n) = s.step.by.checked_abs() else {
                continue;
            };
            let mut x = n;
            for index in (0..=i).rev() {
                for dx in [-1i64, 0, 1] {
                    if let Some(v) = x.checked_add(dx).filter(|n| *n >= 0) {
                        values.insert(v);
                    }
                }
                let Some(prev) = index.checked_sub(1).map(|j| self.steps[j].step) else {
                    break;
                };
                let Some(v) = (match prev.op {
                    IntegerStep::Add => x.checked_sub(prev.by),
                    IntegerStep::Sub => x.checked_add(prev.by),
                    IntegerStep::Mul => x.checked_div(prev.by),
                    IntegerStep::CeilDiv | IntegerStep::FloorDiv => x.checked_mul(prev.by),
                    IntegerStep::Min | IntegerStep::Max => Some(x),
                }) else {
                    break;
                };
                x = v;
            }
        }
        values.into_iter().collect()
    }

    pub fn candidate(&self, input_unit: &str, output_unit: &str) -> Option<TaskNotePlan> {
        let mut plan = self.plan(input_unit, output_unit);
        let mut ordinary = 0;
        for x in self.probes() {
            let before = super::calculation::rounding_gaps(&plan).len();
            if ordinary >= 2 && before == 0 {
                break;
            }
            if ordinary >= 6 - usize::from(self.early.is_some()) {
                break;
            }
            let Some(expected) = plan.evaluate(x, false) else {
                continue;
            };
            let mut proposed = plan.clone();
            let TaskNotePlan::Rule { examples, .. } = &mut proposed else {
                return None;
            };
            examples.push(RuleExample {
                input: x,
                flag: false,
                expected,
            });
            if ordinary < 2 || super::calculation::rounding_gaps(&proposed).len() < before {
                plan = proposed;
                ordinary += 1;
            }
        }
        if let (Some(expected), TaskNotePlan::Rule { examples, .. }) = (self.early, &mut plan) {
            examples.push(RuleExample {
                input: 0,
                flag: true,
                expected,
            });
        }
        plan.validate().ok()?;
        super::calculation::rounding_gaps(&plan)
            .is_empty()
            .then_some(plan)
    }
}

fn ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 48
        && !s.starts_with("__")
        && !s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !matches!(
            s,
            "False"
                | "True"
                | "None"
                | "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "try"
                | "while"
                | "with"
                | "yield"
                | "min"
                | "max"
        )
}

fn literal(s: &str) -> Option<i64> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.len() > 15
        || digits.is_empty()
        || digits.len() > 1 && digits.starts_with('0')
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    s.parse().ok()
}

struct Module<'a> {
    path: &'a str,
    name: &'a str,
    imports: BTreeMap<&'a str, String>,
    arg: &'a str,
    flag: Option<&'a str>,
    early: Option<i64>,
    body: Vec<(usize, &'a str)>,
}

impl<'a> Module<'a> {
    fn parse(path: &'a str, source: &'a str) -> Option<Self> {
        if path.len() > 100
            || source.len() > MAX_FILE_BYTES
            || !source.is_ascii()
            || !path.strip_suffix(".py")?.split('/').all(ident)
        {
            return None;
        }
        let mut lines = Vec::new();
        for (n, text) in source.lines().enumerate() {
            if n >= MAX_LINES
                || text.len() > 512
                || text.bytes().any(|b| b.is_ascii_control() || b == b'\\')
            {
                return None;
            }
            let text = text.split('#').next()?.trim_end_matches(' ');
            if !text.is_empty() {
                lines.push((n + 1, text));
            }
        }
        let mut iter = lines.into_iter().peekable();
        let mut imports = BTreeMap::new();
        while iter.peek()?.1.starts_with("from ") {
            let (module, name) = iter
                .next()?
                .1
                .strip_prefix("from ")?
                .split_once(" import ")?;
            let target = format!("{}.py", module.replace('.', "/"));
            if !module.split('.').all(ident)
                || !ident(name)
                || imports.insert(name, target).is_some()
            {
                return None;
            }
        }
        let (name, args) = iter
            .next()?
            .1
            .strip_prefix("def ")?
            .strip_suffix("):")?
            .split_once('(')?;
        let mut args = args.split(',').map(str::trim);
        let arg = args.next()?;
        let flag = args.next();
        if !ident(name)
            || !ident(arg)
            || name == arg
            || args.next().is_some()
            || imports.contains_key(name)
            || imports.contains_key(arg)
            || flag.is_some_and(|s| !ident(s) || s == name || s == arg || imports.contains_key(s))
        {
            return None;
        }
        let early = if let Some(flag) = flag {
            if iter.next()?.1 != format!("    if {flag}:") {
                return None;
            }
            Some(literal(iter.next()?.1.strip_prefix("        return ")?)?)
        } else {
            None
        };
        let body = iter
            .map(|(n, s)| {
                let text = s.strip_prefix("    ")?;
                (!text.starts_with(' ')).then_some((n, text))
            })
            .collect::<Option<Vec<_>>>()?;
        if body.is_empty() || body.len() > MAX_STEPS + 1 {
            return None;
        }
        Some(Self {
            path,
            name,
            imports,
            arg,
            flag,
            early,
            body,
        })
    }
}

enum Term {
    Literal(i64),
    Signal(Vec<Located>),
}

impl Term {
    fn push(self, op: IntegerStep, by: i64, path: &str, line: usize) -> Option<Self> {
        let Self::Signal(mut steps) = self else {
            return None;
        };
        if steps.len() >= MAX_STEPS {
            return None;
        }
        if matches!(op, IntegerStep::FloorDiv | IntegerStep::CeilDiv) && by <= 0 {
            return None;
        }
        steps.push(Located {
            step: RuleStep { op, by },
            path: path.into(),
            line,
        });
        Some(Self::Signal(steps))
    }

    fn binary(self, op: IntegerStep, right: Self, path: &str, line: usize) -> Option<Self> {
        use IntegerStep::*;
        let (mut left, k) = match (self, right) {
            (Self::Literal(k), v) if matches!(op, Add | Mul | Max | Min) => (v, k),
            (v, Self::Literal(k)) => (v, k),
            _ => return None,
        };
        if op == FloorDiv
            && k > 1
            && let Self::Signal(steps) = &mut left
        {
            let offset = |s: &Located| s.path == path && s.line == line;
            // Canonical ceil-div forms: (x + k - 1) // k, (x + (k-1)) // k
            // when k-1 is written as a decimal literal.
            let count = match steps.as_slice() {
                [.., a, b]
                    if offset(a)
                        && offset(b)
                        && a.step.op == Add
                        && a.step.by == k
                        && b.step.op == Sub
                        && b.step.by == 1 =>
                {
                    2
                }
                [.., a] if offset(a) && a.step.op == Add && a.step.by == k - 1 => 1,
                _ => 0,
            };
            if count > 0 {
                steps.truncate(steps.len() - count);
                return left.push(CeilDiv, k, path, line);
            }
        }
        left.push(op, k, path, line)
    }
}

// A signal is single-use. Refuse branches, reassignment, multiple data
// operands, dynamic calls and anything outside the recognized grammar.
struct Parser<'a, 'b> {
    s: &'a str,
    path: &'a str,
    line: usize,
    value: &'a str,
    prior: Option<Vec<Located>>,
    helpers: &'b mut BTreeMap<&'a str, Vec<Located>>,
}
impl<'a> Parser<'a, '_> {
    fn take(&mut self, prefix: &str) -> bool {
        self.s = self.s.trim_start_matches(' ');
        if let Some(rest) = self.s.strip_prefix(prefix) {
            self.s = rest;
            true
        } else {
            false
        }
    }
    fn atom(&mut self, depth: u8) -> Option<Term> {
        let d = depth.checked_sub(1)?;
        if self.take("(") {
            let term = self.sum(d)?;
            return self.take(")").then_some(term);
        }
        let negative = self.take("-");
        let end = self
            .s
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        let word = &self.s[..end];
        self.s = &self.s[end..];
        if word.is_empty() {
            return None;
        }
        if let Some(n) = literal(word) {
            return Some(Term::Literal(if negative { -n } else { n }));
        }
        if negative {
            return None;
        }
        if word == self.value {
            return Some(Term::Signal(self.prior.take()?));
        }
        if !self.take("(") {
            return None;
        }
        let value = self.sum(d)?;
        if matches!(word, "min" | "max") {
            if !self.take(",") {
                return None;
            }
            let other = self.sum(d)?;
            if !self.take(")") {
                return None;
            }
            return value.binary(
                if word == "min" {
                    IntegerStep::Min
                } else {
                    IntegerStep::Max
                },
                other,
                self.path,
                self.line,
            );
        }
        if !self.take(")") {
            return None;
        }
        let Term::Signal(mut steps) = value else {
            return None;
        };
        steps.extend(self.helpers.remove(word)?);
        (steps.len() <= MAX_STEPS).then_some(Term::Signal(steps))
    }
    fn product(&mut self, depth: u8) -> Option<Term> {
        let mut v = self.atom(depth)?;
        loop {
            let op = if self.take("*") {
                IntegerStep::Mul
            } else if self.take("//") {
                IntegerStep::FloorDiv
            } else {
                return Some(v);
            };
            v = v.binary(op, self.atom(depth)?, self.path, self.line)?;
        }
    }
    fn sum(&mut self, depth: u8) -> Option<Term> {
        let mut v = self.product(depth)?;
        loop {
            let op = if self.take("+") {
                IntegerStep::Add
            } else if self.take("-") {
                IntegerStep::Sub
            } else {
                return Some(v);
            };
            v = v.binary(op, self.product(depth)?, self.path, self.line)?;
        }
    }
}

fn compile<'a>(
    key: &str,
    modules: &mut BTreeMap<&'a str, Module<'a>>,
    root: bool,
) -> Option<Vec<Located>> {
    let module = modules.remove(key)?;
    if !root && module.flag.is_some() {
        return None;
    }
    let mut helpers = BTreeMap::new();
    for (name, path) in &module.imports {
        if modules.get(path.as_str())?.name != *name {
            return None;
        }
        helpers.insert(*name, compile(path, modules, false)?);
    }
    let mut seen = BTreeSet::from([module.arg, module.name]);
    let mut value = module.arg;
    let mut prior = Vec::new();
    for (index, (line, text)) in module.body.iter().enumerate() {
        let (dest, expression) = if index + 1 == module.body.len() {
            (None, text.strip_prefix("return ")?)
        } else {
            let (v, expr) = text.split_once(" = ")?;
            if !ident(v)
                || Some(v) == module.flag
                || module.imports.contains_key(v)
                || !seen.insert(v)
            {
                return None;
            }
            (Some(v), expr)
        };
        let mut parser = Parser {
            s: expression,
            path: module.path,
            line: *line,
            value,
            prior: Some(prior),
            helpers: &mut helpers,
        };
        let Term::Signal(steps) = parser.sum(12)? else {
            return None;
        };
        if !parser.s.trim().is_empty() || parser.prior.is_some() {
            return None;
        }
        prior = steps;
        if let Some(dest) = dest {
            value = dest;
        }
    }
    helpers.is_empty().then_some(prior)
}

// Ordinary context ranking can use a basename. Attributing an operation
// to an entry point requires the complete path, not another path's suffix.
fn names_entry(question: &str, path: &str) -> bool {
    question.match_indices(path).any(|(at, _)| {
        let before = question[..at].chars().next_back();
        let after = &question[at + path.len()..];
        before.is_none_or(|c| c.is_whitespace() || "`'\"([<".contains(c))
            && (after
                .chars()
                .next()
                .is_none_or(|c| c.is_whitespace() || "`'\")]>:,，。".contains(c))
                || after
                    .strip_prefix('.')
                    .is_some_and(|s| s.chars().next().is_none_or(char::is_whitespace)))
    })
}

pub(super) fn infer(question: &str, pages: &Pages) -> Option<Trace> {
    if !(1..=MAX_TASK_NOTE_SOURCES).contains(&pages.len()) {
        return None;
    }
    let mut modules = BTreeMap::new();
    for (path, text) in pages {
        modules.insert(path.as_str(), Module::parse(path, text)?);
    }
    let mut entries = modules.values().filter(|m| {
        names_entry(question, m.path)
            && !modules
                .values()
                .any(|entry| entry.imports.values().any(|p| p == m.path))
    });
    let first = entries.next()?;
    let mut trace = Trace {
        entry: first.path.into(),
        function: first.name.into(),
        paths: pages.keys().cloned().collect(),
        early: first.early,
        steps: Vec::new(),
    };
    if entries.next().is_some() {
        return None;
    }
    trace.steps = compile(&trace.entry, &mut modules, true)?;
    (!trace.steps.is_empty() && modules.is_empty()).then_some(trace)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn example() -> Pages {
        Pages::from([
            ("relay/entry.py".into(), "from relay.scale import cost\nfrom relay.timer import slots\n\ndef estimate(ms, skip):\n    if skip:\n        return 3\n    return cost(slots(ms))\n".into()),
            ("relay/timer.py".into(), "def slots(n):\n    seconds = (n + 999) // 1000\n    return (max(0, seconds - 30) + 9) // 10\n".into()),
            ("relay/scale.py".into(),"def cost(x):\n    return min(500, 8 + 6 * x)\n".into()),
        ])
    }
    #[test]
    fn binds_a_single_directed_chain_and_builds_distinguishing_examples() {
        let trace = infer("Trace relay/entry.py now.", &example()).unwrap();
        let plan = trace.candidate("ms", "units").unwrap();
        assert!(trace.same_operations(&plan));
        assert_eq!(plan.evaluate(0, true), Some(3));
        assert_eq!(plan.evaluate(29999, false), Some(8));
        assert_eq!(plan.evaluate(30000, false), Some(8));
        assert_eq!(plan.evaluate(30001, false), Some(14));
        assert_eq!(plan.evaluate(40001, false), Some(20));
        assert_eq!(plan.evaluate(9000000, false), Some(500));
        assert_eq!(trace.locations()[0], "relay/timer.py:2");
        assert!(trace.probes().contains(&30001));
    }
    #[test]
    fn signed_rounding_matches_wide_integer_bounds_and_rejects_overflow() {
        for k in [2i64, 3, 10, 256, 1_000_003] {
            for (expr, round_up) in [
                (format!("x // {k}"), false),
                (format!("(x + {k} - 1) // {k}"), true),
                (format!("(x + {}) // {k}", k - 1), true),
            ] {
                let pages =
                    Pages::from([("bill.py".into(), format!("def f(x):\n    return {expr}\n"))]);
                let plan = infer("bill.py", &pages).unwrap().plan("a", "b");
                for x in [
                    i64::MIN,
                    -k - 1,
                    -k,
                    1 - k,
                    -1,
                    0,
                    1,
                    k - 1,
                    k,
                    k + 1,
                    i64::MAX,
                ] {
                    let y = i128::from(plan.evaluate(x, false).unwrap());
                    let bound = y * i128::from(k);
                    let x = i128::from(x);
                    if round_up {
                        assert!(bound - i128::from(k) < x && x <= bound, "{expr}, {x}");
                    } else {
                        assert!(bound <= x && x < bound + i128::from(k), "{expr}, {x}");
                    }
                }
                assert_eq!(plan.evaluate(1, true), None);
            }
        }
        let pages = Pages::from([("bill.py".into(), "def f(x):\n    return x * 2".into())]);
        let plan = infer("bill.py", &pages).unwrap().plan("a", "b");
        assert_eq!(plan.evaluate(i64::MAX, false), None);
    }

    #[test]
    fn rejects_ambiguous_calls_shadowing_missing_and_extra_sources() {
        let q = "relay/entry.py";
        let mut pages = example();
        assert!(infer("other/relay/entry.py", &pages).is_none());
        assert!(infer("relay/timer.py", &pages).is_none());
        pages.remove("relay/timer.py");
        assert!(infer(q, &pages).is_none());
        pages = example();
        pages.insert("noise.py".into(), "def f(i):\n    return i + 2".into());
        assert!(infer(q, &pages).is_none());
        for text in [
            "def slots(x):\n    return x + x",
            "def slots(x):\n    x = x - 1\n    return x * 2",
            "def slots(x):\n    return f(x)",
            "def slots(x):\n    return x if x > 4 else 10",
            "def slots(x):\n    if x:\n        return 0\n    return x",
            "def slots(x):\n    return x//0",
            "def slots(x):\n    return x / 2",
            "def slots(x):\n    return x + 4; print(1)",
            "def slots(x):\n    return 5 - x",
            "def slots(x):\n    return x ** 2",
            "def slots(x):\n    return (x + 01) // 2",
            "def slots(x):\n    return x + 2\n    return x + 3",
            "from relay.entry import estimate\ndef slots(x):\n    return estimate(x)",
            "from a import max\ndef slots(x):\n    return max(x, 0)",
            "def slots(x):\n    return 'x + 1'",
        ] {
            let mut pages = example();
            pages.insert("relay/timer.py".into(), text.into());
            assert!(infer(q, &pages).is_none(), "{text}");
        }
    }
    #[test]
    fn rounding_is_not_inferred_from_a_nearby_constant() {
        let mut pages = Pages::new();
        pages.insert(
            "charge.py".into(),
            "def bill(v):\n    return (v + 8) // 10".into(),
        );
        let trace = infer("charge.py", &pages).unwrap();
        assert_eq!(trace.plan("a", "b").evaluate(1, false), Some(0));
        assert_eq!(trace.plan("a", "b").evaluate(2, false), Some(1));
        pages.insert(
            "charge.py".into(),
            "def bill(v):\n    return (v + 10 - 1) // 10".into(),
        );
        assert_eq!(
            infer("charge.py", &pages)
                .unwrap()
                .plan("a", "b")
                .evaluate(1, false),
            Some(1)
        );
    }
}
