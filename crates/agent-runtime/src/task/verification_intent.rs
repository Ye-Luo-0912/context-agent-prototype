use std::collections::{BTreeMap, BTreeSet};

use agent_contracts::RecipeVerificationRole::{
    self, Conditional, Requested, Supplementary, Unbound, Withdrawn,
};
use agent_contracts::{UserDirectiveView, VerificationProbe};

const CHECK: &[&str] = &[
    "verify with ",
    "execute ",
    "rerun ",
    "verify ",
    "check ",
    "run ",
    "运行",
    "执行",
    "验证",
    "重跑",
];
const WITHDRAW: &[&str] = &[
    "do not rerun ",
    "do not execute ",
    "do not verify ",
    "do not check ",
    "do not run ",
    "don't run ",
    "skip ",
    "drop ",
    "withdraw ",
    "不再运行",
    "不要运行",
    "无需运行",
    "不要执行",
    "撤回",
    "跳过",
    "取消",
];

/// Project exact catalog names from the applied user directive. An explicit
/// withdrawal edits the preceding named list using the retained user sources.
pub(super) fn recipe_roles<'a>(
    directive: &str,
    prior: &[UserDirectiveView],
    probes: &'a [VerificationProbe],
) -> BTreeMap<&'a str, RecipeVerificationRole> {
    let mut roles = directive_roles(directive, probes);
    if roles.values().any(|role| *role == Withdrawn) {
        for row in prior.iter().rev() {
            let earlier = directive_roles(&row.content, probes);
            let is_correction = earlier.values().any(|role| *role == Withdrawn);
            for (id, role) in earlier {
                roles.entry(id).or_insert(role);
            }
            if !is_correction {
                break;
            }
        }
    }
    roles.retain(|_, role| *role != Unbound);
    roles
}

#[derive(Default)]
struct Mentions {
    run: bool,
    conditional: bool,
    label: Option<RecipeVerificationRole>,
    conflicting_labels: bool,
}

#[derive(Clone, Copy)]
enum Mention {
    Run,
    Conditional,
    Label(RecipeVerificationRole),
}

impl Mentions {
    fn observe(&mut self, mention: Mention) {
        match mention {
            Mention::Run => self.run = true,
            Mention::Conditional => self.conditional = true,
            Mention::Label(Withdrawn) => self.label = Some(Withdrawn),
            Mention::Label(role) if self.label != Some(Withdrawn) => {
                self.conflicting_labels |= self.label.is_some_and(|prior| prior != role);
                self.label = Some(role);
            }
            Mention::Label(_) => {}
        }
    }

    fn role(self) -> RecipeVerificationRole {
        if self.conflicting_labels && self.label != Some(Withdrawn) {
            return Unbound;
        }
        self.label.unwrap_or(if self.run {
            Requested
        } else if self.conditional {
            Conditional
        } else {
            Unbound
        })
    }
}

fn directive_roles<'a>(
    directive: &str,
    probes: &'a [VerificationProbe],
) -> BTreeMap<&'a str, RecipeVerificationRole> {
    let mut mentions = BTreeMap::<&str, Mentions>::new();
    for statement in directive_statements(directive) {
        observe_statement(statement, probes, &mut mentions);
    }
    mentions
        .into_iter()
        .map(|(id, found)| (id, found.role()))
        .collect()
}

fn directive_statements(directive: &str) -> impl Iterator<Item = &str> {
    let mut start = 0;
    directive
        .char_indices()
        .chain([(directive.len(), '\n')])
        .filter_map(move |(end, c)| {
            if !matches!(c, '\n' | ';' | '；' | '。' | '！' | '?' | '？' | '!')
                && !(c == '.'
                    && directive[end + 1..]
                        .chars()
                        .next()
                        .is_none_or(char::is_whitespace))
            {
                return None;
            }
            let statement = directive[start..end].trim();
            start = end + c.len_utf8();
            (!statement.is_empty()).then_some(statement)
        })
}

