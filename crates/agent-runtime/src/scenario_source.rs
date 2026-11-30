//! Recognize a complete, data-only Python return rule from a verified source read.
//! This deliberately small grammar never invokes the language runtime.

use super::record::{Calculation, CalculationOperand};
use super::trace::{MAX_EXACT_FLOAT_INTEGER, Operation, exact_integer};
use serde_json::{Value, value::RawValue};
use std::collections::{BTreeMap, BTreeSet};

const MAX_FIELDS: usize = 16;
const MAX_EXPRESSION_NODES: usize = 24;

pub(super) struct ReturnRule {
    pub(super) fields: BTreeMap<String, Expression>,
    arity: usize,
}

impl ReturnRule {
    pub(super) fn parse(source: &str, symbol: &str) -> Option<Self> {
        // Leave encoding declarations and syntax outside the tiny grammar
        // to the language runtime. Ordinary comments cannot affect this rule.
        if source.contains('\0')
            || source.lines().any(|line| line.contains('\r'))
            || source.lines().take(2).any(|line| {
                line.trim_start().starts_with('#')
                    && (line.contains("coding:") || line.contains("coding="))
            })
        {
            return None;
        }
        let mut lines = source
            .lines()
            .map(|line| line.split_once('#').map_or(line, |(code, _)| code))
            .filter(|line| !line.trim().is_empty());
        let (header, body) = (lines.next()?, lines.next()?);
        if lines.next().is_some()
            || [header, body].iter().any(|line| {
                line.bytes()
                    .any(|b| !b.is_ascii() || b.is_ascii_control() || b == b'\\')
            })
        {
            return None;
        }
        // A '#' inside a quoted key leaves the quote unterminated here.
        // Only ASCII identifier-like keys can pass the parser below.
        let header = header.trim_end().strip_prefix("def ")?;
        let (name, params) = header.strip_suffix("):")?.split_once('(')?;
        if name != symbol || !identifier(name) {
            return None;
        }
        let params = params.trim();
        let names = if params.is_empty() {
            Vec::new()
        } else {
            params.split(',').map(str::trim).collect::<Vec<_>>()
        };
        if names.len() > MAX_FIELDS
            || !names.iter().all(|name| identifier(name))
            || names.iter().copied().collect::<BTreeSet<_>>().len() != names.len()
        {
            return None;
        }

        if !body.starts_with(' ') {
            return None;
        }
        let body = body.trim().strip_prefix("return ")?.trim();
        let mut rest = body.strip_prefix('{')?.strip_suffix('}')?.trim();
        let mut fields = BTreeMap::new();
        while !rest.is_empty() {
            let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
            let (field, tail) = rest[1..].split_once(quote)?;
            if field.is_empty()
                || !field
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return None;
            }
            let mut parser = Parser {
                rest: tail.trim_start().strip_prefix(':')?,
                names: &names,
                nodes: MAX_EXPRESSION_NODES,
            };
            let expression = parser.expression(1)?;
            if fields.len() == MAX_FIELDS || fields.insert(field.to_owned(), expression).is_some() {
                return None;
            }
            let tail = parser.rest.trim_start();
            if tail.is_empty() {
                break;
            }
            rest = tail.strip_prefix(',')?.trim_start();
        }
        (!fields.is_empty()).then_some(Self {
            fields,
            arity: names.len(),
        })
    }

    pub(super) fn accepts(&self, input: &Value) -> bool {
        input
            .as_array()
            .is_some_and(|items| items.len() == self.arity)
    }
}

fn identifier(name: &str) -> bool {
    name.bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !matches!(
            name,
            "False"
                | "None"
                | "True"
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
                | "__debug__"
        )
}

pub(super) enum Expression {
    Literal(Number),
    Input { index: usize, convert_to_int: bool },
    Binary(Operation, Box<Expression>, Box<Expression>),
}

#[derive(Clone, Copy)]
pub(super) struct Number {
    pub(super) integer: i64,
    float: Option<f64>,
}

impl Number {
    fn read(original: &Value, integer: i64, literal: &str) -> Option<Self> {
        let float = if literal.contains(['.', 'e', 'E']) {
            if integer.unsigned_abs() > MAX_EXACT_FLOAT_INTEGER {
                return None;
            }
            let floating = original.as_f64()?;
            Some(if integer == 0 {
                0.0_f64.copysign(floating)
            } else {
                integer as f64
            })
        } else {
            None
        };
        Some(Self { integer, float })
    }

