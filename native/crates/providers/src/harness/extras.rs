//! Each CLI's own extras: the commands and skills a person can type in a
//! chat of a CLI harness (`ReadCliExtras`, the composer's `/` and `$`
//! menu), which of them mcbench never offers, and how typed text with one
//! reaches the CLI.
//!
//! What each CLI has (stage three's design, approved 2026-11-26):
//!
//! | CLI | Commands | Skills |
//! |---|---|---|
//! | Claude Code | the stream-json `initialize` answer of a probe with a chat's own loading arguments ([`claude_extras`]), its bundled skills among them | none of the person's until Claude Code runs in the box (item 12) |
//! | Codex CLI | none (`codex exec` has none) | the person's, bound into each run's `CODEX_HOME/skills` ([`codex_person_skills`]), the bundled ones Codex writes there and the chat's workspace ([`codex_skills`]) |
//! | Antigravity CLI | ACP's `available_commands_update` after a probe's `session/new` ([`agy_commands`]) | the profile's and the workspace's skill folders ([`agy_skills`]) |
//!
//! Typed text: a skill is `$name` as typed, and only Claude needs it
//! rewritten ([`claude_dispatch`]); a command is `/name args` at the start
//! of the message. For Claude only a listed command is one; any other
//! leading slash reaches the model as the text typed, guarded so Claude
//! Code does not take it for a command ([`claude_blocks`]). For agy a
//! command mcbench never runs is refused before it reaches the CLI
//! ([`refused_command`]).
//!
//! Parts of this module are ported from T3 Code (`pingdotgg/t3code` at
//! 3e0a40ff, `apps/server/src/provider/Drivers/ClaudeSkillDispatch.ts`,
//! `ClaudeSkills.ts`, `AntigravitySkills.ts`,
//! `packages/client-runtime/src/providerSkills.ts` and
//! `packages/shared/src/composerInlineTokens.ts`), rewritten in Rust: the
//! skill mention rule ([`skill_mentions`]), Claude's skill dispatch
//! ([`claude_dispatch`]), the skill frontmatter rules, the folder scans of
//! Claude's and agy's skills (with agy's `skills.json` and plugins) and the
//! sources. Their notice:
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

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::Notify;

/// How often the core reads a CLI's extras again while a chat shows them
/// (T3 Code's `PROVIDER_WORKSPACE_SNAPSHOT_TTL_MS`).
pub const RESCAN: Duration = Duration::from_secs(5 * 60);

/// One CLI's commands and skills, as the composer's menu lists them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliExtras {
    /// The provider (`claude-code`, `codex-cli`, `antigravity`).
    pub provider: String,
    /// Its commands, in the CLI's order.
    pub commands: Vec<CliCommand>,
    /// Its skills, by name.
    pub skills: Vec<CliSkill>,
}

/// A command (`/name args`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliCommand {
    /// The name, without `/`.
    pub name: String,
    /// Its one-line description, when the CLI gives one.
    pub description: Option<String>,
    /// What its arguments are, when the CLI says.
    pub argument_hint: Option<String>,
}

/// A skill (`$name`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliSkill {
    /// The name, without `$`.
    pub name: String,
    /// Its description, when its frontmatter or the CLI gives one.
    pub description: Option<String>,
    /// Where it comes from, as T3 Code badges it.
    pub source: SkillSource,
}

/// Where a skill comes from (T3 Code's `resolveProviderSkillSourceKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SkillSource {
    /// An app's plugin.
    App,
    /// A repository's.
    Repo,
    /// The chat's working folder's.
    Project,
    /// The person's own.
    Personal,
    /// The CLI's bundled skills.
    System,
    /// The CLI's, of no other kind.
    Provider,
}

/// A skill as found on disk: what the menu lists and what a send needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundSkill {
    /// Its name.
    pub name: String,
    /// Its description.
    pub description: Option<String>,
    /// Its `SKILL.md`.
    pub path: PathBuf,
    /// Its source.
    pub source: SkillSource,
    /// Claude's `disable-model-invocation`: only a person starts it.
    pub user_only: bool,
    /// Claude's `user-invocable` (false hides it from the menu).
    pub user_invocable: bool,
}

impl FoundSkill {
    /// As the menu lists it.
    pub fn listed(&self) -> CliSkill {
        CliSkill {
            name: self.name.clone(),
            description: self.description.clone(),
            source: self.source,
        }
    }

    /// The folder holding its `SKILL.md`.
    pub fn folder(&self) -> &Path {
        self.path.parent().expect("a SKILL.md is in a folder")
    }
}

/// What a turn reports of its CLI's command list, against the list the
/// last read gave: a provider keeps one, and the core reads the extras
/// again when a turn's list differs ([`ExtrasWatch::changed`]).
#[derive(Default)]
pub struct ExtrasWatch {
    names: Mutex<Option<Vec<String>>>,
    changed: Notify,
}

impl ExtrasWatch {
    /// The names a read found (every command the CLI listed, before any
    /// filter).
    pub fn read(&self, mut names: Vec<String>) {
        names.sort();
        *self.names.lock().unwrap() = Some(names);
    }

