//! Local, bounded ranking of optional carried text. A name selects a view,
//! not a subject. Only positive evidence elsewhere can displace old excerpts.
use super::*;
use crate::execution::task_notes::history_terms;
use std::collections::BTreeSet;

type Terms = BTreeSet<String>;

#[derive(Debug)]
pub(super) struct Match {
    source: FileBodyWindow,
    interval: Citation,
    replace: bool,
}

fn terms(text: &str) -> Terms {
    history_terms(text)
        .into_iter()
        .filter(|term| term.chars().any(char::is_alphabetic) && term.len() <= 64)
        .collect()
}

fn query(text: &str, name: &str) -> Option<Terms> {
    if text.len() > 2048 {
        return None;
    }
    // File extensions, output names and the common view label should not
    // score a line or turn a plain delivery request into a second subject.
    let name = terms(name);
    let mut words = text
        .replace(['，', '。', '？', '！', '；', '、'], " ")
        .split_whitespace()
        .filter(|word| {
            let token = word.trim_matches(|c: char| !c.is_alphanumeric());
            !token.contains(['/', '\\']) && !token.contains('.')
        })
        .collect::<Vec<_>>()
        .join(" ");
    // Avoid bigrams that bridge a question particle to the subject.
    for phrase in ["请问", "在哪里", "在哪", "是什么", "是多少", "的", "以及"] {
        words = words.replace(phrase, " ");
    }
    let mut q = terms(&words);
    q.retain(|s| {
        !name.contains(s)
            && !matches!(
                s.as_str(),
                "put"
                    | "both"
                    | "save"
                    | "write"
                    | "leave"
                    | "give"
                    | "please"
                    | "return"
                    | "tell"
                    | "use"
            )
    });
    (q.len() >= 2 && q.len() <= 48).then_some(q)
}

fn strong(words: &Terms) -> bool {
    // Overlapping CJK bigrams share a character. A three-character
    // fragment alone should not replace earlier evidence.
    words.len() >= 3 || words.len() == 2 && words.iter().any(|w| w.chars().count() >= 4)
}

#[derive(Default)]
struct Rank {
    prior: bool,
    hit: Option<(Citation, usize)>,
    ambiguous: bool,
}

impl Rank {
    fn consider(&mut self, q: &Terms, slot: usize, prior: Citation, text: &str) {
        let count = text.lines().count() as u32;
        for (i, line) in text.lines().enumerate() {
            let n = i as u32 + 1;
            let hits: Terms = terms(line).intersection(q).cloned().collect();
            if hits.is_empty() {
                continue;
            }
            if (prior.first..=prior.last).contains(&n) {
                self.prior = true;
                continue;
            }
            if !strong(&hits) {
                continue;
            }
            let mut range = Citation {
                slot,
                first: n.saturating_sub(1).max(1),
                last: (n + 1).min(count),
            };
            // Show nearby alternatives together. They may contradict each
            // other. Never choose a winner by order or suppress the prior
            // on the basis of several different hits.
            if let Some((other, _)) = self.hit {
                if other.slot != slot {
                    self.ambiguous = true;
                    return;
                }
                self.prior = true;
                range.first = other.first;
            }
            if range.first <= prior.last && prior.first <= range.last
                || slice(text, range).is_none()
            {
                self.ambiguous = true;
                return;
            }
            self.hit = Some((range, hits.len()));
        }
    }

    fn finish(self, q: &Terms) -> Option<(Citation, bool)> {
        let (hit, n) = self.hit?;
        (!self.ambiguous).then_some((hit, !self.prior && n == q.len()))
    }
}

pub(super) fn choose(turn: &ActiveTurn) -> Option<Match> {
    if read_view::last_selection(turn).is_some() {
        return None;
    }
    let v = selection(turn, true)?;
    let q = query(&turn.turn_frame.user_message, &v.name)?;
    let mut rank = Rank::default();
    if let Some(previous) = &v.question {
        rank.prior = !q.is_disjoint(&terms(previous));
    }
    // Numeric constraints (including short ones dropped by tokenization)
    // can make the old decision relevant even if all words match a new line.
    rank.prior |= turn.turn_frame.user_message.chars().any(char::is_numeric);
    // Never hide a changed, unavailable or independently required source.
    // The only inputs examined are exact whole windows already resident
    // after ordinary scope, sealed artifact and version checks.
    for c in &v.citations {
        let w = v.view.focus.get(c.slot)?;
        if !current(turn, w)
            || !turn.investigation_only.contains(w)
            || !turn
                .execution
                .carried_reads
                .iter()
                .any(|read| read.window == *w && read.validate())
        {
            return None;
        }
        let raw = original(w, turn.protocol_bodies.carried_text(w)?)?;
        slice(&raw, *c)?;
        rank.consider(&q, c.slot, *c, &raw);
        if rank.ambiguous {
            return None;
        }
    }
    let (interval, replace) = rank.finish(&q)?;
    Some(Match {
        source: v.view.focus.get(interval.slot)?.clone(),
        interval,
        replace,
    })
}