    fn calculate(self, op: &Operation, other: Self) -> Option<Self> {
        let integer = op.calculate(self.integer, other.integer)?;
        let float = if self.float.is_some() || other.float.is_some() {
            if [self.integer, other.integer, integer]
                .iter()
                .any(|n| n.unsigned_abs() > MAX_EXACT_FLOAT_INTEGER)
            {
                return None;
            }
            let left = self.float.unwrap_or(self.integer as f64);
            let right = other.float.unwrap_or(other.integer as f64);
            Some(match op {
                Operation::Add => left + right,
                Operation::Sub => left - right,
                Operation::Mul => left * right,
                _ => return None,
            })
        } else {
            None
        };
        Some(Self { integer, float })
    }

    pub(super) fn json(self) -> Value {
        self.float
            .map_or_else(|| Value::from(self.integer), Value::from)
    }
}

impl Expression {
    pub(super) fn evaluate(
        &self,
        input: &Value,
        exact: &Value,
        args: &[&RawValue],
    ) -> Option<Number> {
        match self {
            Self::Literal(number) => Some(*number),
            Self::Input {
                index,
                convert_to_int,
            } => {
                let mut number = Number::read(
                    input.get(*index)?,
                    exact.get(*index)?.as_i64()?,
                    args.get(*index)?.get(),
                )?;
                if *convert_to_int {
                    number.float = None;
                }
                Some(number)
            }
            Self::Binary(op, left, right) => left
                .evaluate(input, exact, args)?
                .calculate(op, right.evaluate(input, exact, args)?),
        }
    }

    pub(super) fn witness(&self) -> CalculationOperand {
        match self {
            Self::Literal(value) => CalculationOperand::Literal(value.integer),
            Self::Input { index, .. } => CalculationOperand::Reference(format!("i:/{index}")),
            Self::Binary(op, left, right) => CalculationOperand::Step(Calculation {
                op: *op,
                operands: vec![left.witness(), right.witness()],
            }),
        }
    }
}

struct Parser<'a> {
    rest: &'a str,
    names: &'a [&'a str],
    nodes: usize,
}

impl<'a> Parser<'a> {
    fn take(&mut self, prefix: char) -> bool {
        self.rest = self.rest.trim_start();
        if let Some(rest) = self.rest.strip_prefix(prefix) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn name(&mut self) -> &'a str {
        self.rest = self.rest.trim_start();
        let length = self
            .rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        let (name, rest) = self.rest.split_at(length);
        self.rest = rest;
        name
    }

    fn expression(&mut self, min_priority: u8) -> Option<Expression> {
        self.nodes = self.nodes.checked_sub(1)?;
        let mut left = if self.take('(') {
            let nested = self.expression(1)?;
            self.take(')').then_some(nested)?
        } else if self
            .rest
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        {
            let names = self.names;
            let name = self.name();
            let convert_to_int = name == "int" && !names.contains(&name) && self.take('(');
            let name = if convert_to_int { self.name() } else { name };
            let index = names.iter().position(|candidate| *candidate == name)?;
            if convert_to_int && !self.take(')') {
                return None;
            }
            Expression::Input {
                index,
                convert_to_int,
            }
        } else {
            let mut previous = None;
            let length = self
                .rest
                .bytes()
                .take_while(|b| {
                    let keep = b.is_ascii_digit()
                        || matches!(b, b'.' | b'e' | b'E')
                        || matches!(b, b'+' | b'-') && matches!(previous, None | Some(b'e' | b'E'));
                    previous = Some(*b);
                    keep
                })
                .count();
            let (token, rest) = self.rest.split_at(length);
            self.rest = rest;
            let token = token.strip_prefix('+').unwrap_or(token);
            let value: Value = serde_json::from_str(token).ok()?;
            Expression::Literal(Number::read(&value, exact_integer(token)?, token)?)
        };
        loop {
            self.rest = self.rest.trim_start();
            let (priority, op) = match self.rest.as_bytes().first() {
                Some(b'+') => (1, Operation::Add),
                Some(b'-') => (1, Operation::Sub),
                Some(b'*') => (2, Operation::Mul),
                _ => break,
            };
            if priority < min_priority {
                break;
            }
            self.rest = &self.rest[1..];
            let right = self.expression(priority + 1)?;
            left = Expression::Binary(op, Box::new(left), Box::new(right));
        }
        Some(left)
    }
}
