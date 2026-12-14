//! The composer's `/` menu (slash agent; `stage4-slash-menu-t3code.md`,
//! "Decided 2026-11-26"): the chosen CLI's commands and skills as T3 Code
//! lists them. The trigger at the caret ([`trigger`]), what Escape keeps
//! closed ([`Triggers`]), the one flat list and its ranking ([`search`]),
//! the highlight ([`active`], [`nudge`]) and the space a choice reuses
//! ([`extend_for_trailing_space`]).
//!
//! Ported from T3 Code (`pingdotgg/t3code` `main`, read 2026-11-26:
//! `packages/shared/src/composerTrigger.ts`, `packages/shared/src/
//! searchRanking.ts`, `apps/web/src/components/chat/
//! composerSlashCommandSearch.ts`, `apps/web/src/providerSkillSearch.ts`,
//! `apps/web/src/components/chat/composerMenuHighlight.ts`,
//! `apps/web/src/components/chat/useComposerTriggerState.ts`,
//! `apps/web/src/composer-logic.ts`), rewritten in Rust; the tests below
//! carry T3 Code's test names. Indices are characters where T3 Code counts
//! UTF-16 units, ranges bytes. Their notice:
//!
//! MIT License
//!
//! Copyright (c) 2026 T3 Tools Inc.
//!
//! Permission is hereby granted, free of charge, to any person obtaining a
//! copy of this software and associated documentation files (the
//! "Software"), to deal in the Software without restriction, including
//! without limitation the rights to use, copy, modify, merge, publish,
//! distribute, sublicense, and/or sell copies of the Software, and to permit
//! persons to whom the Software is furnished to do so, subject to the
//! following conditions:
//!
//! The above copyright notice and this permission notice shall be included
//! in all copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
//! OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
//! MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
//! NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
//! DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
//! OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
//! USE OR OTHER DEALINGS IN THE SOFTWARE.

use std::ops::Range;

use crate::{CliCommand, CliExtras, CliSkill, SkillSource};

/// The providers whose commands and skills the menu lists
/// (`Command::ReadCliExtras`' own three).
pub const CLIS: [&str; 3] = ["claude-code", "codex-cli", "antigravity"];

/// Whether `provider` is a CLI the menu lists for.
pub fn is_cli(provider: &str) -> bool {
    CLIS.contains(&provider)
}

/// A `/word` at the caret (T3 Code's `ComposerTrigger` of kind
/// `slash-command`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    /// The text after `/`, up to the caret.
    pub query: String,
    /// From the `/` to the caret, in bytes.
    pub range: Range<usize>,
}

/// The `/word` that ends at `caret` (`detectComposerTrigger`): the word
/// from the last whitespace before the caret starts with `/`, and the whole
/// word (on past the caret) holds no second `/` and no `\` (`isPathWord`).
pub fn trigger(text: &str, caret: usize) -> Option<Trigger> {
    let before = text.get(..caret)?;
    let start = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    let token = &before[start..];
    let query = token.strip_prefix('/')?;
    let end = text[caret..]
        .find(char::is_whitespace)
        .map_or(text.len(), |i| caret + i);
    if text[start + 1..end].contains(['/', '\\']) {
        return None;
    }
    Some(Trigger {
        query: query.to_string(),
        range: start..caret,
    })
}

/// What Escape dismissed, and the trigger whose menu is open
/// (`useComposerTriggerState`): edits open the menu unless Escape dismissed
/// that word; a caret move without an edit only closes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Triggers {
    /// The open menu's trigger.
    pub open: Option<Trigger>,
    /// Where the dismissed word starts.
    dismissed: Option<usize>,
}

impl Triggers {
    /// After a text edit, with the trigger at the caret (`setTrigger`).
    pub fn edited(&mut self, at: Option<Trigger>) {
        if self.dismissed_is(&at) {
            self.open = None;
            return;
        }
        self.dismissed = None;
        self.open = at;
    }

