//! A scoped question, with no parent-supplied verdict to repeat. The
//! runtime checks the citations, not the correctness of the interpretation.
use super::*;

impl ResearchHistory {
    /// Resolve file numbers on this live report-only operation. A saved
    /// handoff keeps the ordinary path form so old responses are never
    /// interpreted under a later offer. No range or finding is inferred.
    pub(crate) fn expand_file_numbers(&self, text: &str) -> Option<String> {
        if text.len() > MAX_REPORT_BYTES || text.chars().count() > MAX_REPORT_CHARS {
            return None;
        }
        let mut raw = parse_arguments_strict(report_text(text)).ok()?;
        let body = if raw.as_object()?.len() == 1 && raw.get("format").is_some() {
            raw.get_mut("format")?
        } else {
            &mut raw
        };
        let claims = body.get_mut("claims")?.as_array_mut()?;
        let paths = &self.coverage.allowed_paths;
        if claims.is_empty() || claims.len() > paths.len() || paths.len() > 4 {
            return None;
        }
        let mut seen = BTreeSet::new();
        for claim in claims {
            let row = claim.as_array_mut()?;
            // An explicitly cited single line has identical bounds.
            // Never shorten an overlong span or infer a missing file.
            if row.len() == 3 && row[1].is_u64() && row[2].is_string() {
                row.insert(2, row[1].clone());
            }
            let [file, _, _, _] = row.as_mut_slice() else {
                return None;
            };
            let index = usize::try_from(file.as_u64()?).ok()?.checked_sub(1)?;
            if index >= paths.len() || !seen.insert(index) {
                return None;
            }
            *file = json!(paths.iter().nth(index)?);
        }
        let canonical = raw.to_string();
        if canonical.len() > MAX_REPORT_BYTES || canonical.chars().count() > MAX_REPORT_CHARS {
            return None;
        }
        Report::decode(&canonical, true)?;
        Some(canonical)
    }

    /// A read-only final report is possible only when all requested
    /// originals are still in the child's actual protocol frame. Older
    /// context snippets and a coverage bitmap alone are insufficient.
    pub(crate) fn ready_to_report(&self, input: &ModelInput) -> bool {
        self.coverage.has_reads()
            && self.coverage.failed_reads == 0
            && !self.coverage.allowed_paths.is_empty()
            && self.coverage.allowed_paths.iter().all(|path| {
                let Some(source) = self.coverage.sources.get(path) else {
                    return false;
                };
                input.turn_frame.steps.iter().any(|s| {
                    matches!(s,TurnFrameStep::ToolResult{output,..}
                    if output.ok && output.tool_name==READ_TOOL && output.artifact_ref.is_none()
                    && output.metadata["path"]==*path && output.metadata["whole_child_page"]==true
                    && output.metadata["revision"]==source.revision.to_string())
                })
            })
    }
}

/// Number only a disposable, separately priced input copy. Keep blank
/// lines and exact source strings, including non-ASCII and leading spaces.
pub(crate) fn number_child_pages(input: &mut ModelInput, history: &ResearchHistory) -> Option<()> {
    for step in &mut input.turn_frame.steps {
        let TurnFrameStep::ToolResult { output, .. } = step else {
            continue;
        };
        if output.tool_name != READ_TOOL
            || !output.ok
            || output.metadata["whole_child_page"] != true
        {
            continue;
        }
        let mut body: Value = serde_json::from_str(&output.model_content).ok()?;
        let path = body["path"].as_str()?;
        if output.metadata["path"] != path {
            return None;
        }
        let file = history
            .coverage
            .allowed_paths
            .iter()
            .position(|p| p == path)?
            + 1;
        let text = body.as_object_mut()?.remove("text")?;
        let rows = text
            .as_str()?
            .split('\n')
            .enumerate()
            .map(|(i, text)| json!([i + 1, text]))
            .collect::<Vec<_>>();
        if rows.is_empty()
            || rows.len() > MAX_PAGE_LINES
            || body["start_line"] != 1
            || body["end_line"] != rows.len()
        {
            return None;
        }
        body["file_number"] = json!(file);
        body["max_quote_lines"] = json!(3);
        body["numbered_lines"] = Value::Array(rows);
        output.model_content = body.to_string();
    }
    Some(())
}

