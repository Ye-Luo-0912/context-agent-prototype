use agent_contracts::RecipeVerificationRole::{self, Requested, Supplementary, Unbound};

/// Bind an exact registered identifier in a direct instruction or explicit
/// role statement. Other language stays available in the original directive.
pub(super) fn recipe_role(directive: &str, id: &str) -> RecipeVerificationRole {
    let mut run = false;
    let mut label = None;
    let mut start = 0;
    for (end, c) in directive.char_indices().chain([(directive.len(), '\n')]) {
        if !matches!(c, '\n' | ';' | '；' | '。' | '！' | '?' | '？' | '!')
            && !(c == '.'
                && directive[end + 1..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace))
        {
            continue;
        }
        match statement_role(&directive[start..end], id) {
            Some(Mention::Run) => run = true,
            Some(Mention::Label(role)) => {
                if label.is_some_and(|previous| previous != role) {
                    return Unbound;
                }
                label = Some(role);
            }
            None => {}
        }
        start = end + c.len_utf8();
    }
    label.unwrap_or(if run { Requested } else { Unbound })
}

enum Mention {
    Run,
    Label(RecipeVerificationRole),
}

fn statement_role(statement: &str, id: &str) -> Option<Mention> {
    let statement = statement.trim();
    let statement = statement
        .strip_prefix("请")
        .unwrap_or(statement)
        .trim_start();
    for (index, _) in statement.match_indices(id) {
        let (left, right) = (&statement[..index], &statement[index + id.len()..]);
        let continues_id =
            |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/');
        if left.chars().next_back().is_some_and(continues_id)
            || right.chars().next().is_some_and(continues_id)
        {
            continue;
        }
        let prefix = left
            .trim_end_matches(['`', '"', '\''])
            .trim()
            .to_ascii_lowercase();
        let suffix = right
            .trim_start_matches(['`', '"', '\''])
            .trim()
            .to_ascii_lowercase();
        if [
            "next phase",
            "next stage",
            "in a later",
            "下一阶段",
            "下阶段",
        ]
        .iter()
        .any(|text| suffix.contains(text))
        {
            continue;
        }
        let imperative = matches!(
            prefix.strip_prefix("please ").unwrap_or(&prefix),
            "check"
                | "run"
                | "execute"
                | "rerun"
                | "verify"
                | "verify with"
                | "运行"
                | "执行"
                | "验证"
                | "重跑"
        );
        let explicit =
            imperative || prefix.is_empty() || matches!(prefix.as_str(), "use" | "以" | "用");
        let label = [
            "is a ", "is an ", "is the ", "is ", "as a ", "as an ", "as the ", "as ", "(",
        ]
        .iter()
        .find_map(|lead| suffix.strip_prefix(lead))
        .unwrap_or(&suffix)
        .split(|c: char| c.is_whitespace() || matches!(c, ')' | ','))
        .next();
        if explicit {
            if matches!(label, Some("supplementary" | "optional"))
                || [
                    "作为补充",
                    "是补充",
                    "作为辅助",
                    "仅供参考",
                    "只作补充",
                    "为补充",
                ]
                .iter()
                .any(|text| suffix.starts_with(text))
            {
                return Some(Mention::Label(Supplementary));
            }
            if matches!(label, Some("required" | "primary" | "mandatory"))
                || ["作为主验收", "是主验收", "为主验收", "作为必需", "必须通过"]
                    .iter()
                    .any(|text| suffix.starts_with(text))
            {
                return Some(Mention::Label(Requested));
            }
        }
        if imperative
            && !["if ", "and ", "or ", ",", "，", "、", "和", "或"]
                .iter()
                .any(|lead| suffix.starts_with(lead))
            && ![
                " if ",
                " for example",
                "optionally",
                "supplementary",
                "optional",
                "如需",
                "可选",
                "补充",
            ]
            .iter()
            .any(|text| suffix.contains(text))
        {
            return Some(Mention::Run);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds_named_checks_from_the_current_user_directive() {
        for directive in [
            "Check release.acceptance for the current source. project.smoke is a supplementary check.",
            "project.smoke is supplementary. Check release.acceptance for the current source.",
            "请运行`release.acceptance`验收当前源码。project.smoke 作为补充检查。",
            "The report comes last. `release.acceptance` is the primary check; project.smoke is optional",
            "Run project.smoke. Run release.acceptance. project.smoke is an optional check.",
        ] {
            assert_eq!(recipe_role(directive, "release.acceptance"), Requested);
            assert_eq!(recipe_role(directive, "project.smoke"), Supplementary);
            assert_eq!(recipe_role(directive, "release"), Unbound);
        }
        assert_eq!(
            recipe_role(
                "Run project.smoke. release.acceptance is optional.",
                "project.smoke"
            ),
            Requested
        );
    }

    #[test]
    fn ambiguous_conditional_or_example_mentions_stay_unbound() {
        for directive in [
            "Do not run project.smoke.",
            "Run project.smoke if useful.",
            "Run project.smoke in the next phase.",
            "For example, check project.smoke.",
            "Check project.smoke.json.",
            "project.smoke is required. project.smoke is optional.",
            "If useful, run project.smoke.",
            "Run project.smoke and release.acceptance.",
        ] {
            assert_eq!(
                recipe_role(directive, "project.smoke"),
                Unbound,
                "{directive}"
            );
        }
    }
}