    /// After the caret moved without an edit (`followCaret`).
    pub fn caret_moved(&mut self, at: Option<Trigger>) {
        if !self.dismissed_is(&at) {
            self.dismissed = None;
        }
        let same =
            matches!((&self.open, &at), (Some(o), Some(a)) if o.range.start == a.range.start);
        self.open = at.filter(|_| same);
    }

    /// Escape (`dismissTrigger`): this word stays closed.
    pub fn dismiss(&mut self) {
        self.dismissed = self.open.take().map(|t| t.range.start);
    }

    /// Closes the menu with nothing remembered (a choice, another place).
    pub fn reset(&mut self) {
        *self = Triggers::default();
    }

    fn dismissed_is(&self, at: &Option<Trigger>) -> bool {
        matches!((self.dismissed, at), (Some(d), Some(a)) if d == a.range.start)
    }
}

/// A row of the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// The CLI's command (`provider-slash-command`).
    Command(CliCommand),
    /// The CLI's skill (`skill`).
    Skill(CliSkill),
}

impl Item {
    /// Its id, unique in a list (`provider-command:` and `skill:`).
    pub fn id(&self) -> String {
        match self {
            Item::Command(c) => format!("command:{}", c.name),
            Item::Skill(s) => format!("skill:{}", s.name),
        }
    }

    /// Its own one-line description: a command's description, else its
    /// argument hint; a skill's description; none without.
    pub fn description(&self) -> Option<&str> {
        let text = match self {
            Item::Command(c) => c.description.as_deref().or(c.argument_hint.as_deref()),
            Item::Skill(s) => s.description.as_deref(),
        }?;
        text.lines().map(str::trim).find(|l| !l.is_empty())
    }
}

/// A skill's source as T3 Code badges it under `/`.
pub fn badge(source: SkillSource) -> &'static str {
    match source {
        SkillSource::App => "App",
        SkillSource::Repo => "Repo",
        SkillSource::Project => "Project",
        SkillSource::Personal => "Personal",
        SkillSource::System => "System",
        SkillSource::Provider => "Provider",
    }
}

/// The menu's rows for `query` (`slashCommandItemsForPromptPosition`, then
/// `searchSlashCommandItems`): the commands only at the message's start
/// (`at_start`), then the skills; with no query in that order, else ranked
/// by score, ties by kind and name.
pub fn search(extras: &CliExtras, query: &str, at_start: bool) -> Vec<Item> {
    let items: Vec<Item> = extras
        .commands
        .iter()
        .filter(|_| at_start)
        .cloned()
        .map(Item::Command)
        .chain(extras.skills.iter().cloned().map(Item::Skill))
        .collect();
    let query = query.trim().trim_start_matches('/').to_lowercase();
    if query.is_empty() {
        return items;
    }
    let mut ranked: Vec<(u64, String, Item)> = items
        .into_iter()
        .filter_map(|item| {
            let score = score_item(&item, &query)?;
            let tie = match &item {
                Item::Command(c) => format!("1\u{0}{}", c.name),
                Item::Skill(s) => format!("2\u{0}{}", s.name),
            };
            Some((score, tie, item))
        })
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().map(|(_, _, item)| item).collect()
}

/// `scoreSlashCommandItem`.
fn score_item(item: &Item, query: &str) -> Option<u64> {
    match item {
        Item::Skill(skill) => {
            if query == "skill" {
                return Some(0);
            }
            let skill_query = query.strip_prefix("skill:").unwrap_or(query);
            let score = if skill_query.is_empty() {
                Some(0)
            } else {
                score_skill(skill, skill_query)
            };
            score.or_else(|| "skill".starts_with(query).then_some(u64::MAX))
        }
        Item::Command(command) => {
            let name = command.name.to_lowercase();
            let description = item.description().unwrap_or("").to_lowercase();
            [
                score_query(&name, query, &NAME, &['-', '_', '/']),
                score_query(&description, query, &DESCRIPTION, &BOUNDARY),
            ]
            .into_iter()
            .flatten()
            .min()
        }
    }
}

