//! The Settings panel (`web/settings-panel.mjs`, tests ported from
//! `test/settings-panel.test.js`, same cases and names; inventory
//! `components.md` E.6 and E.10, `app.md` 8.1 and 8.5) and the texts of
//! its panes.
//!
//! The panel is one value with four phases: closed; opening while the
//! saved settings are read (on the pane asked for); open with the draft and
//! the last save's error; saving, during which there is no edit, no second
//! save and no closing: a save that lands closes the panel, one that fails
//! opens it again with its error.
//!
//! Every use of the seam's settings types ([`crate::SettingsView`],
//! [`crate::SettingsChange`]) goes through this module and
//! [`super::sign_in`], so a rename of theirs is one edit here.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::{
    Auth, KeySource, ProviderChange, ProviderSettings, SettingsChange, SettingsView, TitleModel,
};

/// A pane of Settings (`view`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Pane {
    /// `providers`: the Providers master-detail view, optionally focused on one provider id.
    Providers(Option<String>),
    /// `general`.
    General,
}

/// `PROVIDERS`: the Providers pane's id.
pub const PROVIDERS: &str = "providers";

impl Pane {
    /// Its top-level section id (`providers` or `general`).
    pub fn id(&self) -> &str {
        match self {
            Pane::Providers(_) => PROVIDERS,
            Pane::General => "general",
        }
    }

    /// The selected provider id inside the Providers pane, if any.
    pub fn selected_provider(&self) -> Option<&str> {
        match self {
            Pane::Providers(id) => id.as_deref(),
            Pane::General => None,
        }
    }
}

/// A provider in the draft: the core's entry, edited in place (`enabled`,
/// `hidden_models`, `model_order`), and the key typed for it.
#[derive(Clone, PartialEq)]
pub struct DraftProvider {
    /// The provider as read, with the draft's edits.
    pub entry: ProviderSettings,
    /// The key typed in Settings; empty keeps the saved one. A secret: it
    /// leaves only in [`change_of`]'s [`ProviderChange`], and `Debug`
    /// prints `***`.
    pub api_key: String,
}

impl std::fmt::Debug for DraftProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DraftProvider")
            .field("entry", &self.entry)
            .field("api_key", &"***")
            .finish()
    }
}

/// The settings as edited and not yet saved.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    /// `checkedAt`, ms since the epoch.
    pub checked_at: i64,
    /// `titleModel`.
    pub title_model: Option<TitleModel>,
    /// `shareRepo`.
    pub share_repo: Option<String>,
    /// The providers, in the core's order.
    pub providers: Vec<DraftProvider>,
    /// The settings file's place (the key rows' help).
    pub settings_file: PathBuf,
}

impl Draft {
    /// The provider `id` (an id the draft lacks is an error).
    pub fn provider(&self, id: &str) -> &DraftProvider {
        self.providers
            .iter()
            .find(|p| p.entry.id == id)
            .unwrap_or_else(|| panic!("the settings have no provider {id}"))
    }

    /// The provider `id`, to edit.
    pub fn provider_mut(&mut self, id: &str) -> &mut DraftProvider {
        self.providers
            .iter_mut()
            .find(|p| p.entry.id == id)
            .unwrap_or_else(|| panic!("the settings have no provider {id}"))
    }

    /// The providers' entries, in order.
    pub fn entries(&self) -> Vec<&ProviderSettings> {
        self.providers.iter().map(|p| &p.entry).collect()
    }

    /// The entries the window shows on `os` ([`shown_on`]).
    pub fn shown(&self, os: Os) -> Vec<&ProviderSettings> {
        self.providers
            .iter()
            .map(|p| &p.entry)
            .filter(|e| shown_on(&e.id, os))
            .collect()
    }
}

/// The draft of settings just read (`readSettings`'s `editable`): no key
/// typed.
pub fn draft_of(view: SettingsView) -> Draft {
    Draft {
        checked_at: view.checked_at,
        title_model: view.title_model,
        share_repo: view.share_repo,
        providers: view
            .providers
            .into_iter()
            .map(|entry| DraftProvider {
                entry,
                api_key: String::new(),
            })
            .collect(),
        settings_file: view.settings_file,
    }
}

/// The draft after a check (`recheckSettings`) or a fresh read pushed by
/// the core: `checkedAt` and each provider's fresh fields, keeping the
/// draft's key, `enabled`, hidden models and order, its title model and
/// repository. A provider the draft lacks comes in as read.
pub fn refreshed(draft: &Draft, fresh: SettingsView) -> Draft {
    let providers = fresh
        .providers
        .into_iter()
        .map(
            |mut entry| match draft.providers.iter().find(|p| p.entry.id == entry.id) {
                Some(kept) => {
                    entry.enabled = kept.entry.enabled;
                    entry.hidden_models = kept.entry.hidden_models.clone();
                    entry.model_order = kept.entry.model_order.clone();
                    DraftProvider {
                        entry,
                        api_key: kept.api_key.clone(),
                    }
                }
                None => DraftProvider {
                    entry,
                    api_key: String::new(),
                },
            },
        )
        .collect();
    Draft {
        checked_at: fresh.checked_at,
        title_model: draft.title_model.clone(),
        share_repo: draft.share_repo.clone(),
        providers,
        settings_file: fresh.settings_file,
    }
}