impl Match {
    fn belongs(&self, v: &Investigation, w: &FileBodyWindow) -> bool {
        self.source == *w && v.view.focus.get(self.interval.slot) == Some(w)
    }

    pub(super) fn row(
        &self,
        turn: &ActiveTurn,
        v: &Investigation,
        rows: &[ProtocolBodyRow],
    ) -> Option<(ProtocolBodyRow, bool)> {
        let w = &self.source;
        if !self.belongs(v, w)
            || !current(turn, w)
            || !turn.investigation_only.contains(w)
            || read_view::last_selection(turn).is_some()
        {
            return None;
        }
        let row = rows
            .iter()
            .find(|r| r.carried && r.window.as_ref() == Some(w))?;
        let raw = original(w, &row.body)?;
        let body = slice(&raw, self.interval)?.to_owned();
        let window = FileBodyWindow {
            start_line: Some(self.interval.first),
            end_line: Some(self.interval.last),
            covers_file: false,
            ..w.clone()
        };
        Some((
            ProtocolBodyRow {
                identity: row.identity.clone(),
                body,
                window: Some(window),
                carried: true,
                view_focus: true,
            },
            self.replace,
        ))
    }

    pub(super) fn describe(
        &self,
        v: &Investigation,
        w: &FileBodyWindow,
        visible: &[FileBodyWindow],
        row: &mut Value,
    ) {
        let c = self.interval;
        if self.belongs(v, w)
            && visible.iter().any(|shown| {
                shown.path == w.path
                    && shown.revision == w.revision
                    && shown.complete
                    && !shown.covers_file
                    && shown.start_line == Some(c.first)
                    && shown.end_line == Some(c.last)
            })
        {
            row["question_lines"] = json!([c.first, c.last]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evaluate(prompt: &str, alternate: &str) -> Option<(Citation, bool)> {
        let q = query(prompt, "Delta")?;
        let text = format!(
            "{}Delta account includes staff and permit fees.\n{}{}\n{}",
            "line\n".repeat(15),
            "other\n".repeat(18),
            alternate,
            "end\n".repeat(34)
        );
        let mut rank = Rank::default();
        rank.consider(
            &q,
            0,
            Citation {
                slot: 0,
                first: 15,
                last: 17,
            },
            &text,
        );
        rank.finish(&q)
    }

    #[test]
    fn question_context_requires_new_positive_evidence() {
        let s = "Delta recovery address and contact number: North.";
        let (range, replace) = evaluate(
            "What recovery address and contact number does Delta use? Put both in out.md.",
            s,
        )
        .unwrap();
        assert!(replace);
        assert_eq!((range.first, range.last), (34, 36));
        assert!(evaluate("Delta again?", s).is_none());
        assert!(evaluate("How does Delta handle staff and permit fees?", s).is_none());
        assert!(evaluate("Delta out.md", s).is_none());
        assert!(evaluate("Where is Delta based?", s).is_none());
        assert!(
            evaluate(
                "What recovery address does Delta use?",
                "Delta unrelated text"
            )
            .is_none()
        );
    }
    #[test]
    fn question_context_preserves_anchors_and_keeps_close_alternatives_together() {
        let q = "Delta staff fees and recovery address";
        let s = "Delta recovery address: North";
        assert!(!evaluate(q, s).unwrap().1);
        assert!(
            !evaluate("Delta recovery address and availability", s)
                .unwrap()
                .1
        );
        let (both, replace) = evaluate(q, &format!("{s}\nDelta recovery address: South")).unwrap();
        assert_eq!((both.first, both.last), (34, 37));
        assert!(!replace);
        assert!(
            evaluate(
                q,
                &format!("{s}\n{}Delta recovery address: South", "line\n".repeat(12))
            )
            .is_none()
        );
        assert!(evaluate(q, &format!("{s} {}", "x".repeat(2000))).is_none());
        assert!(evaluate(&"Delta recovery address ".repeat(128), s).is_none());
    }
    #[test]
    fn question_context_never_picks_between_files_by_iteration_order() {
        let q = query("Where is the Delta recovery address?", "Delta").unwrap();
        for order in [[0, 1], [1, 0]] {
            let mut rank = Rank::default();
            for slot in order {
                let text = format!("{}Delta recovery address: {slot}", "misc\n".repeat(50));
                rank.consider(
                    &q,
                    slot,
                    Citation {
                        slot,
                        first: 1,
                        last: 3,
                    },
                    &text,
                );
            }
            assert!(rank.finish(&q).is_none());
        }
    }

    #[test]
    fn question_context_cjk_bigrams_and_named_question_are_separate() {
        let s = "Delta 备用入口：东坡道。通行方式：凭证。";
        assert!(
            evaluate("请问 Delta 的备用入口在哪里？通行方式是什么？", s)
                .unwrap()
                .1
        );
        assert!(evaluate("Delta 入口", s).is_none());
        assert!(evaluate("Delta 备用入", s).is_none());
        assert!(!evaluate("Delta 备用入口及上限", s).unwrap().1);
    }
}