fn outcome_guard<'a, 'b>(
    text: &'a str,
    probes: &'b [VerificationProbe],
) -> Option<(Option<&'b str>, &'a str, bool)> {
    let text = text.trim_start();
    // 1. Short outcome prefixes referencing the preceding check implicitly.
    for (prefixes, on_pass) in [
        (
            &[
                "通过后",
                "成功后",
                "如果通过，",
                "如果通过,",
                "假如通过，",
                "假如通过,",
                "若通过，",
                "若通过,",
                "仅当通过，",
                "仅当通过,",
            ][..],
            true,
        ),
        (
            &[
                "失败后",
                "如果不通过，",
                "如果不通过,",
                "如果失败，",
                "如果失败,",
                "假如失败，",
                "假如失败,",
                "若失败，",
                "若失败,",
                "仅当失败，",
                "仅当失败,",
            ][..],
            false,
        ),
    ] {
        if let Some(rest) = strip_any(text, prefixes) {
            return Some((
                None,
                rest.trim_start_matches([',', '，']).trim_start(),
                on_pass,
            ));
        }
    }

    // 2. Chinese conditional guards with optional explicit recipe name and optional comma:
    //    e.g. "如果 python.unittest 失败，运行 cmake.ctest" or "仅当 python.unittest 通过后再运行 cmake.ctest"
    if let Some(after_cond) = strip_any(text, &["仅当", "如果", "假如", "若", "当"]) {
        let (explicit, pred_part) = match recipe_start(after_cond, probes) {
            Some((recipe, tail)) => (Some(recipe), tail.trim_start()),
            None => (None, after_cond),
        };
        let zh_pred = [
            (&["通过后", "成功后", "通过时", "通过", "成功"][..], true),
            (
                &[
                    "不通过后",
                    "未通过后",
                    "不通过",
                    "未通过",
                    "失败后",
                    "失败时",
                    "失败",
                ][..],
                false,
            ),
        ]
        .into_iter()
        .find_map(|(preds, on_pass)| strip_any(pred_part, preds).map(|rest| (rest, on_pass)));
        if let Some((after_pred, on_pass)) = zh_pred {
            let trimmed = after_pred.trim_start();
            if let Some(after_comma) = trimmed.strip_prefix([',', '，']) {
                return Some((explicit, after_comma.trim_start(), on_pass));
            }
            let after_link = strip_any(trimmed, &["则", "就", "再", "然后"]).unwrap_or(trimmed);
            if starts_action(after_link) {
                return Some((explicit, after_link, on_pass));
            }
        }
    }

    // 3. English conditional guards with implicit pronoun or explicit recipe name,
    //    supporting both comma-separated and comma-less action clauses:
    //    e.g. "if it fails, run X", "if it fails run X", "only if python.unittest fails, run X"
    if let Some(after_cond) = strip_any(text, &["only if ", "if ", "when ", "whenever "]) {
        let (explicit, pred_part) = if let Some((recipe, tail)) = recipe_start(after_cond, probes) {
            (Some(recipe), tail.trim_start())
        } else {
            let tail = strip_any(
                after_cond,
                &[
                    "it ",
                    "that ",
                    "the check ",
                    "the test ",
                    "the suite ",
                    "the first ",
                    "the previous ",
                ],
            )?;
            (None, tail)
        };
        let en_pred = [
            (
                &["passes", "succeeds", "passed", "succeeded", "is green"][..],
                true,
            ),
            (
                &["does not pass", "doesn't pass", "fails", "failed"][..],
                false,
            ),
        ]
        .into_iter()
        .find_map(|(preds, on_pass)| {
            preds.iter().find_map(|pred| {
                let lead = pred_part.get(..pred.len())?;
                if !lead.eq_ignore_ascii_case(pred) {
                    return None;
                }
                let rest = &pred_part[pred.len()..];
                if rest
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    return None;
                }
                Some((rest, on_pass))
            })
        });
        if let Some((after_pred, on_pass)) = en_pred {
            let trimmed = after_pred.trim_start();
            if let Some(after_comma) = trimmed.strip_prefix([',', '，']) {
                return Some((explicit, after_comma.trim_start(), on_pass));
            }
            if after_pred.starts_with(char::is_whitespace) {
                let after_then = strip_any(trimmed, &["then "]).unwrap_or(trimmed);
                if starts_action(after_then) {
                    return Some((explicit, after_then, on_pass));
                }
            }
        }
    }
    None
}