/// What a save sends (`PUT /api/settings`'s body).
pub fn change_of(draft: &Draft) -> SettingsChange {
    SettingsChange {
        title_model: draft.title_model.clone(),
        share_repo: draft.share_repo.clone(),
        providers: draft
            .providers
            .iter()
            .map(|p| ProviderChange {
                id: p.entry.id.clone(),
                enabled: p.entry.enabled,
                api_key: p.api_key.clone(),
                hidden_models: p.entry.hidden_models.clone(),
                model_order: p.entry.model_order.clone(),
            })
            .collect(),
    }
}

/// The panel (`settings-panel.mjs`).
#[derive(Clone, Debug, PartialEq)]
pub enum Panel {
    /// `closed`.
    Closed,
    /// `opening`: the saved settings are being read, to open on `view`.
    Opening {
        /// The pane to open on.
        view: Pane,
    },
    /// `open`: the draft and why the last save failed (empty: it did not).
    Open {
        /// The pane shown.
        view: Pane,
        /// The draft.
        draft: Draft,
        /// The last save's error, or empty.
        error: String,
    },
    /// `saving`: the draft on its way.
    Saving {
        /// The pane shown.
        view: Pane,
        /// The draft.
        draft: Draft,
    },
}

impl Panel {
    /// Its phase's name.
    pub fn phase(&self) -> &'static str {
        match self {
            Panel::Closed => "closed",
            Panel::Opening { .. } => "opening",
            Panel::Open { .. } => "open",
            Panel::Saving { .. } => "saving",
        }
    }

    /// The pane, none when closed.
    pub fn view(&self) -> Option<&Pane> {
        match self {
            Panel::Closed => None,
            Panel::Opening { view } | Panel::Open { view, .. } | Panel::Saving { view, .. } => {
                Some(view)
            }
        }
    }
}

/// The panel after `panel`: `next`, if it can follow it (`panelTo`). A
/// draft only in open and saving and a pane only when not closed hold by
/// the type itself (the page checks them at run time).
pub fn panel_to(panel: &Panel, next: Panel) -> Result<Panel, String> {
    let allowed: &[&str] = match panel {
        Panel::Closed => &["opening"],
        Panel::Opening { .. } => &["opening", "open", "closed"],
        Panel::Open { .. } => &["open", "saving", "closed"],
        Panel::Saving { .. } => &["open", "closed"],
    };
    if !allowed.contains(&next.phase()) {
        return Err(format!(
            "Settings cannot go from {} to {}",
            panel.phase(),
            next.phase()
        ));
    }
    Ok(next)
}

/// The draft changed by `change`, which also lets go of the last save's
/// error (`panelEdit`). Only open settings can be edited.
pub fn panel_edit(panel: &Panel, change: impl FnOnce(&mut Draft)) -> Result<Panel, String> {
    let Panel::Open { view, draft, .. } = panel else {
        return Err(format!("Settings cannot be edited while {}", panel.phase()));
    };
    let mut draft = draft.clone();
    change(&mut draft);
    Ok(Panel::Open {
        view: view.clone(),
        draft,
        error: String::new(),
    })
}

/// The draft shown, or none: closed settings and ones still opening have
/// none (`panelDraft`).
pub fn panel_draft(panel: &Panel) -> Option<&Draft> {
    match panel {
        Panel::Open { draft, .. } | Panel::Saving { draft, .. } => Some(draft),
        _ => None,
    }
}

/// The title model the draft names: a model picked, on its default effort,
/// or none, which has each chat's own model write its title
/// (`withTitleModel`).
pub fn with_title_model(draft: &mut Draft, choice: Option<(String, String)>) {
    draft.title_model = choice.map(|(provider, model)| TitleModel {
        provider,
        model,
        effort: String::new(),
    });
}

/// The repository shared builds publish to, as typed; an empty field saves
/// none, which turns sharing off (`withShareRepo`).
pub fn with_share_repo(draft: &mut Draft, text: &str) {
    let text = text.trim();
    draft.share_repo = (!text.is_empty()).then(|| text.to_string());
}

/// A provider the app can use: connected and on in Settings (`usable`).
pub fn usable(provider: &ProviderSettings) -> bool {
    provider.connected && provider.enabled
}

