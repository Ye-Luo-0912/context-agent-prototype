use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use super::Publication;

const MAX_CACHED_QUERIES: usize = 32;

#[derive(Debug)]
pub(super) struct MemoryIndex {
    text: Vec<String>,
    postings: HashMap<String, Vec<usize>>,
    recent_queries: Mutex<VecDeque<(String, Arc<[usize]>)>>,
}

impl MemoryIndex {
    pub(super) fn build(entries: &[Publication]) -> Self {
        let mut text = Vec::with_capacity(entries.len());
        let mut postings: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, entry) in entries.iter().enumerate() {
            let mut fields = vec![entry.note.id.as_str(), entry.note.text.as_str()];
            for source in &entry.note.evidence {
                fields.extend([source.tool.as_str(), source.summary.as_str()]);
                fields.extend(
                    source
                        .resources
                        .iter()
                        .map(|resource| resource.path.as_str()),
                );
                fields.extend(source.absent_path.as_deref());
                if let Some(probe) = &source.verification {
                    fields.push(&probe.recipe_id);
                }
            }
            let searchable = fields.join(" ").to_lowercase();
            for term in terms(&searchable) {
                postings.entry(term).or_default().push(index);
            }
            text.push(searchable);
        }
        Self {
            text,
            postings,
            recent_queries: Mutex::default(),
        }
    }

    pub(super) fn search(&self, query: &str) -> Arc<[usize]> {
        let mut recent = self.recent_queries.lock().expect("project query cache");
        if let Some(position) = recent.iter().position(|(key, _)| key == query) {
            let entry = recent.remove(position).expect("matching query");
            let matches = entry.1.clone();
            recent.push_back(entry);
            return matches;
        }
        drop(recent);

        let matches = self.rank(query);
        let mut recent = self.recent_queries.lock().expect("project query cache");
        // Another reader may have computed this key while ranking ran.
        if let Some((_, existing)) = recent.iter().find(|(key, _)| key == query) {
            return existing.clone();
        }
        if recent.len() == MAX_CACHED_QUERIES {
            recent.pop_front();
        }
        recent.push_back((query.to_owned(), matches.clone()));
        matches
    }

    pub(super) fn related(&self, directive: &str) -> Option<(usize, Vec<String>, usize)> {
        let mut overlapping = HashMap::<usize, usize>::new();
        let observed = terms(directive);
        let significant = |term: &String| {
            (term.len() >= 4 && !matches!(term.as_str(), "this" | "with" | "task" | "from"))
                || term.chars().any(is_han)
        };
        for term in observed.iter().filter(|term| significant(term)) {
            for &index in self.postings.get(term).into_iter().flatten() {
                *overlapping.entry(index).or_default() += 1;
            }
        }
        let related = overlapping.values().filter(|n| **n >= 2).count();
        let (index, _) = overlapping
            .into_iter()
            .filter(|(_, count)| *count >= 2)
            .max_by_key(|&(index, count)| (count, index))?;
        // Only surface terms from this very observation, never unqueried
        // publication prose. Prefer less common words without changing rank.
        let mut candidates = observed
            .into_iter()
            .filter(|term| {
                significant(term)
                    && !term.chars().any(is_han)
                    && term.len() <= 32
                    && self
                        .postings
                        .get(term)
                        .is_some_and(|rows| rows.binary_search(&index).is_ok())
            })
            .map(|term| (self.postings[&term].len(), term))
            .collect::<Vec<_>>();
        // Bigram postings are useful for ranking, not as standalone query
        // suggestions. Keep contiguous Chinese phrases seen on both sides.
        for phrase in shared_phrases(directive, &self.text[index]) {
            if let Some(frequency) = terms(&phrase)
                .iter()
                .filter_map(|t| self.postings.get(t))
                .map(Vec::len)
                .min()
            {
                candidates.push((frequency, phrase));
            }
        }
        candidates.sort_by_key(|(frequency, _)| *frequency);
        Some((
            index,
            candidates
                .into_iter()
                .take(6)
                .map(|(_, term)| term)
                .collect(),
            related,
        ))
    }

    /// A quoted name can include underscores, so use its rarest posting
    /// to limit the candidates and compare the original, case-sensitive
    /// name in the published note itself. A path or summary is not a title.
    pub(super) fn unique_guide_name(
        &self,
        directive: &str,
        entries: &[Publication],
    ) -> Option<(usize, Vec<String>, usize)> {
        let symbol = agent_contracts::quoted_guide_symbol(directive)?;
        let posting = terms(&symbol.to_ascii_lowercase())
            .iter()
            .filter_map(|term| self.postings.get(term))
            .min_by_key(|list| list.len())?;
        let mut matches = posting.iter().copied().filter(|i| {
            entries
                .get(*i)
                .is_some_and(|e| agent_contracts::quoted_guide_symbol(&e.note.text) == Some(symbol))
        });
        let only = matches.next()?;
        matches
            .next()
            .is_none()
            .then(|| (only, vec![symbol.to_owned()], 1))
    }

    fn rank(&self, query: &str) -> Arc<[usize]> {
        let mut scores = vec![0; self.text.len()];
        for term in terms(query) {
            if let Some(matches) = self.postings.get(&term) {
                // Prefer terms specific to a small set of records.
                let weight = self.text.len() + 1 - matches.len();
                for &index in matches {
                    scores[index] += weight;
                }
            }
        }
        let mut matches: Vec<_> = self
            .text
            .iter()
            .enumerate()
            .zip(scores)
            .filter_map(|((index, text), score)| {
                let literal = text.contains(query);
                (literal || score > 0).then_some((literal, score, index))
            })
            .collect();
        matches.sort_unstable_by_key(|&row| Reverse(row));
        matches.into_iter().map(|(_, _, index)| index).collect()
    }
}