pub(super) fn goal(
    review: &ResearchReview,
    read_tool: &str,
    slots: usize,
    coverage: &ResearchCoverage,
    file_numbers: bool,
) -> ModelMessage {
    if review.child_selects_targets() {
        let mut data = json!({
            "intent":review.intent, "select_lines":true, "paths":coverage.allowed_paths,
            "guidance":"Inspect the listed files. Pick one decisive span of 1-3 consecutive lines you actually read per file. State gaps instead of guessing."
        });
        if slots > 1 {
            data["read_tool"] = json!(read_tool);
            data["batch_arguments"] = json!(
                coverage
                    .allowed_paths
                    .iter()
                    .filter(|p| !coverage.sources.contains_key(*p))
                    .map(|p| json!({"path":p,"start_line":1}))
                    .collect::<Vec<_>>()
            );
        }
        if file_numbers {
            data["file_numbers"] = json!((1..=coverage.allowed_paths.len()).collect::<Vec<_>>());
            data["guidance"] = json!(
                "Return JSON. Use each file_number once. Cite [file_number,line,finding] or [file_number,first,last,finding] for up to 3 consecutive lines. Explain the decisive condition. Include open questions or []. Keep each finding or question within 160 characters. Answers pair a value with integer claim positions from 1."
            );
            data["format"] =
                json!({"claims":[[1,1,"finding"]],"open":[],"answers":{"field":["value",[1]]}});
        } else if slots == 1 || coverage.has_reads() {
            data["guidance"] = json!(
                "Return JSON. Exactly one claim per file with the path and 1-3 adjacent lines you read. One line up to 160 characters per finding or open question. Optional answers use field names from the question and one-based claim numbers. Omit unknowns."
            );
            data["format"] = json!({"claims":[["path",1,2,"finding"]],"open":[],"answers":{"field":["value",[1]]}});
        }
        return named("research_goal", data.to_string());
    }
    let mut data = json!({
        "intent":review.intent,
        "targets":review.targets,
        "guidance":"Check boundary cases independently. Return JSON {\"claims\":[[\"path\",1,2,\"finding\"]],\"open\":[]}. One finding per checked target, exact path and lines. Each finding or open question must fit one line of 160 characters. No verdict."
    });
    // The wire instructions must not depend on whether the parent made a
    // prediction or what keys, types and values it used.
    if slots == 1 || coverage.has_reads() {
        data["guidance"] = json!(
            "Return JSON. Write exactly one claim per checked target. Copy its path and both bounds unchanged. Use one line up to 160 characters per finding or open question. Put separate results in optional answers using names from the question, with one-based target numbers. Use short strings, booleans or integers. Omit unknowns."
        );
        data["format"] = json!({
            "claims":[["path",1,2,"finding"]],"open":[],"answers":{"field":["value",[1]]}
        });
    }
    if slots > 1 {
        let batch = coverage.last_batch(review);
        if !batch.is_empty() {
            data["read_tool"] = json!(read_tool);
            data["batch_arguments"] = Value::Array(batch);
        }
    }
    named("research_goal", data.to_string())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    claims: Vec<(String, u32, u32, String)>,
    open: Vec<String>,
    #[serde(skip)]
    missing_open: bool,
    #[serde(default)]
    answers: Option<Value>,
}

fn report_text(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix("```json\n")
        .and_then(|s| s.strip_suffix("\n```"))
        .unwrap_or(text)
}

impl Report {
    fn decode(text: &str, chosen: bool) -> Option<Self> {
        let mut record = parse_arguments_strict(report_text(text)).ok()?;
        // Only the exact single template wrapper is harmless. Unknown
        // fields, nested wrappers and duplicate keys still fail closed.
        if chosen && record.as_object()?.len() == 1 && record.get("format").is_some() {
            record = record.as_object_mut()?.remove("format")?;
        }
        let missing_open = chosen && !record.as_object()?.contains_key("open");
        if missing_open {
            record["open"] = json!([]);
        }
        let mut r: Self = serde_json::from_value(record).ok()?;
        r.missing_open = missing_open;
        if r.claims.len() > 4 || r.open.len() > 4 {
            return None;
        }
        Some(r)
    }