    /// The names a turn's CLI listed: a change from the last read's wakes
    /// [`ExtrasWatch::changed`]. Before any read nothing is compared.
    pub fn reported(&self, mut names: Vec<String>) {
        names.sort();
        let differs = self
            .names
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|known| *known != names);
        if differs {
            self.changed.notify_one();
        }
    }

    /// Resolves when a turn reported a list other than the last read's.
    pub async fn changed(&self) {
        self.changed.notified().await;
    }
}

// The frontmatter.

/// A frontmatter value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scalar {
    /// Text.
    Text(String),
    /// YAML's null (`null`, `~`, nothing).
    Null,
    /// A list or a map.
    Other,
}

/// A frontmatter's `key: value` pairs.
pub type Pairs = Vec<(String, Scalar)>;

/// A `SKILL.md`'s frontmatter as `key: value` pairs of its top level:
/// `None` when the file has none (T3 Code's `---` first line, then a line
/// `---`) or a line of it cannot be read. Plain, single- and double-quoted
/// scalars and `|` and `>` blocks; a value continued on indented lines is
/// folded, as YAML folds a plain scalar; a flow list or map is
/// [`Scalar::Other`].
pub fn frontmatter(text: &str) -> Option<Pairs> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut body = Vec::new();
    let mut closed = false;
    for line in lines {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        body.push(line);
    }
    if !closed {
        return None;
    }
    let mut pairs: Pairs = Vec::new();
    let mut index = 0;
    while index < body.len() {
        let line = body[index];
        index += 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if line.starts_with([' ', '\t']) {
            return None;
        }
        let (key, rest) = line.split_once(':')?;
        let key = key.trim();
        if key.is_empty() || key.contains(' ') {
            return None;
        }
        let rest = rest.trim();
        // The indented lines that follow belong to this value.
        let start = index;
        while index < body.len()
            && (body[index].starts_with([' ', '\t']) || body[index].trim().is_empty())
        {
            index += 1;
        }
        let more: Vec<&str> = body[start..index].to_vec();
        let value = scalar(rest, &more)?;
        pairs.push((key.to_owned(), value));
    }
    Some(pairs)
}

/// One value: `first` after its key, `more` its indented lines.
fn scalar(first: &str, more: &[&str]) -> Option<Scalar> {
    if more.iter().all(|l| l.trim().is_empty())
        && matches!(first, "" | "~" | "null" | "Null" | "NULL")
    {
        return Some(Scalar::Null);
    }
    if first.starts_with(['[', '{']) {
        let mut whole = vec![strip_comment(first)];
        whole.extend(more.iter().map(|l| strip_comment(l.trim())));
        let joined = whole.join(" ");
        let close = if first.starts_with('[') { ']' } else { '}' };
        return joined.trim_end().ends_with(close).then_some(Scalar::Other);
    }
    text_scalar(first, more).map(Scalar::Text)
}

/// A value that is text.
fn text_scalar(first: &str, more: &[&str]) -> Option<String> {
    let block = |literal: bool| {
        let lines: Vec<&str> = more.iter().map(|l| l.trim()).collect();
        let lines: Vec<&str> = {
            let end = lines
                .iter()
                .rposition(|l| !l.is_empty())
                .map_or(0, |i| i + 1);
            lines[..end].to_vec()
        };
        if literal {
            lines.join("\n")
        } else {
            fold(&lines)
        }
    };
    match first.chars().next() {
        Some('|') => Some(block(true)),
        Some('>') => Some(block(false)),
        Some('"') => {
            let mut whole = vec![first];
            whole.extend(more.iter().map(|l| l.trim()));
            let joined = whole.join(" ");
            let end = closing_quote(&joined)?;
            if !joined[end + 1..].trim().is_empty() && !joined[end + 1..].trim().starts_with('#') {
                return None;
            }
            serde_json::from_str::<String>(&joined[..=end]).ok()
        }
        Some('\'') => {
            let mut whole = vec![first];
            whole.extend(more.iter().map(|l| l.trim()));
            let joined = whole.join(" ");
            let inner = &joined[1..];
            let mut out = String::new();
            let mut chars = inner.chars().peekable();
            loop {
                match chars.next()? {
                    '\'' if chars.peek() == Some(&'\'') => {
                        chars.next();
                        out.push('\'');
                    }
                    '\'' => break,
                    c => out.push(c),
                }
            }
            Some(out)
        }
        _ => {
            let mut lines = vec![strip_comment(first)];
            lines.extend(more.iter().map(|l| strip_comment(l.trim())));
            Some(fold(&lines))
        }
    }
}

/// YAML's folding: lines joined by a space, an empty line a newline.
fn fold(lines: &[&str]) -> String {
    let mut out = String::new();
    let mut gap = false;
    for line in lines {
        if line.is_empty() {
            out.push('\n');
            gap = true;
            continue;
        }
        if !out.is_empty() && !gap {
            out.push(' ');
        }
        out.push_str(line);
        gap = false;
    }
    out.trim().to_owned()
}

/// A plain scalar's text before a ` #` comment.
fn strip_comment(value: &str) -> &str {
    match value.find(" #") {
        Some(at) => value[..at].trim_end(),
        None => value.trim_end(),
    }
}