/// `scoreProviderSkill`: the name, the display name (the name: the seam's
/// skills have no other), the description and the source (T3 Code's
/// scope).
pub fn score_skill(skill: &CliSkill, query: &str) -> Option<u64> {
    let name = skill.name.to_lowercase();
    let description = skill.description.as_deref().unwrap_or("").to_lowercase();
    let scope = badge(skill.source).to_lowercase();
    [
        score_query(&name, query, &NAME, &['-', '_', '/']),
        score_query(&name, query, &LABEL, &BOUNDARY),
        score_query(&description, query, &SKILL_DESCRIPTION, &BOUNDARY),
        score_query(&scope, query, &SCOPE, &BOUNDARY),
    ]
    .into_iter()
    .flatten()
    .min()
}

/// A field's bases: exact, prefix, word boundary, contains, fuzzy.
struct Bases {
    exact: u64,
    prefix: Option<u64>,
    boundary: Option<u64>,
    includes: Option<u64>,
    fuzzy: Option<u64>,
}

const NAME: Bases = Bases {
    exact: 0,
    prefix: Some(2),
    boundary: Some(4),
    includes: Some(6),
    fuzzy: Some(100),
};
const LABEL: Bases = Bases {
    exact: 1,
    prefix: Some(3),
    boundary: Some(5),
    includes: Some(7),
    fuzzy: Some(110),
};
const DESCRIPTION: Bases = Bases {
    exact: 20,
    prefix: Some(22),
    boundary: Some(24),
    includes: Some(26),
    fuzzy: None,
};
const SKILL_DESCRIPTION: Bases = Bases {
    exact: 30,
    prefix: Some(32),
    boundary: Some(34),
    includes: Some(36),
    fuzzy: None,
};
const SCOPE: Bases = Bases {
    exact: 40,
    prefix: Some(42),
    boundary: None,
    includes: Some(44),
    fuzzy: None,
};
/// `scoreQueryMatch`'s default boundary markers.
const BOUNDARY: [char; 4] = [' ', '-', '_', '/'];

/// `scoreQueryMatch`: `value` and `query` trimmed and lowercased.
fn score_query(value: &str, query: &str, bases: &Bases, markers: &[char]) -> Option<u64> {
    if value.is_empty() || query.is_empty() {
        return None;
    }
    let chars = |s: &str| s.chars().count() as u64;
    let penalty = chars(value).saturating_sub(chars(query)).min(64);
    if value == query {
        return Some(bases.exact);
    }
    if let Some(base) = bases.prefix
        && value.starts_with(query)
    {
        return Some(base + penalty);
    }
    if let Some(base) = bases.boundary
        && let Some(at) = markers
            .iter()
            .filter_map(|m| value.find(&format!("{m}{query}")).map(|i| i + m.len_utf8()))
            .min()
    {
        return Some(base + chars(&value[..at]) * 2 + penalty);
    }
    if let Some(base) = bases.includes
        && let Some(at) = value.find(query)
    {
        return Some(base + chars(&value[..at]) * 2 + penalty);
    }
    bases
        .fuzzy
        .and_then(|base| subsequence(value, query).map(|s| base + s))
}

/// `scoreSubsequenceMatch`: the query's characters in order in `value`.
fn subsequence(value: &str, query: &str) -> Option<u64> {
    let value: Vec<char> = value.chars().collect();
    let query: Vec<char> = query.chars().collect();
    let mut at = 0;
    let mut first = None;
    let mut previous: Option<usize> = None;
    let mut gaps = 0;
    for (i, c) in value.iter().enumerate() {
        if *c != query[at] {
            continue;
        }
        let start = *first.get_or_insert(i);
        if let Some(p) = previous {
            gaps += i - p - 1;
        }
        previous = Some(i);
        at += 1;
        if at == query.len() {
            let span = i - start + 1 - query.len();
            let length = (value.len() - query.len()).min(64);
            return Some((start * 2 + gaps * 3 + span + length) as u64);
        }
    }
    None
}

