//! The composer's `/` menu in the window (slash agent): the chosen CLI's
//! commands and skills over the stand-in's lists (`dev::standin::extras`),
//! T3 Code's trigger and closing rules, the keys and the pointer, a
//! command's and a skill's insertion, a model that is no CLI, the loading
//! and failed rows, the list read for the chat and replaced by a pushed
//! one, and the prompts button still opening the palette. The ranking's
//! cases are `state::slash`'s unit tests.

mod common;

use std::time::Duration;

use common::*;
use gpui::accesskit::Role;
use gpui::{TestAppContext, VisualTestContext};
use mcbench_ui::dev::standin::{EXTRAS_FAILED, MODEL, StandIn, extras_of};
use mcbench_ui::state::place::Place;
use mcbench_ui::view::chat::slash::{LOADING, NO_MATCH};

fn settle(shell: &ShellUnderTest, vcx: &mut VisualTestContext) {
    pump(shell, vcx);
    vcx.executor().advance_clock(Duration::from_millis(400));
    pump(shell, vcx);
}

fn labels(vcx: &mut VisualTestContext, role: Role) -> Vec<String> {
    let tree = tree(vcx);
    of_role(&nodes(&tree), role)
        .iter()
        .filter_map(|n| n.label())
        .collect()
}

/// The menu's rows, none while it is closed.
fn rows(vcx: &mut VisualTestContext) -> Option<Vec<String>> {
    let tree = tree(vcx);
    let nodes = nodes(&tree);
    has(&nodes, Role::ListBox, "Commands and skills").then(|| {
        of_role(&nodes, Role::ListBoxOption)
            .iter()
            .filter_map(|n| n.label())
            .collect()
    })
}

/// The highlighted row.
fn highlighted(vcx: &mut VisualTestContext) -> Option<String> {
    let tree = tree(vcx);
    of_role(&nodes(&tree), Role::ListBoxOption)
        .iter()
        .find(|n| n.is_selected() == Some(true))
        .and_then(|n| n.label())
}

fn text(shell: &ShellUnderTest, vcx: &mut VisualTestContext) -> String {
    let chat = vcx.update(|_, cx| shell.entity.read(cx).chat());
    vcx.update(|_, cx| chat.read(cx).current_draft(cx).text)
}

/// The shell at `place` with `provider`'s model chosen and the composer
/// focused; the stand-in to play with.
fn open<'a>(
    cx: &'a mut TestAppContext,
    test: &str,
    place: Place,
    provider: &str,
    configure: impl FnOnce(&StandIn),
) -> (
    ShellUnderTest,
    std::sync::Arc<StandIn>,
    &'a mut VisualTestContext,
) {
    let (shell, core, vcx) = open_bench(cx, test, Some(place), &[]);
    configure(&core);
    settle(&shell, vcx);
    let chat = vcx.update(|_, cx| shell.entity.read(cx).chat());
    let provider = provider.to_string();
    vcx.update(|_, cx| {
        let pickers = chat.read(cx).pickers();
        pickers.update(cx, |p, cx| p.pick_model(provider, MODEL.into(), cx));
    });
    settle(&shell, vcx);
    vcx.update(|window, cx| chat.update(cx, |c, cx| c.focus_composer(window, cx)));
    settle(&shell, vcx);
    (shell, core, vcx)
}

fn new_chat() -> Place {
    Place::NewChat { id: None }
}

fn type_in(shell: &ShellUnderTest, vcx: &mut VisualTestContext, typed: &str) {
    vcx.simulate_input(typed);
    settle(shell, vcx);
}

fn keys(shell: &ShellUnderTest, vcx: &mut VisualTestContext, keys: &str) {
    vcx.simulate_keystrokes(keys);
    settle(shell, vcx);
}

#[gpui::test]
fn a_slash_lists_the_clis_commands_then_its_skills_each_its_name_and_description(
    cx: &mut TestAppContext,
) {
    let (shell, _core, vcx) = open(cx, "slash-list", new_chat(), "claude-code", |_| {});
    assert_eq!(rows(vcx), None);
    type_in(&shell, vcx, "/");
    assert_eq!(
        rows(vcx).expect("the menu"),
        [
            "/fix-issue, Fix a GitHub issue by its number",
            "/standup, Summarise today's commits",
            "/castle-check, [towers]",
            "/skill:agent-browser, Drive a headless browser to check a page, Personal",
            "/skill:gh-fix-ci, Find and fix failing GitHub CI checks, Personal",
            "/skill:redstone-rules, The project's redstone conventions, Project",
            "/skill:simplify, Review changed code for reuse and quality, System",
        ]
    );
    assert_eq!(
        highlighted(vcx).as_deref(),
        Some("/fix-issue, Fix a GitHub issue by its number")
    );
    // The focus stays in the composer.
    assert_eq!(focused(vcx).1.as_deref(), Some("Message"));
}