fn shared_phrases(observation: &str, indexed: &str) -> BTreeSet<String> {
    let mut matches = BTreeSet::new();
    let mut phrase = String::new();
    for c in observation.chars().take(1024).chain(std::iter::once(' ')) {
        if is_han(c) && phrase.len() < 30 {
            phrase.push(c);
            if indexed.contains(&phrase) {
                continue;
            }
            phrase.pop();
        }
        if phrase.chars().nth(1).is_some() {
            matches.insert(std::mem::take(&mut phrase));
        }
        phrase.clear();
        if is_han(c) {
            phrase.push(c);
        }
        if matches.len() >= 12 {
            break;
        }
    }
    matches
}

fn terms(text: &str) -> BTreeSet<String> {
    let mut terms = BTreeSet::new();
    let mut word = String::new();
    let mut previous_han = None;
    for ch in text.chars().chain(std::iter::once(' ')) {
        if is_han(ch) {
            if !word.is_empty() {
                terms.insert(std::mem::take(&mut word));
            }
            if let Some(previous) = previous_han {
                terms.insert([previous, ch].into_iter().collect());
            }
            previous_han = Some(ch);
        } else {
            previous_han = None;
            if ch.is_alphanumeric() {
                word.push(ch);
            } else if !word.is_empty() {
                terms.insert(std::mem::take(&mut word));
            }
        }
    }
    terms
}

fn is_han(ch: char) -> bool {
    matches!(ch, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{2fa1f}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explanatory_phrases_never_join_separate_passages() {
        let terms = shared_phrases(
            "状态记录：复核未确认。操作条件在附件。",
            "方法：状态记录与操作条件；未确认需核对。",
        );
        assert_eq!(
            terms,
            BTreeSet::from(["状态记录".into(), "未确认".into(), "操作条件".into()])
        );
        assert!(
            shared_phrases("状态。记录", "状态记录")
                .iter()
                .all(|t| t.len() == 6)
        );
    }

    #[test]
    fn discovery_explains_only_the_observed_overlap() {
        let index = MemoryIndex {
            text: vec![
                "visible invoice secret".into(),
                "invoice pending 状态".into(),
            ],
            postings: HashMap::from([
                ("invoice".into(), vec![0, 1]),
                ("secret".into(), vec![0]),
                ("pending".into(), vec![1]),
                ("状态".into(), vec![1]),
                ("visible".into(), vec![0]),
            ]),
            recent_queries: Mutex::default(),
        };
        let (row, words, related) = index.related("invoice pending 状态 unrelated").unwrap();
        assert_eq!(related, 1);
        assert_eq!(index.related("invoice pending visible").unwrap().2, 2);
        assert_eq!(row, 1);
        assert_eq!(words, ["pending", "状态", "invoice"]);
        assert!(index.related("invoice alone").is_none());
        assert_eq!(index.search(&words.join(" "))[0], row);
    }
}