/// The highlighted row's id (`resolveComposerMenuActiveItemId`): the one
/// moved to while the search is the same and it is still listed, else the
/// first; none with no rows.
pub fn active(
    items: &[Item],
    highlighted: Option<&(String, String)>,
    search: &str,
) -> Option<String> {
    let first = items.first()?;
    highlighted
        .filter(|(id, key)| key == search && items.iter().any(|i| i.id() == *id))
        .map(|(id, _)| id.clone())
        .or_else(|| Some(first.id()))
}

/// Down or Up from the highlighted row, round at both ends; with none
/// highlighted, Down goes to the first and Up to the last.
pub fn nudge(items: &[Item], active: Option<&str>, down: bool) -> Option<String> {
    let count = items.len();
    if count == 0 {
        return None;
    }
    let at = active.and_then(|a| items.iter().position(|i| i.id() == a));
    let next = match (at, down) {
        (Some(i), true) => (i + 1) % count,
        (Some(i), false) => (i + count - 1) % count,
        (None, true) => 0,
        (None, false) => count - 1,
    };
    Some(items[next].id())
}

/// The end of a choice's range (`extendReplacementRangeForTrailingSpace`):
/// a replacement ending in a space takes one space already after the range.
pub fn extend_for_trailing_space(text: &str, end: usize, replacement: &str) -> usize {
    if replacement.ends_with(' ') && text[end..].starts_with(' ') {
        end + 1
    } else {
        end
    }
}

/// The token id of a skill chosen from the menu, and the name it holds.
pub const SKILL_TOKEN: &str = "skill:";

