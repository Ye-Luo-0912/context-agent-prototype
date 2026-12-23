//! Small checked integer expressions from an isolated review. Resolve
//! either decimal literals or explicit slots, never a mix of the two.
type Lookup<'a> = dyn FnMut(u8, usize) -> Option<i64> + 'a;

struct Parser<'a, 'b> {
    rest: &'a [u8],
    operations: u8,
    lookup: Option<&'b mut Lookup<'b>>,
}

impl Parser<'_, '_> {
    fn take(&mut self, token: &[u8]) -> bool {
        self.rest = self.rest.trim_ascii_start();
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn atom(&mut self, depth: u8) -> Option<i64> {
        let negative = self.take(b"-");
        let n = if self.take(b"(") {
            let n = self.sum(depth.checked_sub(1)?)?;
            self.take(b")").then_some(n)?
        } else {
            let slot = if self.lookup.is_some() {
                let (key, rest) = self.rest.split_first()?;
                self.rest = rest;
                Some(key.to_ascii_uppercase())
            } else {
                None
            };
            let len = self.rest.iter().take_while(|b| b.is_ascii_digit()).count();
            let (digits, rest) = self.rest.split_at(len);
            self.rest = rest;
            let text = std::str::from_utf8(digits).ok()?;
            if let Some(key) = slot {
                if !matches!(key, b'A' | b'K' | b'T') || text.starts_with('0') {
                    return None;
                }
                self.lookup.as_mut()?(key, text.parse::<usize>().ok()?)?
            } else {
                text.parse::<i64>().ok()?
            }
        };
        if negative { n.checked_neg() } else { Some(n) }
    }

    fn product(&mut self, depth: u8) -> Option<i64> {
        let mut n = self.atom(depth)?;
        loop {
            n = if self.take(b"*") {
                n.checked_mul(self.atom(depth)?)?
            } else if self.take(b"//") {
                let divisor = self.atom(depth)?;
                // Python-style floor, including negative operands.
                let q = n.checked_div(divisor)?;
                if n % divisor != 0 && (n < 0) != (divisor < 0) {
                    q.checked_sub(1)?
                } else {
                    q
                }
            } else {
                return Some(n);
            };
            self.operations += 1;
        }
    }

    fn sum(&mut self, depth: u8) -> Option<i64> {
        let mut n = self.product(depth)?;
        loop {
            n = if self.take(b"+") {
                n.checked_add(self.product(depth)?)?
            } else if self.take(b"-") {
                n.checked_sub(self.product(depth)?)?
            } else {
                return Some(n);
            };
            self.operations += 1;
        }
    }
}

pub(super) fn calculate(expression: &str) -> Option<i64> {
    evaluate(expression, None)
}

pub(super) fn bound(
    expression: &str,
    mut lookup: impl FnMut(u8, usize) -> Option<i64>,
) -> Option<i64> {
    evaluate(expression, Some(&mut lookup))
}

fn evaluate<'a>(expression: &str, lookup: Option<&'a mut Lookup<'a>>) -> Option<i64> {
    if expression.len() > 128 || expression.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let allow_reference = lookup.is_some();
    let mut p = Parser {
        rest: expression.as_bytes(),
        operations: 0,
        lookup,
    };
    let value = p.sum(10)?;
    (p.rest.is_empty() && p.operations <= 32 && (allow_reference || p.operations > 0))
        .then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_floor_and_checked_limits() {
        for (expression, value) in [
            (" (7 + 5) * (9 - 2) // 4 ", 21),
            ("1 - 3 * 4 + 2", -9),
            ("-7//3", -3),
            ("7//-3", -3),
            ("-7//-3", 2),
            ("18//3//2", 3),
        ] {
            assert_eq!(calculate(expression), Some(value), "{expression}");
        }
        for invalid in [
            "1",
            "1+1 prose",
            "1 / 2",
            "2**5",
            "5 // 0",
            "3+run()",
            "(3+1",
            "12 3+1",
            "10.0+1",
            "2\n+1",
            "9223372036854775807+1",
            "(-9223372036854775807-1)//-1",
            &format!("{}1+1{}", "(".repeat(11), ")".repeat(11)),
            &"1+".repeat(100),
        ] {
            assert_eq!(calculate(invalid), None, "{invalid}");
        }
    }
}