/// The direct reporting lane needs the entire instruction to consist of
/// exactly these two runs. The general role projection also accepts
/// larger requests and remains available to those tasks.
pub(crate) fn report_only_sequence<'a>(
    directive: &str,
    probes: &'a [VerificationProbe],
) -> Option<(&'a str, bool, &'a str)> {
    let text = directive.trim().trim_end_matches(['.', '。']).trim_end();
    let (boundary, separator) = text.char_indices().find(|(i, c)| {
        matches!(c, ',' | '，' | '。' | ';' | '；')
            || (*c == '.' && text[*i + 1..].starts_with(char::is_whitespace))
    })?;
    let (first, guard) = (&text[..boundary], &text[boundary + separator.len_utf8()..]);
    let exact_run = |text: &str| {
        let operand = strip_any(
            action_text(text.trim()),
            &["run ", "execute ", "运行", "执行"],
        )?;
        let (recipe, tail) = recipe_start(operand, probes)?;
        tail.trim().is_empty().then_some(recipe)
    };
    let first = exact_run(first)?;
    let (explicit_prereq, action, on_pass) = outcome_guard(guard.trim_start(), probes)?;
    if explicit_prereq.is_some_and(|prereq| prereq != first) {
        return None;
    }
    let second = exact_run(action)?;
    (first != second).then_some((first, on_pass, second))
}

/// Parse stated execution conditions independently of reply formatting.
/// A present entry with no binding is an unresolved instruction, not permission.
pub(crate) fn outcome_conditions<'a>(
    directive: &str,
    probes: &'a [VerificationProbe],
) -> BTreeMap<&'a str, Option<(&'a str, bool)>> {
    let single_run = |text: &str| match statement_roles(text.trim(), probes) {
        Some((ids, Mention::Run)) if ids.len() == 1 => Some(ids[0]),
        _ => None,
    };
    let mut conditions = BTreeMap::new();
    let mut independent = BTreeSet::new();
    let mut otherwise_requested = BTreeSet::new();
    let mut previous = None;
    for statement in directive_statements(directive) {
        let start_positions = std::iter::once((0, 0)).chain(
            statement
                .match_indices([',', '，'])
                .map(|(pos, c)| (pos, pos + c.len())),
        );
        let guard = start_positions.into_iter().find_map(|(end, start)| {
            outcome_guard(statement[start..].trim_start(), probes)
                .map(|(explicit_prereq, actions, on_pass)| (end, explicit_prereq, actions, on_pass))
        });
        if let Some((end, explicit_prereq, actions, on_pass)) = guard {
            let prerequisite = explicit_prereq.or_else(|| {
                if end == 0 {
                    previous
                } else {
                    single_run(&statement[..end])
                }
            });
            if let Some((ids, mention)) = statement_roles(actions, probes) {
                for dependent in ids {
                    let condition = prerequisite
                        .filter(|id| matches!(mention, Mention::Run) && *id != dependent)
                        .map(|id| (id, on_pass));
                    conditions
                        .entry(dependent)
                        .and_modify(|existing| {
                            if *existing != condition {
                                *existing = None;
                            }
                        })
                        .or_insert(condition);
                }
            }
            previous = None;
        } else {
            previous = single_run(statement);
            if let Some((ids, mention)) = statement_roles(statement, probes)
                && matches!(mention, Mention::Run | Mention::Label(Withdrawn))
            {
                if matches!(mention, Mention::Run)
                    && strip_any(
                        strip_any(statement, ACTION_MODIFIER).unwrap_or(statement),
                        INDEPENDENT_RUN,
                    )
                    .is_some()
                {
                    independent.extend(ids);
                } else {
                    otherwise_requested.extend(ids);
                }
            }
        }
    }
    // Only a separately stated independent run removes the condition.
    // A bare duplicate or an explicit withdrawal leaves a conflict to resolve.
    conditions.retain(|id, binding| {
        if otherwise_requested.contains(id) {
            *binding = None;
        }
        !independent.contains(id)
    });
    conditions
}

