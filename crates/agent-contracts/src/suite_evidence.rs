use serde::Serialize;

/// Names printed by a registered project runner. Their presence can ground a
/// final report; the names alone do not certify the behavior asserted in a test.
#[derive(Clone, Default, Debug, Serialize)]
pub struct SuiteEvidence {
    pub reported_tests: Vec<String>,
    pub reported_summaries: Vec<String>,
    pub omitted: bool,
}

impl SuiteEvidence {
    pub fn read(recipe: &str, body: &str) -> Self {
        let mut out = Self::default();
        for line in body.lines() {
            let line = line.trim();
            let summary = (recipe.starts_with("node.test.")
                && [
                    "ℹ tests ",
                    "ℹ pass ",
                    "ℹ fail ",
                    "# tests ",
                    "# pass ",
                    "# fail ",
                ]
                .iter()
                .any(|p| {
                    line.strip_prefix(p)
                        .is_some_and(|n| n.parse::<u32>().is_ok())
                }))
                || (recipe.starts_with("rust.")
                    && line.starts_with("test result: ")
                    && line.contains(" passed;"))
                || (recipe == "python.pytest"
                    && line.contains(" in ")
                    && (line.contains(" passed") || line.contains(" failed"))
                    && line
                        .trim_matches('=')
                        .trim_start()
                        .starts_with(|c: char| c.is_ascii_digit()));
            if summary && line.len() <= 240 && !line.chars().any(char::is_control) {
                if out.reported_summaries.len() < 8 {
                    out.reported_summaries.push(line.to_owned());
                } else {
                    out.omitted = true;
                }
            }
            let name = if recipe.starts_with("node.test.") {
                line.strip_prefix("✔ ")
                    .or_else(|| line.strip_prefix("✖ "))
                    .and_then(|s| s.rsplit_once(" (").map(|(n, _)| n))
                    .or_else(|| {
                        line.strip_prefix("ok ")
                            .or_else(|| line.strip_prefix("not ok "))
                            .and_then(|s| s.split_once(" - "))
                            .filter(|(id, _)| id.parse::<usize>().is_ok())
                            .map(|(_, n)| n)
                    })
            } else if recipe.starts_with("rust.") {
                line.strip_prefix("test ")
                    .and_then(|s| s.rsplit_once(" ... "))
                    .filter(|(_, v)| matches!(*v, "ok" | "FAILED" | "ignored"))
                    .map(|(n, _)| n)
            } else if recipe == "python.pytest" {
                line.split_once(" PASSED")
                    .or_else(|| line.split_once(" FAILED"))
                    .map(|(s, _)| s)
                    .filter(|s| s.contains(".py::"))
            } else {
                None
            };
            if let Some(n) = name.filter(|n| !n.is_empty() && !n.chars().any(char::is_control)) {
                if n.len() > 192 || out.reported_tests.len() >= 32 {
                    out.omitted = true;
                } else if !out.reported_tests.iter().any(|s| s == n) {
                    out.reported_tests.push(n.to_owned());
                }
            }
        }
        out
    }

    pub fn coverage_questions(&self, answer: &str) -> Vec<String> {
        const DENIALS: [&str; 8] = [
            "neither asserts",
            "does not test",
            "did not test",
            "doesn't test",
            "no test covers",
            "not covered",
            "没有覆盖",
            "未测试",
        ];
        let mut questions = Vec::new();
        for sentence in answer.split(['\n', '.', '。', '!', '?']) {
            let lower = sentence.to_lowercase();
            let Some(after) = DENIALS
                .iter()
                .find_map(|p| lower.split_once(p).map(|(_, s)| s))
            else {
                continue;
            };
            let after = after
                .split([',', ';', '—', '，', '；'])
                .next()
                .unwrap_or(after);
            let words: Vec<_> = after
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.len() >= 4)
                .collect();
            for name in &self.reported_tests {
                let label = name.to_lowercase();
                if (after.contains(&label)
                    || label.split(|c: char| !c.is_alphanumeric()).any(|w| {
                        !matches!(
                            w,
                            "test" | "tests" | "case" | "existing" | "project" | "does" | "with"
                        ) && words.contains(&w)
                    }))
                    && !questions.contains(name)
                {
                    questions.push(name.clone());
                    if questions.len() == 4 {
                        return questions;
                    }
                }
            }
        }
        questions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observed_test_names_flag_specific_negative_claims() {
        let r = SuiteEvidence::read(
            "node.test.npm",
            "✔ ordinary interval (1ms)\n✔ overnight interval (2ms)\n",
        );
        assert_eq!(
            r.coverage_questions("Both pass, but neither asserts an overnight window."),
            ["overnight interval"]
        );
        assert!(
            r.coverage_questions("The overnight test passed. Equal endpoints remain unverified.")
                .is_empty()
        );
        assert!(
            SuiteEvidence::read("node.compare", "✔ fake (1ms)")
                .reported_tests
                .is_empty()
        );
    }
}