/// What a CLI login's Account section shows (`cliAccount`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliAccount {
    /// `connected`: the login and its CLI to run it.
    Connected,
    /// `install`: a login whose CLI is not on this machine.
    Install,
    /// `sign-in`: no login.
    SignIn,
}

/// `cliAccount`.
pub fn cli_account(provider: &ProviderSettings) -> CliAccount {
    if provider.connected {
        CliAccount::Connected
    } else if provider.signed_in {
        CliAccount::Install
    } else {
        CliAccount::SignIn
    }
}

/// The pane Settings open on when none is named: Providers while no
/// provider can be used, General once one can (`firstPane`).
pub fn first_pane<'a>(providers: impl IntoIterator<Item = &'a ProviderSettings>) -> Pane {
    if providers.into_iter().any(usable) {
        Pane::General
    } else {
        Pane::Providers(None)
    }
}

/// [`first_pane`] over the window's providers (`Update::Providers`).
pub fn first_pane_of(providers: &[crate::Provider]) -> Pane {
    if providers.iter().any(|p| p.connected && p.enabled) {
        Pane::General
    } else {
        Pane::Providers(None)
    }
}

/// A group of providers in the Add provider picker: its title and note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Way {
    /// Its id in the tree.
    pub key: &'static str,
    /// The group's title.
    pub title: &'static str,
    /// The note beside the title: a cost or a consequence.
    pub note: &'static str,
}

/// Subscription CLI sign-ins: installs the CLI if missing.
pub const SIGN_IN: Way = Way {
    key: "sign-in",
    title: "Subscriptions",
    note: "counts against your plan; installs the CLI if missing",
};

/// API key providers, OpenRouter first.
pub const API_KEY: Way = Way {
    key: "api-key",
    title: "API keys",
    note: "billed per use",
};

/// The provider whose one key reaches most models: first among the keys.
pub const MANY_MODELS_ID: &str = "openrouter";

/// Google's Antigravity CLI (`agy`), a CLI sign-in like Claude Code's: the
/// browser page, then the code it shows (`ui-seam-agy.md`).
pub const ANTIGRAVITY: &str = "antigravity";

/// The platforms the app runs on, for copy that differs by platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    /// Linux.
    Linux,
    /// Windows.
    Windows,
    /// macOS.
    Macos,
}

impl Os {
    /// The platform this build runs on.
    pub fn current() -> Os {
        if cfg!(target_os = "windows") {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Linux
        }
    }
}

/// Providers the window does not show on a platform where their harness
/// cannot run yet: no entry in Providers, no Add provider tile, no palette
/// row. Antigravity's harness runs on Linux and macOS for now.
pub const NOT_YET: [(&str, Os); 1] = [(ANTIGRAVITY, Os::Windows)];

/// Whether the window shows `id` on `os` ([`NOT_YET`]).
pub fn shown_on(id: &str, os: Os) -> bool {
    !NOT_YET.iter().any(|(p, o)| *p == id && *o == os)
}

/// Whether `provider` belongs in the configured providers master list:
/// connected, signed in, has a saved/env/typed key, has an active sign-in
/// or install, or was explicitly added in this Settings session.
pub fn is_configured(
    provider: &DraftProvider,
    active_logins: &HashSet<String>,
    added: &[String],
) -> bool {
    let e = &provider.entry;
    e.connected
        || e.signed_in
        || e.key_source.is_some()
        || !provider.api_key.trim().is_empty()
        || active_logins.contains(&e.id)
        || added.iter().any(|id| id == &e.id)
}

/// The configured providers shown in the Providers master list on `os`,
/// ordered cleanly: CLI subscriptions first, then API keys (OpenRouter
/// first).
pub fn configured_providers<'a>(
    draft: &'a Draft,
    os: Os,
    active_logins: &HashSet<String>,
    added: &[String],
) -> Vec<&'a ProviderSettings> {
    let mut subs: Vec<&ProviderSettings> = Vec::new();
    let mut keys: Vec<&ProviderSettings> = Vec::new();
    for p in &draft.providers {
        if !shown_on(&p.entry.id, os) || !is_configured(p, active_logins, added) {
            continue;
        }
        if p.entry.auth == Auth::CliLogin {
            subs.push(&p.entry);
        } else {
            keys.push(&p.entry);
        }
    }
    // Subscriptions in canonical order: Codex CLI, Claude Code, Antigravity.
    subs.sort_by_key(|e| match e.id.as_str() {
        "codex-cli" => 0,
        "claude-code" => 1,
        "antigravity" => 2,
        _ => 3,
    });
    // API keys: OpenRouter first, then the rest in core order.
    keys.sort_by_key(|e| if e.id == MANY_MODELS_ID { 0 } else { 1 });
    subs.extend(keys);
    subs
}