const INDEPENDENT_RUN: &[&str] = &[
    "also independently ",
    "independently ",
    "separately ",
    "另为诊断单独",
    "另外单独",
    "另行",
    "独立",
];
const GUARD_PREFIX: &[&str] = &[
    "only if ",
    "if ",
    "unless ",
    "when ",
    "whenever ",
    "assuming ",
    "provided ",
    "如果",
    "假如",
    "若",
    "如需",
    "仅当",
    "除非",
    "视情况",
];
const OUTCOME_PREFIX: &[&str] = &["通过后", "成功后", "失败后"];
const ACTION_MODIFIER: &[&str] = &["please ", "请", "instead ", "only ", "仅"];

fn action_text(text: &str) -> &str {
    let text = strip_any(text, ACTION_MODIFIER).unwrap_or(text);
    let text = strip_any(text, INDEPENDENT_RUN).unwrap_or(text);
    strip_any(text, &["先", "再", "然后", "first ", "then "]).unwrap_or(text)
}

fn starts_action(text: &str) -> bool {
    let text = action_text(text.trim_start());
    strip_any(text, CHECK).is_some() || strip_any(text, WITHDRAW).is_some()
}

fn guarded_actions<'a>(text: &'a str, probes: &[VerificationProbe]) -> Option<&'a str> {
    if let Some(actions) = strip_any(text, &["如需", "如有必要", "视情况"])
        && starts_action(actions)
    {
        return Some(actions);
    }
    if let Some(actions) = strip_any(text, OUTCOME_PREFIX) {
        return Some(actions.trim_start_matches([',', '，']).trim_start());
    }
    if let Some((_, actions, _)) = outcome_guard(text, probes) {
        return Some(actions);
    }
    text.split_once([',', '，'])
        .filter(|(prefix, _)| strip_any(prefix, GUARD_PREFIX).is_some())
        .map(|(_, rest)| rest.trim_start())
}

/// Split a comma list only where a fresh action starts. Keep the comma
/// between a leading condition and its dependent actions in the same group.
fn observe_statement<'a>(
    text: &str,
    probes: &'a [VerificationProbe],
    mentions: &mut BTreeMap<&'a str, Mentions>,
) {
    let text = text.trim();
    let mut observe = |clause: &str| {
        let Some((ids, mention)) = statement_roles(clause, probes) else {
            return false;
        };
        for id in ids {
            mentions.entry(id).or_default().observe(mention);
        }
        true
    };
    if guarded_actions(text, probes).is_some() {
        observe(text);
        return;
    }
    // A trailing guard or an alternative can qualify the whole comma list.
    // An explicit guarded action can still begin its own clause.
    let guarded_group = matches!(
        statement_roles(text, probes),
        Some((_, Mention::Conditional))
    );
    let mut start = 0;
    for (comma, ch) in text.match_indices([',', '，']) {
        let next = comma + ch.len();
        let tail = text[next..].trim_start();
        let guarded = guarded_actions(tail, probes).is_some_and(starts_action);
        if guarded || (!guarded_group && starts_action(tail)) {
            // When this clause cannot stand alone, parse the untouched
            // group once. Avoid reparsing its growing prefix at every comma.
            if !observe(&text[start..comma]) {
                break;
            }
            if guarded {
                observe(tail);
                return;
            }
            start = next;
        }
    }
    observe(&text[start..]);
}

fn strip_any<'a>(text: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes.iter().find_map(|prefix| {
        let lead = text.get(..prefix.len())?;
        lead.eq_ignore_ascii_case(prefix)
            .then(|| text[prefix.len()..].trim_start())
    })
}

fn guarded(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphabetic()).any(|word| {
        ["if", "unless", "when", "whenever", "provided", "assuming"]
            .iter()
            .any(|guard| word.eq_ignore_ascii_case(guard))
    }) || [
        "如果",
        "假如",
        "若",
        "如需",
        "仅当",
        "除非",
        "视情况",
        "的情况下",
        "时才",
    ]
    .iter()
    .any(|guard| text.contains(guard))
}