#[gpui::test]
fn a_space_ends_the_word_and_closes_the_menu_leaving_the_text(cx: &mut TestAppContext) {
    let (shell, _core, vcx) = open(cx, "slash-space", new_chat(), "claude-code", |_| {});
    type_in(&shell, vcx, "/st");
    assert!(rows(vcx).is_some());
    type_in(&shell, vcx, " ");
    assert_eq!(rows(vcx), None);
    assert_eq!(text(&shell, vcx), "/st ");
}

#[gpui::test]
fn escape_closes_the_menu_for_that_word_and_another_word_opens_it_again(cx: &mut TestAppContext) {
    let (shell, _core, vcx) = open(cx, "slash-escape", new_chat(), "claude-code", |_| {});
    type_in(&shell, vcx, "/fi");
    assert!(rows(vcx).is_some());
    keys(&shell, vcx, "escape");
    assert_eq!(rows(vcx), None);
    assert_eq!(text(&shell, vcx), "/fi", "the text stays");
    type_in(&shell, vcx, "x");
    assert_eq!(rows(vcx), None, "Escape is remembered for the word");
    type_in(&shell, vcx, " /");
    assert!(rows(vcx).is_some(), "another word opens it");
}

#[gpui::test]
fn a_search_ranks_the_rows_and_a_slash_mid_message_lists_skills_only(cx: &mut TestAppContext) {
    let (shell, _core, vcx) = open(cx, "slash-search", new_chat(), "claude-code", |_| {});
    type_in(&shell, vcx, "/gfc");
    assert_eq!(
        rows(vcx).expect("the menu"),
        ["/skill:gh-fix-ci, Find and fix failing GitHub CI checks, Personal"]
    );
    keys(&shell, vcx, &format!("{} backspace", select_all()));
    type_in(&shell, vcx, "Use /");
    let mid = rows(vcx).expect("the menu");
    assert!(mid.iter().all(|r| r.starts_with("/skill:")), "{mid:?}");
    assert_eq!(mid.len(), 4);
    type_in(&shell, vcx, "zzz");
    assert_eq!(rows(vcx), Some(Vec::new()));
    assert!(labels(vcx, Role::Status).contains(&NO_MATCH.to_string()));
}

/// Select all (`tests/keys.rs`' `MOD`).
fn select_all() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    }
}

#[gpui::test]
fn down_and_up_move_round_and_enter_puts_the_command_in_for_its_arguments(cx: &mut TestAppContext) {
    let (shell, _core, vcx) = open(cx, "slash-keys", new_chat(), "claude-code", |_| {});
    type_in(&shell, vcx, "/");
    keys(&shell, vcx, "up");
    assert_eq!(
        highlighted(vcx).as_deref(),
        Some("/skill:simplify, Review changed code for reuse and quality, System"),
        "Up from the first is the last"
    );
    keys(&shell, vcx, "down down");
    assert_eq!(
        highlighted(vcx).as_deref(),
        Some("/standup, Summarise today's commits")
    );
    keys(&shell, vcx, "enter");
    assert_eq!(rows(vcx), None);
    assert_eq!(text(&shell, vcx), "/standup ");
    // Nothing was sent.
    assert!(
        !log_lines(&shell.log).iter().any(|l| l["action"] == "sent"),
        "Enter chose, it did not send"
    );
}

#[gpui::test]
fn tab_puts_a_skill_in_as_its_chip_whose_text_the_core_reads(cx: &mut TestAppContext) {
    let (shell, _core, vcx) = open(cx, "slash-skill", new_chat(), "claude-code", |_| {});
    type_in(&shell, vcx, "Please /gh-f");
    keys(&shell, vcx, "tab");
    assert_eq!(rows(vcx), None);
    assert_eq!(text(&shell, vcx), "Please $gh-fix-ci ");
    let chat = vcx.update(|_, cx| shell.entity.read(cx).chat());
    let tokens = vcx.update(|_, cx| {
        chat.read(cx)
            .composer()
            .read(cx)
            .tokens()
            .iter()
            .map(|t| (t.range(), t.token().text().to_string()))
            .collect::<Vec<_>>()
    });
    assert_eq!(tokens, [(7..17, "$gh-fix-ci".to_string())]);
    // The chip is no saved prompt.
    assert!(
        vcx.update(|_, cx| chat.update(cx, |c, cx| c.live_prompts(cx)))
            .is_empty()
    );
    type_in(&shell, vcx, "now");
    keys(&shell, vcx, "enter");
    let sent = log_lines(&shell.log)
        .into_iter()
        .find(|l| l["action"] == "sent")
        .expect("sent");
    assert_eq!(sent["text"], "Please $gh-fix-ci now");
}

#[gpui::test]
fn a_space_after_the_word_is_reused_by_the_choice(cx: &mut TestAppContext) {
    let (shell, _core, vcx) = open(cx, "slash-reuse", new_chat(), "claude-code", |_| {});
    type_in(&shell, vcx, "/st 5");
    let chat = vcx.update(|_, cx| shell.entity.read(cx).chat());
    vcx.update(|_, cx| {
        chat.read(cx)
            .composer()
            .update(cx, |c, cx| c.set_selected_range(3..3, cx))
    });
    settle(&shell, vcx);
    assert_eq!(rows(vcx), None, "a caret move never opens it");
    type_in(&shell, vcx, "a");
    assert!(rows(vcx).is_some());
    keys(&shell, vcx, "enter");
    assert_eq!(text(&shell, vcx), "/standup 5");
}