/// The two provider groups for the Add provider modal: Subscriptions first
/// (Codex CLI, Claude Code, Antigravity), then API keys (OpenRouter first).
pub fn addable_groups<'a>(
    providers: &[&'a ProviderSettings],
) -> Vec<(Way, Vec<&'a ProviderSettings>)> {
    let mut subs: Vec<&ProviderSettings> = providers
        .iter()
        .copied()
        .filter(|p| p.auth == Auth::CliLogin)
        .collect();
    subs.sort_by_key(|e| match e.id.as_str() {
        "codex-cli" => 0,
        "claude-code" => 1,
        "antigravity" => 2,
        _ => 3,
    });
    let mut keys: Vec<&ProviderSettings> = providers
        .iter()
        .copied()
        .filter(|p| p.auth == Auth::ApiKey)
        .collect();
    keys.sort_by_key(|e| if e.id == MANY_MODELS_ID { 0 } else { 1 });
    let mut groups = Vec::new();
    if !subs.is_empty() {
        groups.push((SIGN_IN, subs));
    }
    if !keys.is_empty() {
        groups.push((API_KEY, keys));
    }
    groups
}

/// Deterministic scrambled base text for blurred personal info: replaces
/// ASCII letters and digits with stable lookalike characters while keeping
/// structural punctuation (`@`, `.`, `/`, `\`, `-`, `_`, `:`) and length intact
/// so the real characters are never painted while hidden.
pub fn scramble_secret(text: &str) -> String {
    let mut state: u64 = 0xcbf29ce484222325;
    for b in text.bytes() {
        state ^= u64::from(b);
        state = state.wrapping_mul(0x100000001b3);
    }
    if state == 0 {
        state = 0x9e3779b97f4a7c15;
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let mapped = match ch {
            'a'..='z' => (b'a' + (state % 26) as u8) as char,
            'A'..='Z' => (b'A' + (state % 26) as u8) as char,
            '0'..='9' => (b'0' + (state % 10) as u8) as char,
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// Splits a local filesystem path that contains an OS home username into
/// `(prefix, username, suffix)` so the username segment can be blurred while
/// leaving the rest of the path readable.
pub fn split_personal_path(path: &str) -> Option<(&str, &str, &str)> {
    for prefix in ["/Users/", "/home/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            let end = rest.find('/').unwrap_or(rest.len());
            let user = &rest[..end];
            if !user.is_empty() {
                return Some((prefix, user, &rest[end..]));
            }
        }
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 10
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (path[2..].starts_with("\\Users\\") || path[2..].starts_with("/Users/"))
    {
        let sep = bytes[2] as char;
        let prefix = &path[..9];
        let rest = &path[9..];
        let end = rest.find(sep).unwrap_or(rest.len());
        let user = &rest[..end];
        if !user.is_empty() {
            return Some((prefix, user, &rest[end..]));
        }
    }
    None
}

/// Short subtitle for a provider tile in the Add provider picker.
pub fn provider_subtitle(id: &str) -> Option<&'static str> {
    match id {
        "codex-cli" => Some("ChatGPT subscription"),
        "claude-code" => Some("Claude sub or Console"),
        "antigravity" => Some("Google account"),
        "openrouter" => Some("Most models"),
        _ => None,
    }
}

/// Primary action button label in the Add provider modal for `provider`.
pub fn add_action_label(provider: &ProviderSettings) -> String {
    if provider.connected {
        return format!("Open {}", provider.label);
    }
    match provider.id.as_str() {
        "codex-cli" => "Continue with ChatGPT".into(),
        "claude-code" => "Continue with Claude".into(),
        "antigravity" => "Continue with Google".into(),
        _ => format!("Add {}", provider.label),
    }
}

/// Selecting a provider from the Add provider modal starts its sign-in
/// (or install) immediately when it is an unconnected CLI login.
pub fn connect_starts(provider: &ProviderSettings) -> bool {
    provider.auth == Auth::CliLogin && !provider.connected
}

// ---------------------------------------------------------------------
// The texts of the panes that today name the server, the browser or
// `data/settings.json`, worded for one app (the stage-four brief, agreed
// with stage three 2026-11-17 18:20): the settings file's real place comes
// from the core (`SettingsView::settings_file`), the help says "your
// browser" and "the app's environment", and the `codex` note names the app.
// They reach a person, never a model.
// ---------------------------------------------------------------------

/// The API key row's help (`ProviderPane`): saved, from the environment,
/// or neither.
pub fn key_help(source: Option<KeySource>, env_key: &str, settings_file: &Path) -> String {
    match source {
        Some(KeySource::Saved) => format!("Saved in {}.", settings_file.display()),
        Some(KeySource::Env) => format!("Read from {env_key}; a key saved here overrides it."),
        None => format!(
            "Saved in {}, never shown again. {env_key} works too.",
            settings_file.display()
        ),
    }
}

/// The key field's placeholder: dots while a key is saved.
pub fn key_placeholder(source: Option<KeySource>) -> &'static str {
    match source {
        Some(KeySource::Saved) => {
            "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}"
        }
        _ => "Paste your key",
    }
}

/// `RUNTIME_NOTES`: the rows at the end of a pane's Runtime section
/// (Cursor's are not in the app).
pub fn runtime_notes(id: &str) -> &'static [(&'static str, &'static str)] {
    match id {
        "claude-code" => &[
            ("Tools", "Only mcbench's, over MCP."),
            ("Sessions", "One per chat, resumed each turn."),
        ],
        "codex-cli" => &[
            ("Tools", "Only mcbench's, over MCP."),
            (
                "Isolation",
                "Linux: a container with no network but the model API. macOS: on the host, read-only sandbox.",
            ),
            ("Sessions", "One thread per chat, resumed each turn."),
        ],
        // The core reports no runtime for it (nothing on the host overrides
        // it): these rows are the window's, from `ui-seam-agy.md`.
        ANTIGRAVITY => &[
            ("Binary", "The app's own pinned install."),
            (
                "Config folder",
                "The app's own; a terminal sign-in is not read. Signing out clears it.",
            ),
            ("Tools", "Only mcbench's, over MCP."),
            (
                "Sessions",
                "One per turn; a follow-up resumes the chat's session.",
            ),
            (
                "Isolation",
                "The model's box (on macOS, in the app's Linux VM), with network only to Google's sign-in and model hosts.",
            ),
        ],
        _ => &[],
    }
}