/// The index of the `"` that closes the double-quoted scalar `text` opens.
fn closing_quote(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some(i),
            _ => {}
        }
    }
    None
}

/// YAML 1.1's booleans, as Claude Code reads them (T3 Code's
/// `parseFrontmatterBoolean`).
fn boolean(value: &str) -> Option<bool> {
    match value.trim().to_lowercase().as_str() {
        "true" | "yes" | "on" | "y" | "1" => Some(true),
        "false" | "no" | "off" | "n" | "0" => Some(false),
        _ => None,
    }
}

/// The text of `key`, when it is text.
fn get<'a>(pairs: &'a [(String, Scalar)], key: &str) -> Option<&'a str> {
    match pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v) {
        Some(Scalar::Text(text)) => Some(text),
        _ => None,
    }
}

/// Whether `key` is text or null where present (agy reads a skill only
/// then: T3 Code's `SkillFrontmatter`).
fn text_or_null(pairs: &[(String, Scalar)], key: &str) -> bool {
    !pairs.iter().any(|(k, v)| k == key && *v == Scalar::Other)
}

fn nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

/// A folder's entries, sorted by name; none when it is not there.
fn entries(dir: &Path) -> Result<Vec<String>, String> {
    match std::fs::read_dir(dir) {
        Ok(read) => {
            let mut names = Vec::new();
            for entry in read {
                let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
            names.sort();
            Ok(names)
        }
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(Vec::new())
        }
        Err(e) => Err(format!("{}: {e}", dir.display())),
    }
}