#[gpui::test]
fn the_pointer_highlights_a_row_and_a_click_chooses_it(cx: &mut TestAppContext) {
    let (shell, _core, vcx) = open(cx, "slash-pointer", new_chat(), "codex-cli", |_| {});
    type_in(&shell, vcx, "/");
    let tree1 = tree(vcx);
    let row = named(
        &nodes(&tree1),
        Role::ListBoxOption,
        "/skill:imagegen, Generate or edit images with the image model, System",
    );
    pointer_click(vcx, row);
    settle(&shell, vcx);
    assert_eq!(rows(vcx), None);
    assert_eq!(text(&shell, vcx), "$imagegen ");
    assert_eq!(focused(vcx).1.as_deref(), Some("Message"));
}

#[gpui::test]
fn with_a_model_that_is_no_cli_a_slash_is_plain_text(cx: &mut TestAppContext) {
    let (shell, core, vcx) = open(cx, "slash-no-cli", new_chat(), "anthropic", |_| {});
    type_in(&shell, vcx, "/");
    assert_eq!(rows(vcx), None);
    assert_eq!(text(&shell, vcx), "/");
    assert!(core.extras_asked().is_empty(), "{:?}", core.extras_asked());
    assert!(!labels(vcx, Role::Dialog).contains(&"Prompts".to_string()));
}

#[gpui::test]
fn while_the_list_is_read_one_row_says_so_then_the_rows_come(cx: &mut TestAppContext) {
    let (shell, core, vcx) = open(cx, "slash-loading", new_chat(), "claude-code", |c| {
        c.hold_extras()
    });
    type_in(&shell, vcx, "/");
    assert_eq!(rows(vcx), Some(Vec::new()));
    assert!(labels(vcx, Role::Status).contains(&LOADING.to_string()));
    core.release_extras();
    settle(&shell, vcx);
    assert_eq!(rows(vcx).expect("the menu").len(), 7);
}

#[gpui::test]
fn a_failed_read_is_the_menus_one_row_in_the_cores_words(cx: &mut TestAppContext) {
    let (shell, _core, vcx) = open(cx, "slash-failed", new_chat(), "antigravity", |c| {
        c.fail_extras(true)
    });
    type_in(&shell, vcx, "/");
    assert_eq!(rows(vcx), Some(Vec::new()));
    assert!(labels(vcx, Role::Alert).contains(&EXTRAS_FAILED.to_string()));
    keys(&shell, vcx, "escape");
    assert_eq!(rows(vcx), None);
}

#[gpui::test]
fn the_list_is_read_for_the_chosen_cli_and_chat_and_a_pushed_list_replaces_it(
    cx: &mut TestAppContext,
) {
    let lamp = Place::Chat {
        id: "chat-lamp".into(),
    };
    let (shell, core, vcx) = open(cx, "slash-read", lamp, "claude-code", |_| {});
    assert_eq!(
        core.extras_asked(),
        [("claude-code".to_string(), Some("chat-lamp".to_string()))]
    );
    let mut pushed = extras_of("claude-code");
    pushed.commands.truncate(1);
    pushed.skills.clear();
    core.push_extras("claude-code", Some("chat-lamp"), pushed);
    // Another chat's list is not this one's.
    core.push_extras("claude-code", Some("chat-gate"), extras_of("codex-cli"));
    settle(&shell, vcx);
    type_in(&shell, vcx, "/");
    assert_eq!(
        rows(vcx).expect("the menu"),
        ["/fix-issue, Fix a GitHub issue by its number"]
    );
    // Another CLI chosen: its own list.
    keys(&shell, vcx, "escape");
    let chat = vcx.update(|_, cx| shell.entity.read(cx).chat());
    vcx.update(|_, cx| {
        let pickers = chat.read(cx).pickers();
        pickers.update(cx, |p, cx| {
            p.pick_model("codex-cli".into(), "gpt-6-astra".into(), cx)
        });
    });
    settle(&shell, vcx);
    assert_eq!(
        core.extras_asked().last(),
        Some(&("codex-cli".to_string(), Some("chat-lamp".to_string())))
    );
}

#[gpui::test]
fn the_prompts_button_still_opens_the_palette_and_a_slash_never_does(cx: &mut TestAppContext) {
    let (shell, _core, vcx) = open(cx, "slash-prompts", new_chat(), "claude-code", |_| {});
    type_in(&shell, vcx, "/");
    assert!(!labels(vcx, Role::Dialog).contains(&"Prompts".to_string()));
    let tree1 = tree(vcx);
    click(
        vcx,
        named(&nodes(&tree1), Role::Button, "Insert a saved prompt"),
    );
    settle(&shell, vcx);
    assert!(labels(vcx, Role::Dialog).contains(&"Prompts".to_string()));
    assert_eq!(rows(vcx), None, "the menu closes under the palette");
    assert!(labels(vcx, Role::ListBox).contains(&"Saved prompts".to_string()));
}