fn label(text: &str) -> Option<RecipeVerificationRole> {
    let normalized = text.to_ascii_lowercase();
    let role = strip_any(
        &normalized,
        &[
            "is a ", "is an ", "is the ", "is ", "as a ", "as an ", "as the ", "as ", "(",
        ],
    )
    .unwrap_or(&normalized);
    let word = role
        .split(|c: char| c.is_whitespace() || matches!(c, ')' | ','))
        .next()?;
    if matches!(word, "supplementary" | "optional")
        || strip_any(
            role,
            &[
                "作为补充",
                "是补充",
                "作为辅助",
                "仅供参考",
                "只作补充",
                "为补充",
            ],
        )
        .is_some()
    {
        Some(Supplementary)
    } else if matches!(word, "required" | "primary" | "mandatory")
        || strip_any(
            role,
            &["作为主验收", "是主验收", "为主验收", "作为必需", "必须通过"],
        )
        .is_some()
    {
        Some(Requested)
    } else {
        None
    }
}

fn recipe_start<'a, 'b>(
    text: &'a str,
    probes: &'b [VerificationProbe],
) -> Option<(&'b str, &'a str)> {
    let quote = text
        .chars()
        .next()
        .filter(|c| matches!(c, '"' | '\'' | '\u{0060}'));
    let body = quote.map_or(text, |c| &text[c.len_utf8()..]);
    probes.iter().find_map(|probe| {
        let id = probe.recipe_id.as_str();
        let tail = body.strip_prefix(id)?;
        if let Some(quote) = quote {
            Some((id, tail.strip_prefix(quote)?))
        } else {
            let continues_id =
                |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | ':');
            (!tail.chars().next().is_some_and(continues_id)).then_some((id, tail))
        }
    })
}

fn separator(text: &str) -> Option<(&str, bool)> {
    let list = strip_any(text, &[",", "，", "、"]).unwrap_or(text);
    if let Some(tail) = strip_any(list, &["or ", "或者", "或"]) {
        Some((tail, true))
    } else {
        strip_any(
            list,
            &[
                "and then ",
                "and ",
                "then ",
                "以及",
                "然后",
                "并且",
                "和",
                "与",
                "及",
                "并",
            ],
        )
        .or_else(|| (list != text).then_some(list))
        .map(|tail| (tail, false))
    }
}

