use serde::Serialize;

/// Names printed by a registered project runner. Their presence can ground a
/// final report; the names alone do not certify the behavior asserted in a test.
#[derive(Clone, Default, Debug, Serialize)]
pub struct SuiteEvidence {
    pub reported_tests: Vec<String>,
    pub reported_summaries: Vec<String>,
    pub omitted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reported_selection: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reported_counts: Option<SuiteCounts>,
}

/// Bounded counts reported by a recognized runner. Cases may remain
/// unexecuted after a fixture failure or skip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, Serialize)]
pub struct SuiteCounts {
    pub collected: u32,
    /// For Node, tests with a pass or fail disposition. The runner does not
    /// report callback entry for tests marked TODO or cancelled.
    pub executed: u32,
    pub skipped: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub todo: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cancelled: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl SuiteCounts {
    pub fn is_consistent(self) -> bool {
        self.classified()
            .is_some_and(|total| total <= self.collected)
    }

    pub fn is_fully_classified(self) -> bool {
        self.classified() == Some(self.collected)
    }

    pub fn has_inconclusive(self) -> bool {
        self.todo != 0 || self.cancelled != 0
    }

    fn classified(self) -> Option<u32> {
        self.executed
            .checked_add(self.skipped)
            .and_then(|total| total.checked_add(self.todo))
            .and_then(|total| total.checked_add(self.cancelled))
    }
}

impl std::fmt::Display for SuiteCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.has_inconclusive() {
            write!(
                f,
                "collected={} pass_or_fail={} skipped={} todo={} cancelled={}",
                self.collected, self.executed, self.skipped, self.todo, self.cancelled
            )
        } else {
            write!(
                f,
                "collected={} executed={} skipped={}",
                self.collected, self.executed, self.skipped
            )
        }
    }
}

impl SuiteEvidence {
    pub fn requires_counts(recipe: &str, revision: &str) -> bool {
        matches!(
            (recipe, revision),
            ("python.unittest", "python-unittest-v2") | ("cmake.ctest", "cmake-ctest-v2")
        ) || (recipe == "node.test.npm"
            && matches!(
                revision.split('+').next(),
                Some("node-test-windows-native-v1" | "node-test-npm-native-v1")
            ))
    }

    pub fn for_recipe(recipe: &str, revision: &str, body: &str) -> Self {
        let mut evidence = Self::read(recipe, body);
        if recipe == "node.test.npm" && Self::requires_counts(recipe, revision) {
            evidence.reported_counts = node_test_counts(body);
        }
        evidence
    }