/// A file's text; none when it is not there.
fn read_if_there(file: &Path) -> Result<Option<String>, String> {
    match std::fs::read(file) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

/// The skills of `root`, one folder each with a `SKILL.md`, by folder
/// name, named by `name_of` (the folder and the frontmatter).
fn folder_skills(
    root: &Path,
    source: SkillSource,
    name_of: impl Fn(&str, &[(String, Scalar)]) -> Option<String>,
) -> Result<Vec<FoundSkill>, String> {
    let mut found = Vec::new();
    for entry in entries(root)? {
        if entry.starts_with('.') {
            continue;
        }
        let path = root.join(&entry).join("SKILL.md");
        let Some(text) = read_if_there(&path)? else {
            continue;
        };
        let pairs = match frontmatter(&text) {
            Some(pairs) => pairs,
            // Claude Code takes a skill without frontmatter by its folder.
            None if !text.trim_start().starts_with("---") => Vec::new(),
            None => continue,
        };
        let Some(name) = name_of(&entry, &pairs) else {
            continue;
        };
        found.push(FoundSkill {
            name,
            description: nonempty(get(&pairs, "description")),
            path,
            source,
            user_only: get(&pairs, "disable-model-invocation").and_then(boolean) == Some(true),
            user_invocable: get(&pairs, "user-invocable").and_then(boolean) != Some(false),
        });
    }
    Ok(found)
}

/// Every skill of `lists`, the first of a name kept.
fn first_of_each(lists: Vec<Vec<FoundSkill>>) -> Vec<FoundSkill> {
    let mut seen = HashSet::new();
    let mut out: Vec<FoundSkill> = lists
        .into_iter()
        .flatten()
        .filter(|s| seen.insert(s.name.clone()))
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

// Claude Code.

/// Claude Code's own commands, which mcbench never offers and refuses when
/// typed: they change the session, the model or the account, or need the
/// interactive interface or Claude Code's own tools, none of which a build
/// chat has.
pub const CLAUDE_BUILTINS: &[&str] = &[
    "add-dir",
    "agents",
    "bashes",
    "branch",
    "btw",
    "bug",
    "chrome",
    "clear",
    "color",
    "compact",
    "config",
    "context",
    "copy",
    "cost",
    "desktop",
    "diff",
    "doctor",
    "effort",
    "exit",
    "export",
    "extra-usage",
    "fast",
    "feedback",
    "fork",
    "heapdump",
    "help",
    "hooks",
    "ide",
    "init",
    "insights",
    "install-github-app",
    "install-slack-app",
    "keybindings",
    "login",
    "logout",
    "mcp",
    "memory",
    "migrate-installer",
    "mobile",
    "model",
    "output-style",
    "passes",
    "permissions",
    "plan",
    "plugin",
    "pr-comments",
    "privacy-settings",
    "quit",
    "release-notes",
    "reload-plugins",
    "remote-control",
    "remote-env",
    "rename",
    "resume",
    "review",
    "rewind",
    "sandbox",
    "security-review",
    "skills",
    "stats",
    "status",
    "statusline",
    "tasks",
    "teleport",
    "terminal-setup",
    "theme",
    "todos",
    "upgrade",
    "usage",
    "vim",
    // Measured in the pinned 2.1.311's `initialize` answer (the pinned
    // Claude test checks the kept list against it).
    "auto-mode-setup",
    "autocompact",
    "focus",
    "__remote-workflow",
    "workflow-launch-exec",
    "reload-skills",
    "recap",
    "goal",
    "list-agents",
    "team-onboarding",
];

/// Claude Code's bundled skills that need its own tools, which a build
/// chat's model does not have on the host route (`--tools ""`); each is
/// also off for the model (`claude_code::SETTINGS`' `skillOverrides`).
pub const CLAUDE_TOOL_SKILLS: [&str; 14] = [
    "run",
    "verify",
    "batch",
    "debug",
    "loop",
    "doctor",
    "claude-api",
    "run-skill-generator",
    "simplify",
    "code-review",
    "update-config",
    "fewer-permission-prompts",
    "plugin-authoring",
    "deep-research",
];

/// What the pinned Claude Code 2.1.311 lists that mcbench keeps: its
/// bundled skills that are text only. The pinned Claude test checks the
/// probe's kept list against exactly this, so a new built-in or bundled
/// skill of a later pin fails it instead of reaching the menu.
pub const CLAUDE_PINNED_KEPT: [&str; 2] = ["dataviz", "workflow-authoring"];

/// Whether mcbench never offers Claude Code's command or skill `name`.
pub fn claude_filtered(name: &str) -> bool {
    CLAUDE_BUILTINS.contains(&name) || CLAUDE_TOOL_SKILLS.contains(&name)
}

/// One command of a CLI's list (`{name, description, argumentHint}`, or
/// ACP's `{name, description, input: {hint}}`).
fn command_of(command: &Value) -> Option<CliCommand> {
    let name = command.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let text = |value: Option<&Value>| nonempty(value.and_then(Value::as_str));
    Some(CliCommand {
        name: name.to_owned(),
        description: text(command.get("description")),
        argument_hint: text(
            command
                .get("argumentHint")
                .or_else(|| command.get("input").and_then(|i| i.get("hint"))),
        ),
    })
}

/// A CLI's commands, the first of a name kept.
fn commands_of(listed: &[Value]) -> Vec<CliCommand> {
    let mut seen = HashSet::new();
    listed
        .iter()
        .filter_map(command_of)
        .filter(|c| seen.insert(c.name.clone()))
        .collect()
}

/// Claude Code's commands from its `initialize` answer's `commands`
/// (`listed`), its bundled skills among them, the filtered ones gone
/// ([`claude_filtered`]).
pub fn claude_extras(listed: &[Value]) -> Vec<CliCommand> {
    commands_of(listed)
        .into_iter()
        .filter(|c| !claude_filtered(&c.name))
        .collect()
}

// Codex CLI.

/// Codex's bundled skills that mcbench never offers.
pub const CODEX_FILTERED: [&str; 2] = ["skill-creator", "skill-installer"];

/// A Codex skill's name: its frontmatter's `name` (Codex needs one).
fn codex_name(_: &str, pairs: &[(String, Scalar)]) -> Option<String> {
    nonempty(get(pairs, "name"))
}

/// The person's Codex skills, bound into every run's `CODEX_HOME/skills`:
/// those of the login folder's `skills` (`codex_home`, Codex's own
/// bundled `.system` left out) and of `~/.agents/skills` (`home`), the
/// first of a name kept, each by its folder.
pub fn codex_person_skills(codex_home: &Path, home: &Path) -> Result<Vec<FoundSkill>, String> {
    let mut seen_folders = HashSet::new();
    let mut lists = Vec::new();
    for root in [
        codex_home.join("skills"),
        home.join(".agents").join("skills"),
    ] {
        let found = folder_skills(&root, SkillSource::Personal, codex_name)?;
        // One folder name each in CODEX_HOME/skills.
        lists.push(
            found
                .into_iter()
                .filter(|s| seen_folders.insert(s.folder().file_name().unwrap().to_os_string()))
                .collect(),
        );
    }
    Ok(first_of_each(lists))
}

/// Codex's skills for a chat: the person's (`person`), the bundled ones
/// Codex wrote in the chat's `CODEX_HOME/skills/.system` (`system`, there
/// once a turn has run; [`CODEX_FILTERED`] left out) and the workspace's
/// `.agents/skills` (`workspace`).
pub fn codex_skills(
    person: &[FoundSkill],
    system: Option<&Path>,
    workspace: Option<&Path>,
) -> Result<Vec<CliSkill>, String> {
    let mut lists = vec![person.to_vec()];
    if let Some(system) = system {
        lists.push(
            folder_skills(system, SkillSource::System, codex_name)?
                .into_iter()
                .filter(|s| !CODEX_FILTERED.contains(&s.name.as_str()))
                .collect(),
        );
    }
    if let Some(workspace) = workspace {
        lists.push(folder_skills(
            &workspace.join(".agents").join("skills"),
            SkillSource::Project,
            codex_name,
        )?);
    }
    Ok(first_of_each(lists)
        .iter()
        .filter(|s| s.user_invocable)
        .map(FoundSkill::listed)
        .collect())
}

// Antigravity CLI.

/// agy's commands that mcbench offers; every other is left out.
pub const AGY_KEPT: [&str; 10] = [
    "plan",
    "goal",
    "grill-me",
    "learn",
    "btw",
    "agy-customizations",
    "antigravity-guide",
    "swarm",
    "boost",
    "teamwork",
];

/// agy's commands that mcbench refuses when typed: they change the session,
/// the model, the account or agy's settings, or need agy's own interface.
pub const AGY_FILTERED: [&str; 44] = [
    "logout",
    "clear",
    "new",
    "model",
    "effort",
    "config",
    "settings",
    "resume",
    "switch",
    "fork",
    "branch",
    "rewind",
    "undo",
    "exit",
    "quit",
    "help",
    "keybindings",
    "statusline",
    "title",
    "voice",
    "remote-control",
    "credits",
    "usage",
    "quota",
    "feedback",
    "changelog",
    "permissions",
    "plugin",
    "plugins",
    "mcp",
    "hooks",
    "agents",
    "tasks",
    "artifact",
    "diff",
    "open",
    "codesearch",
    "copy",
    "add-dir",
    "rename",
    "schedule",
    "browser",
    "skills",
    "compact",
];

/// agy's commands from its `available_commands_update` (`listed`): only
/// [`AGY_KEPT`], and none that is one of its `skills`.
pub fn agy_commands(listed: &[Value], skills: &[CliSkill]) -> Vec<CliCommand> {
    let skill_names: HashSet<&str> = skills.iter().map(|s| s.name.as_str()).collect();
    commands_of(listed)
        .into_iter()
        .filter(|c| AGY_KEPT.contains(&c.name.as_str()) && !skill_names.contains(c.name.as_str()))
        .collect()
}

const AGY_MAX_SKILL_BYTES: usize = 1_000_000;
const AGY_MAX_SCAN_BYTES: usize = 8_000_000;
const AGY_MAX_SCAN_ENTRIES: usize = 10_000;
const AGY_MAX_INHERIT_DEPTH: usize = 10;

/// What a scan of agy's skills may still read (T3 Code's `ScanBudget`).
struct Budget {
    bytes: usize,
    entries: usize,
}

/// `AntigravitySkillsProbeError`'s two sentences.
fn exhausted(path: &Path) -> String {
    format!(
        "Antigravity skill discovery exceeded its scan limit at '{}'.",
        path.display()
    )
}

#[derive(Clone, Default)]
struct Filter {
    include: Vec<Vec<String>>,
    exclude: Vec<String>,
}

impl Filter {
    fn admits(&self, entry: &str) -> bool {
        self.include.iter().all(|g| g.iter().any(|e| e == entry))
            && !self.exclude.iter().any(|e| e == entry)
    }

    fn narrowed(&self, entry: &Value) -> Filter {
        let list = |key: &str| -> Vec<String> {
            entry
                .get(key)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut next = self.clone();
        let include = list("include_only");
        if !include.is_empty() {
            next.include.push(include);
        }
        next.exclude.extend(list("exclude"));
        next
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Directory,
    AgentRoot,
    Child,
    Manifest,
}

/// agy's frontmatter rule (T3 Code's `parseSkillFrontmatter` of
/// `AntigravitySkills.ts`): the name, else the file's name less `.md`, not
/// trimmed by agy, so a name with spaces around it is no skill.
fn agy_name(file: &str, pairs: &[(String, Scalar)]) -> Option<String> {
    if !text_or_null(pairs, "name") || !text_or_null(pairs, "description") {
        return None;
    }
    let name = get(pairs, "name")
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| file[..file.len() - 3].to_owned());
    (!name.is_empty() && name == name.trim()).then_some(name)
}

struct AgyScan {
    budget: Budget,
    found: Vec<FoundSkill>,
    names: HashSet<String>,
}

impl AgyScan {
    fn add(&mut self, path: &Path, source: SkillSource) -> Result<(), String> {
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        if file.to_lowercase() != "skill.md" || !file.ends_with(".md") {
            return Ok(());
        }
        let Some(text) = read_if_there(path)? else {
            return Ok(());
        };
        let limit = AGY_MAX_SKILL_BYTES.min(self.budget.bytes);
        // Only the frontmatter counts toward the budget.
        let used = text
            .match_indices("---")
            .nth(1)
            .map_or(text.len(), |(at, _)| at + 3);
        if used > limit {
            return Err(exhausted(path));
        }
        self.budget.bytes -= used;
        let Some(pairs) = agy_frontmatter(&text[..used]) else {
            return Ok(());
        };
        let Some(name) = agy_name(&file, &pairs) else {
            return Ok(());
        };
        if !self.names.insert(name.clone()) {
            return Ok(());
        }
        self.found.push(FoundSkill {
            name,
            description: nonempty(get(&pairs, "description")),
            path: path.to_path_buf(),
            source,
            user_only: false,
            user_invocable: true,
        });
        Ok(())
    }

    fn directory(
        &mut self,
        dir: &Path,
        source: SkillSource,
        mode: Mode,
        filter: &Filter,
    ) -> Result<(), String> {
        let Ok(meta) = std::fs::metadata(dir) else {
            return Ok(());
        };
        if meta.is_file() && mode == Mode::Manifest {
            if self.budget.entries == 0 {
                return Err(exhausted(dir));
            }
            self.budget.entries -= 1;
            let parent = dir
                .parent()
                .and_then(Path::file_name)
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if filter.admits(&parent) {
                self.add(dir, source)?;
            }
            return Ok(());
        }
        if !meta.is_dir() {
            return Ok(());
        }
        let names = entries(dir)?;
        if names.len() > self.budget.entries {
            return Err(exhausted(dir));
        }
        self.budget.entries -= names.len();
        let skill = names.iter().find(|e| e.to_lowercase() == "skill.md");
        // agy takes the automatic .agent(s)/skills roots as collections.
        if let Some(skill) = skill
            && mode != Mode::AgentRoot
        {
            let folder = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if filter.admits(&folder) {
                self.add(&dir.join(skill), source)?;
            }
            return Ok(());
        }
        if mode != Mode::Child {
            let mut children: Vec<&String> = names.iter().filter(|e| filter.admits(e)).collect();
            // agy orders children by Go's `URL.EscapedPath`.
            children.sort_by_key(|e| escaped_path(e));
            for child in children {
                self.directory(&dir.join(child), source, Mode::Child, &Filter::default())?;
            }
        }
        Ok(())
    }

    fn config(
        &mut self,
        file: &Path,
        base: &Path,
        source: SkillSource,
        filter: &Filter,
        visited: &HashSet<PathBuf>,
        depth: usize,
    ) -> Result<(), String> {
        if depth > AGY_MAX_INHERIT_DEPTH || visited.contains(file) {
            return Ok(());
        }
        let Ok(meta) = std::fs::metadata(file) else {
            return Ok(());
        };
        if !meta.is_file() {
            return Ok(());
        }
        if meta.len() as usize > AGY_MAX_SKILL_BYTES.min(self.budget.bytes) {
            return Err(exhausted(file));
        }
        let Some(text) = read_if_there(file)? else {
            return Ok(());
        };
        self.budget.bytes -= text.len();
        let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
            return Ok(());
        };
        let mut visited = visited.clone();
        visited.insert(file.to_path_buf());
        let list = |key: &str| {
            parsed
                .get(key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        let path_of = |entry: &Value| {
            entry
                .get("path")
                .and_then(Value::as_str)
                .map(|p| resolve(base, p))
        };
        for inherited in list("inherits") {
            if let Some(path) = path_of(&inherited) {
                let parent = path.parent().unwrap_or(base).to_path_buf();
                self.config(
                    &path,
                    &parent,
                    source,
                    &filter.narrowed(&inherited),
                    &visited,
                    depth + 1,
                )?;
            }
        }
        for entry in list("entries") {
            if let Some(path) = path_of(&entry) {
                self.directory(&path, source, Mode::Manifest, &filter.narrowed(&entry))?;
            }
        }
        Ok(())
    }
}

/// agy's reading of a frontmatter (T3 Code's: the text between the first
/// `---` and the next, as YAML's failsafe schema reads it).
fn agy_frontmatter(text: &str) -> Option<Pairs> {
    let start = text.find("---")? + 3;
    let end = text[start..].find("---")? + start;
    frontmatter(&format!(
        "---\n{}\n---\n",
        text[start..end].trim_matches(['\r', '\n'])
    ))
}

/// A path of a `skills.json`: absolute, or under the file's folder (agy
/// does not expand `~`).
fn resolve(base: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// Go's `URL.EscapedPath` of one name, by which agy orders a folder.
fn escaped_path(name: &str) -> String {
    let mut out = String::new();
    for byte in name.bytes() {
        let keep = byte.is_ascii_alphanumeric() || b"-._~/$&+,:;=@".contains(&byte);
        if keep {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// agy's skills (T3 Code's `discoverAntigravitySkills`): with `profile`
/// its `HOME` (the app's profile folder, whose `.gemini` is agy's) and
/// `workspace` the chat's working folder, the roots `~/.gemini/config/
/// skills`, `<workspace>/.gemini/skills`, `~/.gemini/antigravity-cli/skills`,
/// `<workspace>/.agents/skills` and `<workspace>/.agent/skills`, then the
/// `skills.json` files, then the enabled plugins' skills; the first of a
/// name kept, within T3 Code's limits.
pub fn agy_skills(profile: &Path, workspace: Option<&Path>) -> Result<Vec<CliSkill>, String> {
    let gemini = profile.join(".gemini");
    let mut scan = AgyScan {
        budget: Budget {
            bytes: AGY_MAX_SCAN_BYTES,
            entries: AGY_MAX_SCAN_ENTRIES,
        },
        found: Vec::new(),
        names: HashSet::new(),
    };
    let none = Filter::default();
    let mut roots = vec![(
        gemini.join("config").join("skills"),
        SkillSource::Personal,
        Mode::Directory,
    )];
    if let Some(workspace) = workspace {
        roots.push((
            workspace.join(".gemini").join("skills"),
            SkillSource::Project,
            Mode::Directory,
        ));
    }
    roots.push((
        gemini.join("antigravity-cli").join("skills"),
        SkillSource::Personal,
        Mode::Directory,
    ));
    if let Some(workspace) = workspace {
        roots.push((
            workspace.join(".agents").join("skills"),
            SkillSource::Project,
            Mode::AgentRoot,
        ));
        roots.push((
            workspace.join(".agent").join("skills"),
            SkillSource::Project,
            Mode::AgentRoot,
        ));
    }
    for (dir, source, mode) in roots {
        scan.directory(&dir, source, mode, &none)?;
    }
    let mut configs = Vec::new();
    if let Some(workspace) = workspace {
        configs.push((
            workspace.join(".agents").join("skills.json"),
            workspace.to_path_buf(),
            SkillSource::Project,
        ));
        configs.push((
            workspace.join(".agent").join("skills.json"),
            workspace.to_path_buf(),
            SkillSource::Project,
        ));
    }
    configs.push((
        gemini.join("config").join("skills.json"),
        gemini.join("config"),
        SkillSource::Personal,
    ));
    for (file, base, source) in configs {
        scan.config(&file, &base, source, &none, &HashSet::new(), 0)?;
    }
    let plugins = gemini.join("config").join("plugins");
    let names = entries(&plugins)?;
    if !names.is_empty() {
        let config = gemini.join("config").join("config.json");
        let disabled: HashSet<String> = match std::fs::metadata(&config) {
            Ok(meta) if meta.is_file() => {
                if meta.len() as usize > AGY_MAX_SKILL_BYTES {
                    return Err(exhausted(&config));
                }
                let text = read_if_there(&config)?.unwrap_or_default();
                serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("plugins").and_then(Value::as_object).cloned())
                    .map(|plugins| {
                        plugins
                            .iter()
                            .filter(|(_, p)| p.get("enabled") == Some(&Value::Bool(false)))
                            .map(|(name, _)| name.clone())
                            .collect()
                    })
                    .unwrap_or_default()
            }
            _ => HashSet::new(),
        };
        for plugin in names {
            if disabled.contains(&plugin) || !plugins.join(&plugin).is_dir() {
                continue;
            }
            scan.directory(
                &plugins.join(&plugin).join("skills"),
                SkillSource::App,
                Mode::Directory,
                &none,
            )?;
        }
    }
    let mut found: Vec<CliSkill> = scan.found.iter().map(FoundSkill::listed).collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

// Typed text.

/// Whether `c` is a currency sign (Unicode's `Sc`), which opens a skill
/// mention as `$` does.
fn currency(c: char) -> bool {
    matches!(c,
        '$' | '\u{a2}'..='\u{a5}' | '\u{58f}' | '\u{60b}' | '\u{7fe}' | '\u{7ff}'
        | '\u{9f2}' | '\u{9f3}' | '\u{9fb}' | '\u{af1}' | '\u{bf9}' | '\u{e3f}'
        | '\u{17db}' | '\u{20a0}'..='\u{20c0}' | '\u{a838}' | '\u{fdfc}' | '\u{fe69}'
        | '\u{ff04}' | '\u{ffe0}' | '\u{ffe1}' | '\u{ffe5}' | '\u{ffe6}'
        | '\u{11fdd}'..='\u{11fe0}' | '\u{1e2ff}' | '\u{1ecb0}')
}

fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-')
}

/// Whether a word after a currency sign is money (`5`, `9_99`, `10k`,
/// `2e6`), not a skill.
fn money(word: &str) -> bool {
    let bytes = word.as_bytes();
    if bytes.first().is_none_or(|b| !b.is_ascii_digit()) {
        return false;
    }
    let digits = bytes
        .iter()
        .take_while(|b| b.is_ascii_digit() || **b == b'_')
        .count();
    let rest = &word[digits..];
    rest.is_empty()
        || (rest.len() == 1 && "kKmMbBtT".contains(rest))
        || (rest.len() > 1
            && rest.starts_with(['e', 'E'])
            && rest[1..].bytes().all(|b| b.is_ascii_digit()))
}

/// A skill mention in typed text: where its sign starts, where it ends, and
/// its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    /// The byte where its currency sign is.
    pub start: usize,
    /// The byte after its name.
    pub end: usize,
    /// The name.
    pub name: String,
}

/// The skill mentions of `text` (T3 Code's `SKILL_MENTION_PATTERN`): a
/// currency sign at the start or after whitespace, then a name of letters,
/// digits, `:`, `_` and `-` that starts with a letter or digit and holds a
/// letter, then whitespace or the end; not money.
pub fn skill_mentions(text: &str) -> Vec<Mention> {
    let mut out = Vec::new();
    let mut previous: Option<char> = None;
    for (at, c) in text.char_indices() {
        let opens = currency(c) && previous.is_none_or(char::is_whitespace);
        previous = Some(c);
        if !opens {
            continue;
        }
        let after = at + c.len_utf8();
        let word_end = text[after..]
            .find(|c: char| c.is_whitespace())
            .map_or(text.len(), |i| after + i);
        let word = &text[after..word_end];
        if word.is_empty()
            || !word.chars().all(name_char)
            || !word.chars().next().unwrap().is_ascii_alphanumeric()
            || !word.chars().any(|c| c.is_ascii_alphabetic())
            || money(word)
        {
            continue;
        }
        out.push(Mention {
            start: at,
            end: word_end,
            name: word.to_owned(),
        });
    }
    out
}

/// Claude's message for skill mentions (T3 Code's
/// `planClaudeSkillDispatch`): Claude expands one skill per message, only
/// when `/name` starts its last text block, and everything after the name
/// is its arguments. With `skills` the skills by name (their `SKILL.md`
/// and whether only a person starts them), the first text is the whole
/// prompt with each mention as `/name` (none when the last mention opens
/// it), and the second `/name` and the text after the last mention; an
/// earlier person-only skill gets `"[The user invoked this skill. Follow the
/// instructions at: <path>]"` after it. `None` when no mention names one of
/// `skills`.
pub fn claude_dispatch(
    prompt: &str,
    skills: &HashMap<String, (PathBuf, bool)>,
) -> Option<(Option<String>, String)> {
    let mentions: Vec<(Mention, &(PathBuf, bool))> = skill_mentions(prompt)
        .into_iter()
        .filter_map(|m| skills.get(&m.name).map(|s| (m, s)))
        .collect();
    let (last, _) = mentions.last()?;
    let mut annotated: HashSet<&str> = HashSet::from([last.name.as_str()]);
    let mut whole = String::new();
    let mut cursor = 0;
    for (mention, (path, user_only)) in &mentions {
        whole.push_str(&prompt[cursor..mention.start]);
        whole.push('/');
        whole.push_str(&mention.name);
        if *user_only && annotated.insert(mention.name.as_str()) {
            whole.push_str(&format!(
                " [The user invoked this skill. Follow the instructions at: {}]",
                path.display()
            ));
        }
        cursor = mention.end;
    }
    whole.push_str(&prompt[cursor..]);
    let leading = (!prompt[..last.start].trim().is_empty()).then(|| whole.trim_end().to_owned());
    let command = format!("/{}{}", last.name, &prompt[last.end..])
        .trim_end()
        .to_owned();
    Some((leading, command))
}

/// The command `text` starts with: `/name` with a name of letters, digits,
/// `:`, `_` and `-` that starts with a letter or digit, then whitespace or
/// the end (a word with a second `/`, a path, is none).
pub fn leading_command(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('/')?;
    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
    let name = &rest[..end];
    (!name.is_empty()
        && name.chars().all(name_char)
        && name.chars().next().unwrap().is_ascii_alphanumeric())
    .then_some(name)
}

/// What a person reads when the message starts with a command of the CLI's
/// own that mcbench does not run (`whose` is the CLI's possessive, `Claude
/// Code's`).
pub fn refusal(name: &str, whose: &str) -> String {
    format!("/{name} is one of {whose} own commands, which mcbench does not run in a chat")
}

/// The refusal of a message that starts with a command mcbench never runs
/// for `harness` (`antigravity`), or none. Claude has none: what it must
/// not run is guarded instead ([`claude_blocks`]).
pub fn refused_command(harness: &str, text: &str) -> Option<String> {
    let name = leading_command(text)?;
    match harness {
        "antigravity" if AGY_FILTERED.contains(&name) => {
            Some(refusal(name, "the Antigravity CLI's"))
        }
        _ => None,
    }
}

/// What starts a last text block that leads with a slash but is no listed
/// command: a zero-width space. Claude Code 2.1 reads a command from a
/// message only when its last text block, trimmed, starts with `/`
/// (JavaScript's `trim` leaves U+200B), so the text reaches the model as
/// typed, with this one invisible character before it.
pub const SLASH_GUARD: char = '\u{200b}';

/// Claude Code's text blocks for a turn's prompt `sections` (the notes or
/// history, then the request, last): a request that starts with one of the
/// `listed` commands is its own last block, where Claude reads a command; a
/// request that mentions one of `skills` ends in Claude's skill message
/// ([`claude_dispatch`]); any other prompt is one block, and when that
/// block leads with a slash it starts with [`SLASH_GUARD`], so a typed
/// `/build a house` (or a command mcbench does not list) reaches the model
/// as text.
pub fn claude_blocks(
    sections: &[String],
    skills: &HashMap<String, (PathBuf, bool)>,
    listed: &HashSet<String>,
) -> Vec<String> {
    let Some((request, earlier)) = sections.split_last() else {
        return vec![String::new()];
    };
    let leading = earlier.join("\n\n");
    let mut blocks = Vec::new();
    if leading_command(request).is_some_and(|name| listed.contains(name)) {
        if !leading.is_empty() {
            blocks.push(leading);
        }
        blocks.push(request.clone());
        return blocks;
    }
    match claude_dispatch(request, skills) {
        Some((first, command)) => {
            let first = [Some(leading), first]
                .into_iter()
                .flatten()
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            if !first.is_empty() {
                blocks.push(first);
            }
            blocks.push(command);
        }
        None => {
            let text = sections.join("\n\n");
            blocks.push(if text.trim_start().starts_with('/') {
                format!("{SLASH_GUARD}{text}")
            } else {
                text
            });
        }
    }
    blocks
}

/// agy's prompt text for `sections` (the notes or history, then the
/// request): a request that starts with a command comes first, where agy
/// reads one; otherwise the sections in order.
pub fn agy_text(sections: &[String]) -> String {
    match sections.split_last() {
        Some((request, earlier)) if leading_command(request).is_some() && !earlier.is_empty() => {
            format!("{request}\n\n{}", earlier.join("\n\n"))
        }
        _ => sections.join("\n\n"),
    }
}

#[cfg(test)]
mod tests;