/// The Loop row: shown for a provider that is not a harness.
pub const LOOP: (&str, &str) = ("Loop", "mcbench's own, with mcbench's tools.");

/// `SIGN_IN_METHODS`: a method's name on its button.
pub fn sign_in_method(method: &str) -> &'static str {
    match method {
        "claudeai" => "Claude subscription",
        "console" => "Anthropic Console",
        other => panic!("no sign-in method {other}: claudeai or console"),
    }
}

/// `SIGN_IN_HELP`, worded for the app: where the sign-in happens (the
/// buttons name the accounts).
pub fn sign_in_help(id: &str) -> &'static str {
    match id {
        "claude-code" | ANTIGRAVITY => "The sign-in page opens in your browser.",
        "codex-cli" => "The sign-in page opens in your browser and asks for a code shown here.",
        other => panic!("{other} has no sign-in"),
    }
}

/// `SIGN_IN_NEXT`: what to do on the sign-in page.
pub fn sign_in_next(id: &str) -> &'static str {
    match id {
        "claude-code" | ANTIGRAVITY => "Sign in there, then paste the code it shows below.",
        "codex-cli" => "Sign in there with the code below; this pane updates when you finish.",
        other => panic!("{other} has no sign-in"),
    }
}

/// The Models section's line for a provider not connected.
pub fn models_not_connected(provider: &ProviderSettings) -> String {
    let what = if provider.env_key.is_some() {
        "Add a key".to_string()
    } else if cli_account(provider) == CliAccount::Install {
        format!(
            "Install {}",
            provider
                .sign_in
                .as_ref()
                .expect("a CLI login has a sign-in")
                .program
                .title
        )
    } else {
        "Sign in".to_string()
    };
    format!("{what} to list {}'s models.", provider.label)
}

/// `ago(iso)`: how long ago `at` was (ms), as the re-check button says it:
/// `just now` under 10 s, then seconds, minutes, hours.
pub fn ago(at: i64, now: i64) -> String {
    let seconds = ((now - at) as f64 / 1000.).round().max(0.) as i64;
    if seconds < 10 {
        "just now".into()
    } else if seconds < 60 {
        format!("{seconds}s ago")
    } else if seconds < 3600 {
        format!("{}m ago", seconds / 60)
    } else {
        format!("{}h ago", seconds / 3600)
    }
}

/// When [`ago`]'s text next changes (ms since the epoch): the coarsest
/// step the text needs, so the `Checked` clock wakes no more than that.
pub fn ago_changes_at(at: i64, now: i64) -> i64 {
    let elapsed = (now - at).max(0);
    // `ago` rounds to the nearest second: a second's text starts half a
    // second before it.
    let second = |n: i64| at + n * 1000 - 500;
    let seconds = ((elapsed as f64) / 1000.).round() as i64;
    if seconds < 10 {
        second(10)
    } else if seconds < 60 {
        second(seconds + 1)
    } else if seconds < 3600 {
        second((seconds / 60 + 1) * 60)
    } else {
        second((seconds / 3600 + 1) * 3600)
    }
}

/// The vote count the danger zone read (`DangerZone`'s `votes`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Votes {
    /// Counting (`null`).
    Counting,
    /// The count.
    Count(u64),
    /// The read failed with this.
    Unknown(String),
}