    fn parse(text: &str, targets: &[GuideRange], chosen: bool) -> Option<Self> {
        let r = Self::decode(text, chosen)?;
        // Reject ambiguous full bindings and any scope expansion. A short
        // sub-range is uncredited, even when repeated. It cannot replace
        // or disqualify a separate, exact citation of the target.
        for (i, (path, start, end, _)) in r.claims.iter().enumerate() {
            let target = targets.iter().find(|t| t.path == *path)?;
            if start > end
                || *start < target.start_line
                || *end > target.end_line
                || (*start == target.start_line
                    && *end == target.end_line
                    && r.claims[..i]
                        .iter()
                        .any(|q| q.0 == *path && q.1 == *start && q.2 == *end))
            {
                return None;
            }
        }
        Some(r)
    }
}

impl ResearchCoverage {
    /// Derive only an address for the existing quote checks. No text or
    /// version in the child's report is accepted as an observation. Keep
    /// the original request unchanged, also in a retained handoff.
    pub(crate) fn resolve_review<'a>(
        &self,
        review: &'a ResearchReview,
        report: &ResearchReport,
    ) -> Option<std::borrow::Cow<'a, ResearchReview>> {
        if !review.child_selects_targets() {
            return Some(std::borrow::Cow::Borrowed(review));
        }
        let selected = self.child_ranges(report)?;
        (selected.targets.len() == self.allowed_paths.len())
            .then_some(std::borrow::Cow::Owned(selected))
    }

    /// Keep only full ranges actually read. Even a malformed sibling
    /// cannot be silently trimmed. Any ambiguity about file identity
    /// disqualifies the entire mapping.
    fn child_ranges(&self, report: &ResearchReport) -> Option<ResearchReview> {
        let ResearchReport::Final(text) = report else {
            return None;
        };
        if text.len() > MAX_REPORT_BYTES || !(1..=4).contains(&self.allowed_paths.len()) {
            return None;
        }
        let raw = Report::decode(text, true)?;
        let mut targets = Vec::<GuideRange>::new();
        let mut seen = BTreeSet::new();
        for (path, start_line, end_line, _) in raw.claims {
            if !self.allowed_paths.contains(&path) || !seen.insert(path.clone()) {
                return None;
            }
            let r = GuideRange {
                path,
                start_line,
                end_line,
            };
            if r.valid() && r.end_line - r.start_line <= 2 && self.covers_target(&r) {
                targets.push(r);
            }
        }
        Some(ResearchReview {
            intent: ResearchIntent::Independent,
            targets,
            hypothesis: None,
        })
    }

    /// When child targets are incomplete we may still quote verified
    /// originals. Do not renumber claims into a smaller, comparable set.
    pub(in crate::research) fn incomplete_selection(
        &self,
        report: &ResearchReport,
        checked: &BTreeMap<String, String>,
    ) -> ReviewCard {
        let mut data = json!({
            "intent":"independent","selection":"unconfirmed",
            "columns":["path","first","last","child_read","cited","observed_lines"],
            "targets":[],"findings":[],"open":null,"report_complete":false,
            "all_targets_cited":false,"all_excerpts":false,
            "guidance":"Incomplete child citations. Only verified source excerpts are shown. Check missing files or disclose the gap."
        });
        let mut quoted = Vec::new();
        if let Some(partial) = self.child_ranges(report) {
            let checked = self.checked_targets(&partial, checked);
            for (target, (state, text)) in partial.targets.iter().zip(checked.entries) {
                let Some(text) = text else { continue };
                let mut next = data.clone();
                next["targets"].as_array_mut().unwrap().push(json!([
                    target.path,
                    target.start_line,
                    target.end_line,
                    state,
                    false,
                    text
                ]));
                next["findings"].as_array_mut().unwrap().push(Value::Null);
                if next.to_string().len() <= MAX_REVIEW_BYTES {
                    data = next;
                    quoted.push(target.clone());
                }
            }
        }
        ReviewCard {
            message: named("research_check", data.to_string()),
            quoted,
            includes_claims: false,
            answers: None,
        }
    }
}