/// The text a chosen skill puts in the message, which the core reads per
/// CLI (`$name`, `providers::harness::extras`).
pub fn skill_text(name: &str) -> String {
    format!("${name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(name: &str, description: &str) -> CliCommand {
        CliCommand {
            name: name.into(),
            description: Some(description.into()).filter(|d: &String| !d.is_empty()),
            argument_hint: None,
        }
    }

    fn skill(name: &str) -> CliSkill {
        CliSkill {
            name: name.into(),
            description: None,
            source: SkillSource::Personal,
        }
    }

    fn extras(commands: Vec<CliCommand>, skills: Vec<CliSkill>) -> CliExtras {
        CliExtras {
            provider: "claude-code".into(),
            commands,
            skills,
        }
    }

    fn names(items: &[Item]) -> Vec<String> {
        items.iter().map(Item::id).collect()
    }

    // `composer-logic.test.ts`, `detectComposerTrigger`.
    #[test]
    fn detects_completion_after_unicode_space() {
        for space in ["\u{3000}", "\u{a0}"] {
            let prefix = format!("日本語{space}");
            let text = format!("{prefix}/model");
            assert_eq!(
                trigger(&text, text.len()),
                Some(Trigger {
                    query: "model".into(),
                    range: prefix.len()..text.len()
                })
            );
        }
    }

    #[test]
    fn keeps_the_path_out_of_the_slash_menu() {
        for (text, caret) in [
            ("Run /tmp/build.sh", "Run /tmp/build.sh".len()),
            ("/etc/hosts", "/etc/hosts".len()),
            ("Use /etc/hosts now", "Use /et".len()),
        ] {
            assert_eq!(trigger(text, caret), None, "{text}");
        }
    }

    #[test]
    fn detects_inline_slash_skills_after_a_space_a_tab_and_a_newline() {
        for prefix in ["Use ", "Use\t", "Use\n  "] {
            let text = format!("{prefix}/skill:review later");
            let caret = format!("{prefix}/skill:review").len();
            assert_eq!(
                trigger(&text, caret),
                Some(Trigger {
                    query: "skill:review".into(),
                    range: prefix.len()..caret
                })
            );
        }
    }

    #[test]
    fn does_not_trigger() {
        for text in ["Use/review", "https://example.com/review", "Use /review "] {
            assert_eq!(trigger(text, text.len()), None, "{text}");
        }
    }

    #[test]
    fn does_not_keep_a_subcommand_trigger_active_after_model_arguments() {
        assert_eq!(trigger("/model spark", "/model spark".len()), None);
    }

    #[test]
    fn a_slash_at_the_start_or_on_a_new_line_opens_with_an_empty_query() {
        assert_eq!(
            trigger("/", 1),
            Some(Trigger {
                query: String::new(),
                range: 0..1
            })
        );
        assert_eq!(trigger("a\n/", 3).map(|t| t.range), Some(2..3));
    }

    // `useComposerTriggerState`.
    #[test]
    fn escape_keeps_the_word_closed_while_it_is_edited_and_a_caret_move_only_closes() {
        let at = |q: &str, start: usize| {
            Some(Trigger {
                query: q.into(),
                range: start..start + 1 + q.len(),
            })
        };
        let mut t = Triggers::default();
        t.edited(at("re", 0));
        assert!(t.open.is_some());
        t.dismiss();
        assert_eq!(t.open, None);
        t.edited(at("rev", 0));
        assert_eq!(t.open, None, "the same word stays dismissed");
        t.edited(None);
        t.edited(at("", 5));
        assert!(t.open.is_some(), "another word opens");
        t.caret_moved(None);
        assert_eq!(t.open, None);
        t.caret_moved(at("", 5));
        assert_eq!(t.open, None, "a caret move never opens it");
    }

    // `composer-logic.test.ts`, `extendReplacementRangeForTrailingSpace`.
    #[test]
    fn swallows_one_existing_space_after_the_range_when_the_replacement_ends_with_one() {
        assert_eq!(extend_for_trailing_space("@fi rest", 3, "@file "), 4);
        assert_eq!(extend_for_trailing_space("@firest", 3, "@file "), 3);
        assert_eq!(extend_for_trailing_space("@fi rest", 3, "@file"), 3);
        assert_eq!(extend_for_trailing_space("@fi", 3, "@file "), 3);
    }

    // `composer-logic.test.ts`, "side chat slash commands": the CLI's
    // commands only at the start.
    #[test]
    fn are_not_offered_after_the_start_of_a_message() {
        let e = extras(vec![command("fix-issue", "")], vec![skill("review")]);
        assert_eq!(
            names(&search(&e, "", false)),
            ["skill:review"],
            "mid-message: skills only"
        );
        assert_eq!(
            names(&search(&e, "", true)),
            ["command:fix-issue", "skill:review"]
        );
    }

    // `providerSkillSearch.test.ts`.
    #[test]
    fn uses_fuzzy_ranking_for_abbreviated_queries() {
        let e = extras(
            Vec::new(),
            vec![skill("gh-fix-ci"), skill("github"), skill("agent-browser")],
        );
        assert_eq!(names(&search(&e, "gfc", true)), ["skill:gh-fix-ci"]);
    }

    #[test]
    fn with_no_query_the_commands_keep_the_clis_order_then_the_skills() {
        let e = extras(
            vec![command("zeta", ""), command("alpha", "")],
            vec![skill("beta"), skill("aardvark")],
        );
        assert_eq!(
            names(&search(&e, "/", true)),
            [
                "command:zeta",
                "command:alpha",
                "skill:beta",
                "skill:aardvark"
            ]
        );
    }

    // `composerSlashCommandSearch.ts` (no test file of its own there).
    #[test]
    fn an_exact_name_comes_first_then_by_score_with_a_descriptions_match_after_the_names() {
        let e = extras(
            vec![
                command("review-pr", ""),
                command("pre-review", ""),
                command("ask", "Review the plan"),
                command("review", ""),
                command("areviewer", ""),
            ],
            Vec::new(),
        );
        assert_eq!(
            names(&search(&e, "review", true)),
            // 0; prefix 2 + 3; contains 6 + 2 + 3; boundary 4 + 8 + 4;
            // the description's prefix 22 + 9.
            [
                "command:review",
                "command:review-pr",
                "command:areviewer",
                "command:pre-review",
                "command:ask"
            ]
        );
    }

    #[test]
    fn a_tie_goes_to_the_command_then_by_name() {
        let e = extras(
            vec![command("plan", "")],
            vec![skill("plan"), skill("plat")],
        );
        assert_eq!(
            names(&search(&e, "pla", true)),
            ["command:plan", "skill:plan", "skill:plat"]
        );
    }

    #[test]
    fn the_query_skill_lists_every_skill_and_a_prefix_of_skill_keeps_the_rest_last() {
        let e = extras(
            vec![command("status", "")],
            vec![skill("review"), skill("sketch")],
        );
        assert_eq!(
            names(&search(&e, "skill", true)),
            ["skill:review", "skill:sketch"]
        );
        assert_eq!(names(&search(&e, "skill:rev", true)), ["skill:review"]);
        assert_eq!(
            names(&search(&e, "sk", true)),
            ["skill:sketch", "skill:review"],
            "sketch by name, review last, the command not at all"
        );
        assert_eq!(names(&search(&e, "zz", true)), Vec::<String>::new());
    }

    #[test]
    fn a_skill_is_found_by_its_description_and_its_source() {
        let mut s = skill("deploy");
        s.description = Some("Ships the castle".into());
        s.source = SkillSource::System;
        let e = extras(Vec::new(), vec![s, skill("other")]);
        assert_eq!(names(&search(&e, "castle", true)), ["skill:deploy"]);
        assert_eq!(names(&search(&e, "system", true)), ["skill:deploy"]);
    }

    // `composerMenuHighlight.test.ts`.
    #[test]
    fn clears_the_active_result_while_async_results_are_empty_and_resolves_against_restored_results()
     {
        let highlighted = ("skill:second".to_string(), "src".to_string());
        assert_eq!(active(&[], Some(&highlighted), "src"), None);
        let items = vec![
            Item::Skill(skill("new-result")),
            Item::Skill(skill("second")),
        ];
        assert_eq!(active(&items, None, "src"), Some("skill:new-result".into()));
        assert_eq!(
            active(&items, Some(&highlighted), "src"),
            Some("skill:second".into()),
            "kept while the search is the same"
        );
        assert_eq!(
            active(&items, Some(&highlighted), "sr"),
            Some("skill:new-result".into())
        );
    }

    // `composerCommandKey.ts`.
    #[test]
    fn down_and_up_wrap_and_with_none_highlighted_go_to_the_first_and_the_last() {
        let items = vec![Item::Skill(skill("a")), Item::Skill(skill("b"))];
        assert_eq!(nudge(&items, Some("skill:b"), true), Some("skill:a".into()));
        assert_eq!(
            nudge(&items, Some("skill:a"), false),
            Some("skill:b".into())
        );
        assert_eq!(nudge(&items, None, true), Some("skill:a".into()));
        assert_eq!(nudge(&items, None, false), Some("skill:b".into()));
        assert_eq!(nudge(&[], None, true), None);
    }

    #[test]
    fn a_rows_description_is_its_first_line_else_a_commands_hint() {
        let mut c = command("fix", "");
        c.argument_hint = Some("<issue>".into());
        assert_eq!(Item::Command(c).description(), Some("<issue>"));
        let mut s = skill("s");
        s.description = Some("\nFirst line\nsecond".into());
        assert_eq!(Item::Skill(s).description(), Some("First line"));
        assert_eq!(Item::Skill(skill("bare")).description(), None);
    }
}
