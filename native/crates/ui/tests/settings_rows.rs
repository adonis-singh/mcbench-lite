//! Settings' rows (rows agent), over the stand-in with long values
//! (`--settings long-values`: long binary and config folder paths, a long
//! settings file, a long repository and a long model id): in every pane, at
//! the window's minimum size (640 by 420) and at its default (1280 by 820),
//! a row's value and control never overlap its title or its help and stay
//! inside the row, and a model row's id never overlaps its name and stays
//! inside the row; a shortened value's copy button copies it whole. The
//! navigation and the pane never overlap, and the close button is never
//! over the pane's scrolling body.

mod common;

use std::time::Duration;

use common::*;
use gpui::accesskit::Role;
use gpui::{Bounds, Pixels, TestAppContext, VisualTestContext, px, size};
use mcbench_ui::dev::standin::{LONG_MODEL_ID, LONG_RUNTIMES, Play};
use mcbench_ui::state::settings::{Pane, shown_on};
use mcbench_ui::{Command, Core as _};

const PROVIDERS: [&str; 9] = [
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

fn settle(shell: &ShellUnderTest, vcx: &mut VisualTestContext) {
    for _ in 0..3 {
        pump(shell, vcx);
    }
    vcx.executor().advance_clock(Duration::from_millis(200));
    for _ in 0..3 {
        pump(shell, vcx);
    }
}

/// The bounds a debug selector recorded in the last frame.
fn at(vcx: &mut VisualTestContext, selector: String) -> Option<Bounds<Pixels>> {
    vcx.debug_bounds(Box::leak(selector.into_boxed_str()))
}

fn overlap(a: &Bounds<Pixels>, b: &Bounds<Pixels>) -> bool {
    a.intersect(b).size.width > px(0.5) && a.intersect(b).size.height > px(0.5)
}

fn inside(inner: &Bounds<Pixels>, outer: &Bounds<Pixels>) -> bool {
    inner.left() >= outer.left() - px(0.5) && inner.right() <= outer.right() + px(0.5)
}

/// Every overlap and overflow of the open pane's rows.
fn row_faults(vcx: &mut VisualTestContext, pane: &str) -> (Vec<String>, usize) {
    let tree = tree(vcx);
    let nodes = nodes(&tree);
    let mut faults = Vec::new();
    let mut checked = 0;
    for group in of_role(&nodes, Role::Group) {
        let Some(title) = group.label() else { continue };
        let Some(title_box) = at(vcx, format!("settings-row-title:{title}")) else {
            continue;
        };
        let row = at(vcx, format!("settings-row:{title}")).expect("a row's bounds");
        let help = at(vcx, format!("settings-row-help:{title}"));
        let mut parts = Vec::new();
        if let Some(control) = at(vcx, format!("settings-row-control:{title}")) {
            parts.push(("control", control));
        }
        // The values in it, by their text.
        let mut stack: Vec<_> = group.children().collect();
        while let Some(node) = stack.pop() {
            stack.extend(node.children());
            if node.role() == Role::Label
                && let Some(text) = node.label()
                && let Some(value) = at(vcx, format!("settings-value:{text}"))
            {
                parts.push(("value", value));
            }
        }
        for (what, part) in parts {
            checked += 1;
            if overlap(&part, &title_box) {
                faults.push(format!(
                    "{pane}: {title:?}'s {what} {part:?} overlaps its title {title_box:?}"
                ));
            }
            if let Some(help) = &help
                && overlap(&part, help)
            {
                faults.push(format!(
                    "{pane}: {title:?}'s {what} {part:?} overlaps its help {help:?}"
                ));
            }
            if !inside(&part, &row) {
                faults.push(format!(
                    "{pane}: {title:?}'s {what} {part:?} leaves its row {row:?}"
                ));
            }
        }
    }
    for item in of_role(&nodes, Role::ListItem) {
        let Some(label) = item.label() else { continue };
        let Some((_, id)) = label.rsplit_once(", ") else {
            continue;
        };
        let Some(row) = at(vcx, format!("settings-model:{id}")) else {
            continue;
        };
        let name = at(vcx, format!("settings-model-name:{id}")).expect("a model's name");
        if let Some(id_box) = at(vcx, format!("settings-model-id:{id}")) {
            checked += 1;
            if overlap(&id_box, &name) {
                faults.push(format!("{pane}: model {id}'s id overlaps its name"));
            }
            if !inside(&id_box, &row) || !inside(&name, &row) {
                faults.push(format!("{pane}: model {id}'s name or id leaves its row"));
            }
        }
    }
    (faults, checked)
}

#[gpui::test]
fn no_value_or_control_overlaps_its_row_s_title_or_help_at_the_smallest_and_default_sizes(
    cx: &mut TestAppContext,
) {
    let (shell, core, vcx) = open_standin(cx, "settings-rows", gate_fixture(), None);
    core.settings_play(Play::LongValues);
    core.send(Command::ReadSettings { refresh: true });
    // Claude Code's catalogue again, with the long id.
    core.send(Command::Models {
        provider: "claude-code".into(),
    });
    settle(&shell, vcx);
    let os = vcx.update(|_, cx| shell.entity.read(cx).os());
    let mut panes = vec![Pane::General];
    panes.extend(
        PROVIDERS
            .iter()
            .filter(|id| shown_on(id, os))
            .map(|id| Pane::Providers(Some(id.to_string()))),
    );
    let mut faults = Vec::new();
    for (width, height) in [(640., 420.), (1280., 820.)] {
        vcx.simulate_resize(size(px(width), px(height)));
        settle(&shell, vcx);
        for pane in &panes {
            vcx.update(|window, cx| {
                shell.entity.update(cx, |s, cx| {
                    s.close_settings(window, cx);
                    s.open_settings_on(Some(pane.clone()), None, window, cx)
                })
            });
            settle(&shell, vcx);
            let name = format!(
                "{width}x{height} {}",
                pane.selected_provider().unwrap_or_else(|| pane.id())
            );
            // The navigation and the pane side by side or stacked, never
            // over each other; the close button beside the pane's head,
            // never over its scrolling body.
            let part = |vcx: &mut VisualTestContext, s: &'static str| {
                vcx.debug_bounds(s).unwrap_or_else(|| panic!("{name}: {s}"))
            };
            let nav = part(vcx, "settings-nav");
            let main = part(vcx, "settings-main");
            let body = part(vcx, "settings-pane-body");
            let close = part(vcx, "settings-close");
            if overlap(&nav, &main) {
                faults.push(format!(
                    "{name}: the navigation {nav:?} overlaps the pane {main:?}"
                ));
            }
            if overlap(&close, &body) {
                faults.push(format!(
                    "{name}: the close button {close:?} is over the pane's body {body:?}"
                ));
            }
            let (found, checked) = row_faults(vcx, &name);
            assert!(checked > 0, "{name}: no row with a value or control");
            faults.extend(found);
            if *pane == Pane::Providers(Some("claude-code".into())) {
                // The long values are there to be checked.
                let tree = tree(vcx);
                let nodes = nodes(&tree);
                for text in [LONG_RUNTIMES[0].1, LONG_RUNTIMES[0].2] {
                    assert!(has(&nodes, Role::Label, text), "{name}: {text}");
                }
                // A shortened value copies whole.
                click(vcx, named(&nodes, Role::Button, "Copy the folder's path"));
                let copied = vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
                assert_eq!(copied.as_deref(), Some(LONG_RUNTIMES[0].2), "{name}");
                if width > 980. {
                    assert!(
                        of_role(&nodes, Role::ListItem)
                            .iter()
                            .any(|n| n.label().is_some_and(|l| l.ends_with(LONG_MODEL_ID))),
                        "{name}: the long model id"
                    );
                }
            }
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}