impl Targets<'_> {
    #[cfg(test)]
    pub(in crate::research) fn independent(
        &self,
        text: Option<&str>,
        no_failed_reads: bool,
    ) -> Option<ReviewCard> {
        self.independent_with_origin(text, no_failed_reads, false)
    }

    pub(in crate::research) fn independent_with_origin(
        &self,
        text: Option<&str>,
        no_failed_reads: bool,
        chosen: bool,
    ) -> Option<ReviewCard> {
        let goals = &self.goal.targets;
        let parsed = text.and_then(|s| Report::parse(s, goals, chosen));
        let mut rows = Vec::new();
        let mut costs = Vec::new();
        let mut claims = Vec::new();
        for (r, (state, quote)) in goals.iter().zip(&self.entries) {
            let claim = quote
                .as_ref()
                .and(parsed.as_ref())
                .and_then(|v| {
                    v.claims
                        .iter()
                        .find(|c| c.0 == r.path && c.1 == r.start_line && c.2 == r.end_line)
                })
                .filter(|c| findings::line(&c.3))
                .map(|c| c.3.as_str());
            costs.push(quote.as_ref().map(|s| json!(s).to_string().len()));
            claims.push(claim);
            rows.push(json!([
                r.path,
                r.start_line,
                r.end_line,
                state,
                claim.is_some(),
                quote
            ]));
        }
        let mut open = parsed.as_ref().filter(|p| !p.missing_open).map(|p| {
            p.open
                .iter()
                .filter(|s| findings::line(s))
                .collect::<Vec<_>>()
        });
        let mut data = json!({
            "intent":self.goal.intent,
            "columns":["path","first","last","child_read","cited","observed_lines"],
            "targets":rows,
            "findings":claims,
            "open":open,
            "guidance":"Findings align with target rows. Verify the reasoning against quoted lines, including exceptions. Citations do not certify conclusions. Check decisive gaps yourself."
        });
        if chosen {
            data["selection"] = json!("child");
            if parsed.as_ref().is_some_and(|r| r.missing_open) {
                data["open_status"] = json!("not_reported");
            }
        }
        // Drop opinions before originals. Never leave a claim visible after
        // dropping its source, or report complete findings with missing data.
        loop {
            let cited = !claims.is_empty() && claims.iter().all(Option::is_some);
            data["all_targets_cited"] = json!(cited);
            data["report_complete"] = json!(
                cited
                    && no_failed_reads
                    && parsed.as_ref().is_some_and(|r| !r.missing_open
                        && r.open.is_empty()
                        && r.claims.len() == claims.len())
            );
            if let Some(r) = &parsed {
                let missing = r.claims.len() - claims.iter().flatten().count();
                let unshown = r.open.len() - open.as_ref().map_or(0, Vec::len);
                if missing > 0 {
                    data["omitted_findings"] = json!(missing);
                }
                if unshown > 0 {
                    data["omitted_open"] = json!(unshown);
                }
            }
            data["all_excerpts"] = json!(!costs.is_empty() && costs.iter().all(Option::is_some));
            let content = data.to_string();
            if content.len() <= MAX_REVIEW_BYTES {
                let mut answers = parsed
                    .as_ref()
                    .and_then(|report| report.answers.as_ref())
                    .and_then(|answers| CitedAnswers::bind(answers, &claims));
                if cited
                    && no_failed_reads
                    && open.is_some()
                    && parsed.as_ref().is_some_and(|r| {
                        !r.missing_open && r.open.is_empty() && r.claims.len() == claims.len()
                    })
                    && let Some(a) = answers.as_mut()
                {
                    a.bind_draft(&content);
                }
                return Some(ReviewCard {
                    message: named("research_check", content),
                    quoted: goals
                        .iter()
                        .zip(costs)
                        .filter_map(|(r, c)| c.map(|_| r.clone()))
                        .collect(),
                    includes_claims: claims.iter().any(Option::is_some),
                    answers,
                });
            }
            if let Some((i, _)) = claims
                .iter()
                .enumerate()
                .filter_map(|(i, c)| c.map(|s| (i, s.len())))
                .max_by_key(|(_, n)| *n)
            {
                claims[i] = None;
                data["findings"][i] = Value::Null;
                data["targets"][i][4] = json!(false);
                continue;
            }
            if !data["open"].is_null() {
                open = None;
                data["open"] = Value::Null;
                continue;
            }
            let (i, _) = costs
                .iter()
                .enumerate()
                .filter_map(|(i, c)| c.map(|n| (i, n)))
                .max_by_key(|(_, n)| *n)?;
            costs[i] = None;
            data["targets"][i][3] = json!("read_no_excerpt");
            data["targets"][i][5] = Value::Null;
        }
    }
}