/// The confirm's question.
pub fn votes_question(votes: &Votes) -> String {
    match votes {
        Votes::Unknown(_) => "Delete every vote?".into(),
        Votes::Count(1) => "Delete the only vote?".into(),
        Votes::Count(n) => format!("Delete all {n} votes?"),
        // par-shell (E.3): the page's button is disabled while counting
        // (`votes === null`), so its question is never asked then.
        Votes::Counting => panic!("the danger zone asks only once the votes are counted"),
    }
}

/// The danger zone's button: its text and whether it is enabled.
pub fn votes_button(votes: &Votes) -> (&'static str, bool) {
    match votes {
        Votes::Counting => ("Clear leaderboard", false),
        Votes::Count(0) => ("No votes", false),
        _ => ("Clear leaderboard", true),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn entry(id: &str, connected: bool, enabled: bool) -> ProviderSettings {
        ProviderSettings {
            id: id.into(),
            label: "x".into(),
            auth: Auth::ApiKey,
            harness: false,
            env_key: None,
            connected,
            enabled,
            key_source: None,
            signed_in: false,
            account: None,
            plan: None,
            version: None,
            summary: String::new(),
            hidden_models: Vec::new(),
            model_order: Vec::new(),
            runtime: None,
            sign_in: None,
            endpoint: None,
            protocol: String::new(),
        }
    }

    fn draft() -> Draft {
        Draft {
            checked_at: 0,
            title_model: Some(TitleModel {
                provider: "p".into(),
                model: "m".into(),
                effort: String::new(),
            }),
            share_repo: None,
            providers: Vec::new(),
            settings_file: PathBuf::from("settings.json"),
        }
    }

    fn open(view: Pane, draft: Draft, error: &str) -> Panel {
        Panel::Open {
            view,
            draft,
            error: error.into(),
        }
    }

    #[test]
    fn the_panel_opens_from_a_read_saves_once_and_closes_only_when_not_saving() {
        let draft = draft();
        let mut panel = Panel::Closed;
        assert_eq!(panel_draft(&panel), None);
        panel = panel_to(
            &panel,
            Panel::Opening {
                view: Pane::General,
            },
        )
        .unwrap();
        // Another pane asked for while the read is on its way.
        panel = panel_to(
            &panel,
            Panel::Opening {
                view: Pane::Providers(Some("openrouter".into())),
            },
        )
        .unwrap();
        assert_eq!(panel_draft(&panel), None);
        let view = panel.view().unwrap().clone();
        panel = panel_to(&panel, open(view.clone(), draft.clone(), "")).unwrap();
        assert_eq!(panel_draft(&panel), Some(&draft));
        panel = panel_to(
            &panel,
            Panel::Saving {
                view: view.clone(),
                draft: draft.clone(),
            },
        )
        .unwrap();
        assert_eq!(panel_draft(&panel), Some(&draft));
        // No second save, and no opening anew, while one is on its way.
        let saving = Panel::Saving {
            view: view.clone(),
            draft: draft.clone(),
        };
        assert!(
            panel_to(&panel, saving)
                .unwrap_err()
                .contains("cannot go from saving to saving")
        );
        assert!(
            panel_to(
                &panel,
                Panel::Opening {
                    view: Pane::General
                }
            )
            .unwrap_err()
            .contains("cannot go from saving to opening")
        );
        // A failed save opens the panel again with its error; one that
        // lands closes it.
        let failed = panel_to(&panel, open(view, draft.clone(), "Choose a title model")).unwrap();
        assert!(matches!(&failed, Panel::Open { error, .. } if error == "Choose a title model"));
        assert_eq!(panel_to(&panel, Panel::Closed).unwrap(), Panel::Closed);
        // A read that fails closes the opening.
        assert_eq!(
            panel_to(
                &Panel::Opening {
                    view: Pane::General
                },
                Panel::Closed
            )
            .unwrap(),
            Panel::Closed
        );
        assert!(
            panel_to(&Panel::Closed, open(Pane::General, draft.clone(), ""))
                .unwrap_err()
                .contains("cannot go from closed to open")
        );
        assert!(
            panel_to(
                &Panel::Closed,
                Panel::Saving {
                    view: Pane::General,
                    draft
                }
            )
            .unwrap_err()
            .contains("cannot go from closed to saving")
        );
        // The page's two last cases (an open panel without a draft, a
        // closed one on a pane) cannot be written: the type holds a draft
        // in open and saving only, and a pane everywhere but closed.
    }

    #[test]
    fn only_open_settings_are_edited_and_an_edit_lets_go_of_the_last_saves_error() {
        let draft = draft();
        let panel = open(Pane::General, draft.clone(), "Choose a title model");
        let edited = panel_edit(&panel, |d| {
            d.title_model = Some(TitleModel {
                provider: "p".into(),
                model: "n".into(),
                effort: String::new(),
            })
        })
        .unwrap();
        let mut expected = draft.clone();
        expected.title_model.as_mut().unwrap().model = "n".into();
        assert_eq!(edited, open(Pane::General, expected, ""));
        let saving = Panel::Saving {
            view: Pane::General,
            draft,
        };
        assert!(
            panel_edit(&saving, |_| {})
                .unwrap_err()
                .contains("cannot be edited while saving")
        );
        assert!(
            panel_edit(&Panel::Closed, |_| {})
                .unwrap_err()
                .contains("cannot be edited while closed")
        );
        assert!(
            panel_edit(
                &Panel::Opening {
                    view: Pane::General
                },
                |_| {}
            )
            .unwrap_err()
            .contains("cannot be edited while opening")
        );
    }

    #[test]
    fn the_title_model_is_a_model_picked_or_null_for_the_chats_own_model_and_saves_as_such() {
        let mut d = draft();
        d.title_model = None;
        let mut panel = panel_to(
            &Panel::Opening {
                view: Pane::General,
            },
            open(Pane::General, d, ""),
        )
        .unwrap();
        panel = panel_edit(&panel, |d| {
            with_title_model(d, Some(("google".into(), "gemini-2.5-flash".into())))
        })
        .unwrap();
        assert_eq!(
            panel_draft(&panel).unwrap().title_model,
            Some(TitleModel {
                provider: "google".into(),
                model: "gemini-2.5-flash".into(),
                effort: String::new()
            })
        );
        panel = panel_edit(&panel, |d| with_title_model(d, None)).unwrap();
        assert_eq!(panel_draft(&panel).unwrap().title_model, None);
        assert_eq!(change_of(panel_draft(&panel).unwrap()).title_model, None);
    }

    #[test]
    fn the_repository_for_shared_builds_saves_as_typed_and_empty_saves_null() {
        let mut panel = panel_to(
            &Panel::Opening {
                view: Pane::General,
            },
            open(Pane::General, draft(), ""),
        )
        .unwrap();
        panel = panel_edit(&panel, |d| with_share_repo(d, " owner/builds ")).unwrap();
        assert_eq!(
            panel_draft(&panel).unwrap().share_repo.as_deref(),
            Some("owner/builds")
        );
        panel = panel_edit(&panel, |d| with_share_repo(d, "  ")).unwrap();
        assert_eq!(change_of(panel_draft(&panel).unwrap()).share_repo, None);
    }

    #[test]
    fn settings_open_on_providers_while_no_provider_can_be_used_and_on_general_once_one_can() {
        assert_eq!(PROVIDERS, "providers");
        assert_eq!(first_pane(&[]), Pane::Providers(None));
        let off = entry("openrouter", false, true);
        assert_eq!(first_pane([&off]), Pane::Providers(None));
        // Connected but off in Settings is not usable.
        let unused = entry("openrouter", true, false);
        assert!(!usable(&unused));
        assert_eq!(first_pane([&unused]), Pane::Providers(None));
        let claude = entry("claude-code", true, true);
        assert_eq!(first_pane([&off, &claude]), Pane::General);
        let mut panel = panel_to(
            &Panel::Closed,
            Panel::Opening {
                view: Pane::Providers(None),
            },
        )
        .unwrap();
        panel = panel_to(&panel, open(Pane::Providers(None), draft(), "")).unwrap();
        let turned = panel_to(
            &panel,
            open(Pane::Providers(Some("openrouter".into())), draft(), ""),
        )
        .unwrap();
        assert_eq!(
            turned.view(),
            Some(&Pane::Providers(Some("openrouter".into())))
        );
    }

    #[test]
    fn addable_groups_order_subscriptions_then_api_keys_with_openrouter_first() {
        let every = [
            "openrouter",
            "openai",
            "anthropic",
            "groq",
            "google",
            "qwencloud",
            "claude-code",
            "codex-cli",
            "antigravity",
        ];
        let providers: Vec<ProviderSettings> = every
            .iter()
            .map(|id| {
                let mut p = entry(id, *id == "codex-cli", true);
                p.label = (*id).into();
                p.summary = "No key".into();
                if matches!(*id, "claude-code" | "codex-cli" | "antigravity") {
                    p.auth = Auth::CliLogin;
                    p.harness = true;
                }
                p
            })
            .collect();
        let refs: Vec<&ProviderSettings> = providers.iter().collect();
        let groups = addable_groups(&refs);
        let ids = |n: usize| {
            groups[n]
                .1
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            groups.iter().map(|(w, _)| w.key).collect::<Vec<_>>(),
            ["sign-in", "api-key"]
        );
        assert_eq!(ids(0), ["codex-cli", "claude-code", "antigravity"]);
        assert_eq!(
            ids(1),
            [
                "openrouter",
                "openai",
                "anthropic",
                "groq",
                "google",
                "qwencloud"
            ]
        );
    }

    #[test]
    fn a_check_keeps_the_drafts_edits_and_takes_the_fresh_fields() {
        let mut first = entry("openrouter", false, true);
        first.summary = "No key".into();
        let mut d = draft_of(SettingsView {
            checked_at: 1,
            title_model: None,
            share_repo: Some("o/r".into()),
            providers: vec![first.clone()],
            settings_file: PathBuf::from("a/settings.json"),
        });
        d.provider_mut("openrouter").api_key = "sk-test-0000".into();
        d.provider_mut("openrouter").entry.enabled = false;
        d.provider_mut("openrouter").entry.hidden_models = vec!["m".into()];
        let mut fresh = first;
        fresh.connected = true;
        fresh.summary = "Key saved".into();
        let next = refreshed(
            &d,
            SettingsView {
                checked_at: 2,
                title_model: None,
                share_repo: None,
                providers: vec![fresh],
                settings_file: PathBuf::from("a/settings.json"),
            },
        );
        let p = next.provider("openrouter");
        assert_eq!(next.checked_at, 2);
        assert_eq!(next.share_repo.as_deref(), Some("o/r"));
        assert!(p.entry.connected && !p.entry.enabled);
        assert_eq!(p.entry.summary, "Key saved");
        assert_eq!(p.entry.hidden_models, ["m"]);
        assert_eq!(p.api_key, "sk-test-0000");
        assert_eq!(change_of(&next).providers[0].api_key, "sk-test-0000");
    }

    #[test]
    fn a_typed_key_never_prints() {
        let mut d = draft();
        d.providers.push(DraftProvider {
            entry: entry("openai", false, true),
            api_key: "sk-test-0000".into(),
        });
        let change = change_of(&d);
        for text in [
            format!("{d:?}"),
            format!("{change:?}"),
            format!(
                "{:?}",
                Panel::Open {
                    view: Pane::General,
                    draft: d.clone(),
                    error: String::new()
                }
            ),
        ] {
            assert!(!text.contains("sk-test-0000"), "{text}");
            assert!(text.contains("***"));
        }
    }

    #[test]
    fn checked_reads_its_largest_unit_and_wakes_when_the_text_changes() {
        let at = 1_000_000;
        assert_eq!(ago(at, at + 9_000), "just now");
        assert_eq!(ago(at, at + 12_000), "12s ago");
        assert_eq!(ago(at, at + 61_000), "1m ago");
        assert_eq!(ago(at, at + 2 * 86_400_000), "48h ago");
        for now in [
            at,
            at + 9_400,
            at + 12_000,
            at + 59_000,
            at + 61_000,
            at + 3_700_000,
        ] {
            let next = ago_changes_at(at, now);
            assert!(next > now, "{now}");
            assert_ne!(ago(at, next - 1), ago(at, next), "{now}");
            assert_eq!(ago(at, now), ago(at, next - 1), "{now}");
        }
    }

    #[test]
    fn the_danger_zone_asks_by_the_count() {
        assert_eq!(votes_question(&Votes::Count(1)), "Delete the only vote?");
        assert_eq!(votes_question(&Votes::Count(7)), "Delete all 7 votes?");
        assert_eq!(
            votes_question(&Votes::Unknown("x".into())),
            "Delete every vote?"
        );
        assert_eq!(votes_button(&Votes::Counting), ("Clear leaderboard", false));
        assert_eq!(votes_button(&Votes::Count(0)), ("No votes", false));
        assert_eq!(votes_button(&Votes::Count(3)), ("Clear leaderboard", true));
        assert_eq!(
            votes_button(&Votes::Unknown("x".into())),
            ("Clear leaderboard", true)
        );
    }

    #[test]
    fn scramble_secret_is_deterministic_and_preserves_shape() {
        let email = "ada@example.com";
        let scrambled = scramble_secret(email);
        assert_eq!(scrambled.len(), email.len());
        assert_ne!(scrambled, email);
        assert_eq!(scrambled, scramble_secret(email));
        assert_eq!(scrambled.find('@'), email.find('@'));
        assert_eq!(scrambled.rfind('.'), email.rfind('.'));
    }

    #[test]
    fn split_personal_path_extracts_home_username_across_platforms() {
        assert_eq!(
            split_personal_path("/Users/Ada/.codex"),
            Some(("/Users/", "Ada", "/.codex"))
        );
        assert_eq!(
            split_personal_path("/home/Ada/.claude"),
            Some(("/home/", "Ada", "/.claude"))
        );
        assert_eq!(
            split_personal_path(r"C:\Users\Ada\.codex"),
            Some((r"C:\Users\", "Ada", r"\.codex"))
        );
        assert_eq!(split_personal_path("/usr/local/bin/claude"), None);
        assert_eq!(split_personal_path("codex"), None);
    }
}