fn statement_roles<'a>(
    text: &str,
    probes: &'a [VerificationProbe],
) -> Option<(Vec<&'a str>, Mention)> {
    let text = text.trim();
    let actions = guarded_actions(text, probes);
    let text = action_text(actions.unwrap_or(text));
    let withdraw = strip_any(text, WITHDRAW);
    let check = strip_any(text, CHECK);
    let label_command = strip_any(text, &["use ", "以", "用"]);
    let (first, mut tail) =
        recipe_start(withdraw.or(check).or(label_command).unwrap_or(text), probes)?;
    let mut ids = vec![first];
    let mut alternative = false;
    while let Some((rest, is_alternative)) = separator(tail.trim_start()) {
        alternative |= is_alternative;
        let rest = action_text(rest);
        let rest = strip_any(rest, CHECK).unwrap_or(rest);
        let Some((id, remaining)) = recipe_start(rest, probes) else {
            break;
        };
        ids.push(id);
        tail = remaining;
    }
    let suffix = tail.trim_start();
    let suffix_lower = suffix.to_ascii_lowercase();
    if [
        "next phase",
        "next stage",
        "in a later",
        "下一阶段",
        "下阶段",
        "for example",
    ]
    .iter()
    .any(|marker| suffix_lower.contains(marker))
    {
        return None;
    }
    let role = label(suffix);
    if check.is_none() && withdraw.is_none() && role.is_none() {
        return None;
    }
    let mention = if actions.is_some() || guarded(suffix) || alternative {
        Mention::Conditional
    } else if withdraw.is_some() {
        Mention::Label(Withdrawn)
    } else if let Some(role) = role {
        Mention::Label(role)
    } else if ["optionally", "supplementary", "optional", "可选", "补充"]
        .iter()
        .any(|marker| suffix_lower.contains(marker))
    {
        Mention::Label(Supplementary)
    } else {
        Mention::Run
    };
    Some((ids, mention))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::RuntimeInputId;

    fn catalog() -> [VerificationProbe; 3] {
        [
            "release.acceptance",
            "project.smoke",
            "rust.integration:observations",
        ]
        .map(|id| VerificationProbe {
            recipe_id: id.into(),
            recipe_revision: "1".into(),
            definition_digest: String::new(),
        })
    }

    #[test]
    fn only_complete_ordered_run_commands_can_report_directly() {
        let probes = catalog();
        for (text, on_pass) in [
            (
                "先运行 release.acceptance，通过后再运行 project.smoke。",
                true,
            ),
            (
                "Run release.acceptance, if it fails, then execute project.smoke.",
                false,
            ),
            (
                "Run release.acceptance. If it passes, run project.smoke.",
                true,
            ),
        ] {
            assert_eq!(
                report_only_sequence(text, &probes),
                Some(("release.acceptance", on_pass, "project.smoke"))
            );
        }
        for text in [
            "先运行 release.acceptance，通过后再运行 project.smoke。调查失败原因。",
            "Run release.acceptance, if it passes, run project.smoke and repair any failure.",
            "Run release.acceptance, if it passes, run project.smoke or rust.integration:observations.",
            "Run release.acceptance, if it passes, run release.acceptance.",
            "Run release.acceptance and project.smoke, if it fails, run project.smoke.",
            "Run release.acceptance, if it passes, run unregistered.suite.",
        ] {
            assert!(report_only_sequence(text, &probes).is_none(), "{text}");
        }
    }

    #[test]
    fn binds_named_checks_from_the_current_user_directive() {
        let probes = catalog();
        for directive in [
            "Check release.acceptance for the current source. project.smoke is a supplementary check.",
            "project.smoke is supplementary. Check release.acceptance for the current source.",
            "请运行\u{0060}release.acceptance\u{0060}验收当前源码。project.smoke 作为补充检查。",
            "The report comes last. \u{0060}release.acceptance\u{0060} is the primary check; project.smoke is optional",
            "Run project.smoke. Run release.acceptance. project.smoke is an optional check.",
        ] {
            let roles = recipe_roles(directive, &[], &probes);
            assert_eq!(roles["release.acceptance"], Requested);
            assert_eq!(roles["project.smoke"], Supplementary);
        }
    }

    #[test]
    fn recognizes_parallel_registered_names_in_both_languages() {
        let probes = catalog();
        for directive in [
            "Run release.acceptance. Run project.smoke. Run rust.integration:observations.",
            "Please run release.acceptance, project.smoke, and rust.integration:observations.",
            "Run 'release.acceptance' and run \"project.smoke\", then rust.integration:observations.",
            "请运行 release.acceptance、project.smoke 以及 rust.integration:observations。",
            "运行release.acceptance和project.smoke并执行rust.integration:observations。",
        ] {
            let roles = recipe_roles(directive, &[], &probes);
            assert_eq!(roles.len(), 3, "{directive}");
            assert!(
                roles.values().all(|role| *role == Requested),
                "{directive}: {roles:?}"
            );
        }
    }

    #[test]
    fn preserves_conditions_and_alternatives_without_requesting_them() {
        let probes = catalog();
        for directive in [
            "Run project.smoke if useful.",
            "Run project.smoke unless this is documentation only.",
            "If useful, run project.smoke.",
            "Run project.smoke or release.acceptance.",
            "Run release.acceptance and project.smoke only when the code changes.",
            "Run project.smoke if useful, then report.",
            "project.smoke is required if the code changes.",
            "如果涉及 Python，验证 project.smoke。",
            "如需运行project.smoke。",
            "运行 project.smoke，除非只改文档。",
        ] {
            let roles = recipe_roles(directive, &[], &probes);
            assert_eq!(
                roles.get("project.smoke"),
                Some(&Conditional),
                "{directive}"
            );
            assert!(
                roles.values().all(|role| *role == Conditional),
                "{directive}"
            );
        }
        for directive in [
            "In the next phase, run project.smoke.",
            "Run project.smoke in the next phase.",
            "For example, check project.smoke.",
            "Check project.smoke.json.",
            "project.smoke is required. project.smoke is optional.",
        ] {
            assert!(
                recipe_roles(directive, &[], &probes).is_empty(),
                "{directive}"
            );
        }
    }

    #[test]
    fn conditional_followup_does_not_reclassify_its_prerequisite() {
        let probes = catalog();
        for directive in [
            "请运行 release.acceptance。如果通过，运行 project.smoke。",
            "请运行 release.acceptance，如果通过，再运行 project.smoke。",
            "先运行 release.acceptance，通过后再运行 project.smoke。",
            "Run release.acceptance, if it passes, run project.smoke.",
        ] {
            let roles = recipe_roles(directive, &[], &probes);
            assert_eq!(
                roles.get("release.acceptance"),
                Some(&Requested),
                "{directive}"
            );
            assert_eq!(
                roles.get("project.smoke"),
                Some(&Conditional),
                "{directive}"
            );
        }
        let roles = recipe_roles(
            "运行 release.acceptance，不要运行 project.smoke。",
            &[],
            &probes,
        );
        assert_eq!(roles.get("release.acceptance"), Some(&Requested));
        assert_eq!(roles.get("project.smoke"), Some(&Withdrawn));
    }

    #[test]
    fn comma_separated_actions_keep_shared_conditions() {
        let probes = catalog();
        for directive in [
            "If the API changes, run release.acceptance, then run project.smoke.",
            "如果修改接口，运行 release.acceptance，再运行 project.smoke。",
            "Run release.acceptance, run project.smoke, only if needed.",
            "运行 release.acceptance，再运行 project.smoke，仅当接口有改动。",
        ] {
            let roles = recipe_roles(directive, &[], &probes);
            assert_eq!(roles.len(), 2, "{directive}");
            assert!(
                roles.values().all(|role| *role == Conditional),
                "{directive}: {roles:?}"
            );
        }
        let directive = "Run release.acceptance, if it passes, run project.smoke, only if needed.";
        let roles = recipe_roles(directive, &[], &probes);
        assert_eq!(roles.get("release.acceptance"), Some(&Requested));
        assert_eq!(roles.get("project.smoke"), Some(&Conditional));

        let directive =
            "Run release.acceptance, run project.smoke, or run rust.integration:observations.";
        let roles = recipe_roles(directive, &[], &probes);
        assert_eq!(roles.len(), 3, "{directive}");
        assert!(
            roles.values().all(|role| *role == Conditional),
            "{directive}: {roles:?}"
        );
    }

    #[test]
    fn binds_only_a_single_observed_prerequisite_for_outcome_conditions() {
        let probes = catalog();
        for (directive, on_pass) in [
            (
                "先运行 release.acceptance，通过后再运行 project.smoke。",
                true,
            ),
            (
                "运行 release.acceptance。如果失败，运行 project.smoke。",
                false,
            ),
            (
                "Run release.acceptance, if it passes, run project.smoke.",
                true,
            ),
        ] {
            assert_eq!(
                outcome_conditions(directive, &probes).get("project.smoke"),
                Some(&Some(("release.acceptance", on_pass))),
                "{directive}",
            );
        }
        assert_eq!(
            outcome_conditions("Run release.acceptance and project.smoke. If it passes, run rust.integration:observations.", &probes)
                .get("rust.integration:observations"),
            Some(&None)
        );
        assert!(
            outcome_conditions(
                "Run release.acceptance. If needed, run project.smoke.",
                &probes
            )
            .is_empty()
        );
    }

    #[test]
    fn dispatch_conditions_survive_reporting_and_distinguish_explicit_independent_runs() {
        let probes = catalog();
        let mixed =
            "先运行 release.acceptance，失败后再运行 project.smoke。最后用两句话报告实际执行结果。";
        assert_eq!(
            outcome_conditions(mixed, &probes)["project.smoke"],
            Some(("release.acceptance", false))
        );
        assert!(report_only_sequence(mixed, &probes).is_none());
        for explicit in [
            "Run release.acceptance, if it fails, run project.smoke. Please independently run project.smoke for diagnosis.",
            "先运行 release.acceptance，失败后再运行 project.smoke。另为诊断单独运行 project.smoke。",
        ] {
            assert!(
                !outcome_conditions(explicit, &probes).contains_key("project.smoke"),
                "{explicit}"
            );
        }
        for ambiguous in [
            "Run release.acceptance. If it fails, run project.smoke. If it passes, run project.smoke.",
            "Run release.acceptance. If it fails, run project.smoke. Run project.smoke.",
        ] {
            assert_eq!(
                outcome_conditions(ambiguous, &probes).get("project.smoke"),
                Some(&None),
                "{ambiguous}"
            );
        }
    }

    #[test]
    fn explicit_withdrawals_apply_to_the_most_recent_named_scope() {
        let probes = catalog();
        let prior = [
            UserDirectiveView {
                input_id: RuntimeInputId::new(),
                content: "Run unrelated.".into(),
            },
            UserDirectiveView {
                input_id: RuntimeInputId::new(),
                content: "Run release.acceptance, project.smoke and rust.integration:observations."
                    .into(),
            },
            UserDirectiveView {
                input_id: RuntimeInputId::new(),
                content: "Skip project.smoke.".into(),
            },
        ];
        let roles = recipe_roles("取消 rust.integration:observations。", &prior, &probes);
        assert_eq!(roles["release.acceptance"], Requested);
        assert_eq!(roles["project.smoke"], Withdrawn);
        assert_eq!(roles["rust.integration:observations"], Withdrawn);
        let roles = recipe_roles("Run project.smoke.", &prior, &probes);
        assert_eq!(roles, BTreeMap::from([("project.smoke", Requested)]));
    }

    #[test]
    fn outcome_conditions_bind_explicit_recipe_names_and_comma_less_guards() {
        let probes = catalog();
        for (directive, expected_prereq, on_pass) in [
            (
                "Run release.acceptance; if release.acceptance fails, run project.smoke.",
                "release.acceptance",
                false,
            ),
            (
                "Run release.acceptance. If it fails run project.smoke.",
                "release.acceptance",
                false,
            ),
            (
                "Run release.acceptance. Only if it passes, run project.smoke.",
                "release.acceptance",
                true,
            ),
            (
                "Run release.acceptance; if release.acceptance fails then execute project.smoke.",
                "release.acceptance",
                false,
            ),
            (
                "运行 release.acceptance，如果 release.acceptance 失败，运行 project.smoke。",
                "release.acceptance",
                false,
            ),
            (
                "运行 release.acceptance，仅当 release.acceptance 通过后再运行 project.smoke。",
                "release.acceptance",
                true,
            ),
            (
                "运行 release.acceptance。如果失败运行 project.smoke。",
                "release.acceptance",
                false,
            ),
        ] {
            assert_eq!(
                outcome_conditions(directive, &probes).get("project.smoke"),
                Some(&Some((expected_prereq, on_pass))),
                "{directive}"
            );
            let roles = recipe_roles(directive, &[], &probes);
            assert_eq!(
                roles.get("release.acceptance"),
                Some(&Requested),
                "{directive}"
            );
            assert_eq!(
                roles.get("project.smoke"),
                Some(&Conditional),
                "{directive}"
            );
        }
        // Explicit recipe name resolves prerequisite even after a multi-recipe prior statement.
        let multi = "Run release.acceptance and project.smoke. If release.acceptance fails, run rust.integration:observations.";
        assert_eq!(
            outcome_conditions(multi, &probes).get("rust.integration:observations"),
            Some(&Some(("release.acceptance", false)))
        );
        // Prose like "if it fails to compile" must not match as an action without a valid verb.
        assert!(
            outcome_conditions(
                "Run release.acceptance. If it fails to compile check logs.",
                &probes
            )
            .is_empty()
        );
    }
}