    pub fn confirms_execution(&self, recipe: &str, revision: &str) -> bool {
        self.reported_counts.map_or_else(
            || !Self::requires_counts(recipe, revision),
            |counts| counts.executed > 0,
        )
    }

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
                        .starts_with(|c: char| c.is_ascii_digit()))
                || (recipe == "python.unittest"
                    && (line.starts_with("Ran ") && line.contains(" test")
                        || line.starts_with("unittest selection: ")
                        || line.starts_with("unittest counts: ")))
                || (recipe == "cmake.ctest"
                    && (line.contains("% tests passed, ") || line == "No tests were found!!!"));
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
            } else if recipe == "python.unittest" {
                line.rsplit_once(" ... ")
                    .filter(|(_, result)| {
                        matches!(
                            *result,
                            "ok" | "FAIL" | "ERROR" | "expected failure" | "unexpected success"
                        ) || result.starts_with("skipped ")
                    })
                    .map(|(name, _)| name)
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
        if recipe == "python.unittest" {
            out.reported_selection = body.lines().rev().find_map(|line| {
                line.trim()
                    .strip_prefix("unittest selection: ")
                    .filter(|selection| matches!(*selection, "." | ". and tests/"))
                    .map(str::to_owned)
            });
            out.reported_counts = body
                .lines()
                .rev()
                .find(|line| line.trim_start().starts_with("unittest counts: "))
                .and_then(unittest_counts);
        } else if recipe == "cmake.ctest" {
            out.reported_counts = ctest_counts(body);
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

fn node_test_counts(body: &str) -> Option<SuiteCounts> {
    // The built-in spec and TAP reporters end with the same seven counters.
    // Use the complete trailing summary, rather than matching loose lines
    // inside test output or treating a truncated capture as zero.
    const ZERO_TEST_FOOTER: &str =
        "\nThe process exited successfully. The runner reported zero executed tests.";
    let runner_body = body.strip_suffix(ZERO_TEST_FOOTER).unwrap_or(body);
    let runner_body = runner_body
        .rsplit_once("\n\nFull output: ")
        .filter(|(_, trailer)| {
            trailer
                .lines()
                .next()
                .is_some_and(|reference| crate::ArtifactLocator::parse_sealed(reference).is_ok())
        })
        .map_or(runner_body, |(runner, _)| runner);
    let runner_body = runner_body
        .strip_suffix(ZERO_TEST_FOOTER)
        .unwrap_or(runner_body);
    let mut tail = runner_body
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    // On non-Windows hosts, `npm test` appends bounded `npm error`/`npm ERR!`
    // lifecycle lines after Node's summary block whenever a test fails.
    let mut skipped_npm_lines = 0usize;
    let duration = loop {
        let line = tail.next()?;
        let is_npm_footer = line.starts_with("npm error")
            || line.starts_with("npm ERR!")
            || line.starts_with("npm notice")
            || line.starts_with("npm warn")
            || line.starts_with("npm WARN");
        if is_npm_footer && skipped_npm_lines < 16 {
            skipped_npm_lines += 1;
            continue;
        }
        break line;
    };
    let prefix = if duration.starts_with("ℹ ") {
        "ℹ "
    } else {
        "# "
    };
    duration
        .strip_prefix(prefix)?
        .strip_prefix("duration_ms ")?
        .parse::<f64>()
        .ok()?;
    let mut count = |field: &str| -> Option<u32> {
        let (name, value) = tail.next()?.strip_prefix(prefix)?.split_once(' ')?;
        (name == field).then_some(value)?.parse().ok()
    };
    let todo = count("todo")?;
    let skipped = count("skipped")?;
    let cancelled = count("cancelled")?;
    let failed = count("fail")?;
    let passed = count("pass")?;
    count("suites")?;
    let collected = count("tests")?;
    let executed = passed.checked_add(failed)?;
    let counts = SuiteCounts {
        collected,
        executed,
        skipped,
        todo,
        cancelled,
    };
    counts.is_fully_classified().then_some(counts)
}

fn unittest_counts(line: &str) -> Option<SuiteCounts> {
    let (collected, rest) = line
        .trim()
        .strip_prefix("unittest counts: collected=")?
        .split_once(", executed=")?;
    let (executed, skipped) = rest.split_once(", skipped=")?;
    let counts = SuiteCounts {
        collected: collected.parse().ok()?,
        executed: executed.parse().ok()?,
        skipped: skipped.parse().ok()?,
        ..Default::default()
    };
    counts.is_consistent().then_some(counts)
}

fn ctest_counts(body: &str) -> Option<SuiteCounts> {
    ctest_progress_counts(body).or_else(|| ctest_success_summary(body))
}

fn ctest_progress_counts(body: &str) -> Option<SuiteCounts> {
    let mut counts = SuiteCounts {
        collected: 0,
        executed: 0,
        skipped: 0,
        ..Default::default()
    };
    let mut seen = 0u32;
    let mut empty = false;
    for line in body.lines().map(str::trim) {
        empty |= line == "No tests were found!!!";
        let Some((progress, numbered)) = line.split_once(" Test ") else {
            continue;
        };
        let Some(outcome) = numbered.trim_start().strip_prefix('#') else {
            continue;
        };
        let Some((position, total)) = progress.split_once('/') else {
            continue;
        };
        let (Ok(position), Ok(total)) = (position.parse::<u32>(), total.parse::<u32>()) else {
            continue;
        };
        if position != seen.checked_add(1)?
            || total < position
            || seen != 0 && total != counts.collected
        {
            return None;
        }
        counts.collected = total;
        seen = position;
        let (result, _) = outcome.strip_suffix(" sec")?.trim_end().rsplit_once(' ')?;
        let result = result.trim_end();
        if result.ends_with("***Skipped") || result.ends_with("***Not Run (Disabled)") {
            counts.skipped += 1;
        } else if !result.contains("***Not Run") {
            counts.executed += 1;
        }
    }
    // A retained tail can start after any progress row. Require a complete
    // sequence before claiming any CTest counts, including zero.
    (seen > 0 && seen == counts.collected || seen == 0 && empty).then_some(counts)
}

fn ctest_success_summary(body: &str) -> Option<SuiteCounts> {
    // A long run (passing or failing) can lose its progress lines from the
    // retained tail. CTest prints `{pct}% tests passed, {failed} tests failed
    // out of {active}`, followed by timing and any skipped/disabled rows
    // (disabled checks are excluded from `active`).
    let (summary, remaining) = body.rsplit_once("Total Test time (real) = ")?;
    let (failed, active) = summary.lines().rev().find_map(|line| {
        let line = line.trim();
        let (pct, rest) = line.split_once("% tests passed, ")?;
        let pct: u32 = pct.parse().ok()?;
        if pct > 100 {
            return None;
        }
        let (failed, active) = rest.split_once(" tests failed out of ")?;
        let failed: u32 = failed.parse().ok()?;
        let active: u32 = active.parse().ok()?;
        (failed <= active).then_some((failed, active))
    })?;
    let mut skipped = 0u32;
    let mut disabled = 0u32;
    let mut rows = remaining.lines().map(str::trim);
    if rows.any(|line| line == "The following tests did not run:") {
        for row in
            rows.take_while(|line| !line.is_empty() && *line != "The following tests FAILED:")
        {
            let (_, name_and_status) = row.split_once(" - ")?;
            if name_and_status.ends_with(" (Skipped)") {
                skipped = skipped.checked_add(1)?;
            } else if name_and_status.ends_with(" (Disabled)") {
                disabled = disabled.checked_add(1)?;
            } else {
                return None;
            }
        }
        if skipped == 0 && disabled == 0 {
            return None;
        }
    }
    let executed = active.checked_sub(skipped)?;
    if executed < failed {
        return None;
    }
    Some(SuiteCounts {
        collected: active.checked_add(disabled)?,
        executed,
        skipped: skipped.checked_add(disabled)?,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_node_counts_keep_zero_skipped_and_pass_distinct() {
        let artifact = format!(
            "artifact://v1/{}/process/{}",
            crate::RunId::new(),
            "a".repeat(64)
        );
        let recipe = "node.test.npm";
        for (tests, pass, skip) in [(0, 0, 0), (1, 0, 1), (1, 1, 0)] {
            for marker in ["ℹ", "#"] {
                let summary = format!(
                    "{marker} tests {tests}\n{marker} suites 0\n{marker} pass {pass}\n{marker} fail 0\n{marker} cancelled 0\n{marker} skipped {skip}\n{marker} todo 0\n{marker} duration_ms 12\n\nFull output: {artifact}"
                );
                let revision = "node-test-windows-native-v1+manifest";
                let evidence = SuiteEvidence::for_recipe(recipe, revision, &summary);
                assert_eq!(
                    evidence.reported_counts,
                    Some(SuiteCounts {
                        collected: tests,
                        executed: pass,
                        skipped: skip,
                        ..Default::default()
                    })
                );
                assert_eq!(evidence.confirms_execution(recipe, revision), pass > 0);
                assert!(
                    SuiteEvidence::for_recipe(recipe, "node-test-v1", &summary)
                        .reported_counts
                        .is_none()
                );
            }
        }
    }

    #[test]
    fn node_todo_and_cancelled_are_not_skips_or_proof_of_execution() {
        let counts = node_test_counts(
            "# tests 4\n# suites 0\n# pass 1\n# fail 0\n# cancelled 1\n# skipped 1\n# todo 1\n# duration_ms 12",
        )
        .unwrap();
        assert_eq!(
            counts,
            SuiteCounts {
                collected: 4,
                executed: 1,
                skipped: 1,
                todo: 1,
                cancelled: 1
            }
        );
        assert!(counts.has_inconclusive());
        assert_eq!(
            counts.to_string(),
            "collected=4 pass_or_fail=1 skipped=1 todo=1 cancelled=1"
        );
        assert!(
            !SuiteCounts {
                collected: 3,
                ..counts
            }
            .is_consistent()
        );
    }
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

    #[test]
    fn exposes_bounded_unittest_counts_and_selection() {
        let body = "Ran 2 tests in 0.001s\nunittest selection: . and tests/\n\
                    unittest counts: collected=2, executed=1, skipped=1\n";
        let evidence = SuiteEvidence::read("python.unittest", body);
        assert_eq!(evidence.reported_selection.as_deref(), Some(". and tests/"));
        assert_eq!(
            evidence.reported_counts,
            Some(SuiteCounts {
                collected: 2,
                executed: 1,
                skipped: 1,
                ..Default::default()
            })
        );
        assert_eq!(evidence.reported_summaries.len(), 3);
        assert!(
            SuiteEvidence::read(
                "python.unittest",
                "unittest counts: collected=1, executed=1, skipped=1"
            )
            .reported_counts
            .is_none()
        );
    }

    #[test]
    fn padded_ctest_ids_preserve_counts_on_failure() {
        let mut lines: Vec<_> = (1..=9)
            .map(|n| format!("{n:2}/10 Test  #{n}: case   Passed   0.01 sec"))
            .collect();
        lines.push("10/10 Test #10: last   ***Failed   0.01 sec".into());
        assert_eq!(
            SuiteEvidence::read("cmake.ctest", &lines.join("\n")).reported_counts,
            Some(SuiteCounts {
                collected: 10,
                executed: 10,
                skipped: 0,
                ..Default::default()
            })
        );
        assert!(
            SuiteEvidence::read("cmake.ctest", &lines[1..].join("\n"))
                .reported_counts
                .is_none()
        );
    }

    #[test]
    fn ctest_counts_selection_without_treating_skips_as_execution() {
        let body = "1/3 Test #1: a ................***Skipped   0.08 sec\n\
                    2/3 Test #2: b ................***Not Run (Disabled)   0.00 sec\n\
                    3/3 Test #3: c ................   Passed   0.05 sec";
        assert_eq!(
            SuiteEvidence::read("cmake.ctest", body).reported_counts,
            Some(SuiteCounts {
                collected: 3,
                executed: 1,
                skipped: 2,
                ..Default::default()
            })
        );
        assert_eq!(
            SuiteEvidence::read("cmake.ctest", "No tests were found!!!").reported_counts,
            Some(SuiteCounts {
                collected: 0,
                executed: 0,
                skipped: 0,
                ..Default::default()
            })
        );
        let tail = body.lines().nth(2).unwrap();
        assert_eq!(
            SuiteEvidence::read("cmake.ctest", tail).reported_counts,
            None
        );
        let with_summary = format!(
            "{tail}\n100% tests passed, 0 tests failed out of 2\n\nTotal Test time (real) = 0.20 sec\n\n\
             The following tests did not run:\n  1 - a (Skipped)\n  2 - b (Disabled)\n"
        );
        assert_eq!(
            SuiteEvidence::read("cmake.ctest", &with_summary).reported_counts,
            Some(SuiteCounts {
                collected: 3,
                executed: 1,
                skipped: 2,
                ..Default::default()
            })
        );
        let failed_summary = format!(
            "{tail}\n50% tests passed, 1 tests failed out of 2\n\nTotal Test time (real) = 0.20 sec\n\n\
             The following tests did not run:\n  1 - a (Disabled)\n\n\
             The following tests FAILED:\n  2 - c (Failed)\n"
        );
        assert_eq!(
            SuiteEvidence::read("cmake.ctest", &failed_summary).reported_counts,
            Some(SuiteCounts {
                collected: 3,
                executed: 2,
                skipped: 1,
                ..Default::default()
            })
        );
    }

    #[test]
    fn node_test_counts_tolerates_npm_error_and_zero_test_footers() {
        let npm_fail = "ℹ tests 2\nℹ suites 0\nℹ pass 1\nℹ fail 1\nℹ cancelled 0\nℹ skipped 0\nℹ todo 0\nℹ duration_ms 14.2\nnpm error Lifecycle script `test` failed with error:\nnpm error code 1\nnpm error path /workspace\n";
        let evidence =
            SuiteEvidence::for_recipe("node.test.npm", "node-test-npm-native-v1+abc", npm_fail);
        assert_eq!(
            evidence.reported_counts,
            Some(SuiteCounts {
                collected: 2,
                executed: 2,
                skipped: 0,
                ..Default::default()
            })
        );
        let non_spilled_zero = "# tests 1\n# suites 0\n# pass 0\n# fail 0\n# cancelled 0\n# skipped 1\n# todo 0\n# duration_ms 5\nThe process exited successfully. The runner reported zero executed tests.";
        assert_eq!(
            SuiteEvidence::for_recipe(
                "node.test.npm",
                "node-test-windows-native-v1+abc",
                non_spilled_zero
            )
            .reported_counts,
            Some(SuiteCounts {
                collected: 1,
                executed: 0,
                skipped: 1,
                ..Default::default()
            })
        );
        // Arbitrary trailing stdout still fails closed (no spoofing).
        let arbitrary_tail = "# tests 1\n# suites 0\n# pass 1\n# fail 0\n# cancelled 0\n# skipped 0\n# todo 0\n# duration_ms 5\nnot an npm line";
        assert!(
            SuiteEvidence::for_recipe(
                "node.test.npm",
                "node-test-npm-native-v1+abc",
                arbitrary_tail
            )
            .reported_counts
            .is_none()
        );
    }
}
