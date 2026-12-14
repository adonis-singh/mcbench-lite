//! Exercise the sidebar, the modal and GPUI's restart request with the normal
//! install notifications from the stand-in.
mod common;

use common::*;
use gpui::{TestAppContext, VisualTestContext, accesskit::Role};
use mcbench_ui::{AvailableUpdates, CliUpdate, Update, dev::standin::Play};

fn offer(shell: &ShellUnderTest, vcx: &mut VisualTestContext, app: bool, cli: bool) {
    shell
        .inbox
        .0
        .lock()
        .unwrap()
        .push(Update::Updates(AvailableUpdates {
            app: app.then(|| "2.2.0".into()),
            clis: cli
                .then(|| CliUpdate {
                    program: "codex".into(),
                    current: "0.169.0".into(),
                    available: "0.177.4".into(),
                })
                .into_iter()
                .collect(),
        }));
    pump(shell, vcx);
}

fn press(vcx: &mut VisualTestContext, name: &str) {
    let snapshot = tree(vcx);
    pointer_click(vcx, named(&nodes(&snapshot), Role::Button, name));
}

#[gpui::test]
fn the_footer_only_offers_actionable_updates_and_the_modal_keeps_focus(cx: &mut TestAppContext) {
    let (shell, _, vcx) = open_standin(cx, "updates-footer", gate_fixture(), None);
    assert!(!has(&nodes(&tree(vcx)), Role::Button, "Updates available"));
    offer(&shell, vcx, false, true);
    let snapshot = tree(vcx);
    let items = nodes(&snapshot);
    let left = named(&items, Role::Button, "Settings")
        .bounding_box()
        .unwrap();
    let right = named(&items, Role::Button, "Updates available")
        .bounding_box()
        .unwrap();
    assert_eq!(left.y0, right.y0);
    assert!(right.x0 - left.x1 > 100.);
    press(vcx, "Updates available");
    let modal = tree(vcx);
    let items = nodes(&modal);
    assert!(named(&items, Role::Dialog, "Update Codex CLI?").is_modal());
    named(&items, Role::Group, "Codex CLI from 0.169.0 to 0.177.4");
    assert_eq!(focused(vcx).1.as_deref(), Some("Cancel"));
    vcx.simulate_keystrokes("tab");
    assert_eq!(focused(vcx).1.as_deref(), Some("Update"));
    vcx.simulate_keystrokes("escape");
    assert!(of_role(&nodes(&tree(vcx)), Role::Dialog).is_empty());
    press(vcx, "Updates available");
    press(vcx, "Cancel");
    assert!(of_role(&nodes(&tree(vcx)), Role::Dialog).is_empty());
    offer(&shell, vcx, false, false);
    assert!(!has(&nodes(&tree(vcx)), Role::Button, "Updates available"));
}

#[gpui::test]
fn a_cli_only_update_closes_when_done_without_restarting(cx: &mut TestAppContext) {
    let mut restart = cx.expect_restart();
    let (shell, core, vcx) = open_standin(cx, "updates-cli", gate_fixture(), None);
    offer(&shell, vcx, false, true);
    press(vcx, "Updates available");
    press(vcx, "Update");
    pump(&shell, vcx);
    assert!(named(&nodes(&tree(vcx)), Role::Button, "Updating…").is_disabled());
    for _ in 0..5 {
        core.settings_tick();
        pump(&shell, vcx);
    }
    let snapshot = tree(vcx);
    assert!(of_role(&nodes(&snapshot), Role::Dialog).is_empty());
    assert!(!has(&nodes(&snapshot), Role::Button, "Updates available"));
    assert!(restart.try_recv().unwrap().is_none());
}

#[gpui::test]
fn app_update_warns_about_active_builds_and_waits_for_the_cli(cx: &mut TestAppContext) {
    let mut restart = cx.expect_restart();
    let (shell, core, vcx) = open_standin(cx, "updates-app", gate_fixture(), None);
    core.set_turn("chat-gate", true, false, None);
    offer(&shell, vcx, true, true);
    press(vcx, "Updates available");
    let snapshot = tree(vcx);
    let dialog = named(
        &nodes(&snapshot),
        Role::Dialog,
        "Update mcbench-lite and 1 CLI?",
    );
    assert!(
        dialog
            .description()
            .unwrap()
            .contains("stop 1 running build")
    );
    press(vcx, "Update");
    pump(&shell, vcx);
    assert!(restart.try_recv().unwrap().is_none());
    for _ in 0..5 {
        core.settings_tick();
        pump(&shell, vcx);
    }
    assert!(restart.try_recv().unwrap().is_some());
}

#[gpui::test]
fn a_failed_download_leaves_retry_available_and_prevents_restart(cx: &mut TestAppContext) {
    let mut restart = cx.expect_restart();
    let (shell, core, vcx) = open_standin(cx, "updates-failed", gate_fixture(), None);
    core.settings_play(Play::InstallFails);
    offer(&shell, vcx, true, true);
    press(vcx, "Updates available");
    press(vcx, "Update");
    for _ in 0..5 {
        core.settings_tick();
        pump(&shell, vcx);
    }
    let snapshot = tree(vcx);
    assert!(!of_role(&nodes(&snapshot), Role::Alert).is_empty());
    assert!(!named(&nodes(&snapshot), Role::Button, "Update").is_disabled());
    assert!(restart.try_recv().unwrap().is_none());
}

#[gpui::test]
fn closing_during_download_does_not_restart_the_app_later(cx: &mut TestAppContext) {
    let mut restart = cx.expect_restart();
    let (shell, core, vcx) = open_standin(cx, "updates-later", gate_fixture(), None);
    offer(&shell, vcx, true, true);
    press(vcx, "Updates available");
    press(vcx, "Update");
    pump(&shell, vcx);
    press(vcx, "Close");
    for _ in 0..5 {
        core.settings_tick();
        pump(&shell, vcx);
    }
    assert!(restart.try_recv().unwrap().is_none());
    press(vcx, "Updates available");
    named(&nodes(&tree(vcx)), Role::Dialog, "Update mcbench-lite?");
    press(vcx, "Update");
    assert!(restart.try_recv().unwrap().is_some());
}

#[gpui::test]
fn narrow_windows_show_the_same_control_beside_settings(cx: &mut TestAppContext) {
    let (shell, _, vcx) = open_standin(cx, "updates-narrow", gate_fixture(), None);
    vcx.simulate_resize(gpui::size(gpui::px(410.), gpui::px(560.)));
    offer(&shell, vcx, true, true);
    pump(&shell, vcx);
    let snap = tree(vcx);
    let items = nodes(&snap);
    let settings = named(&items, Role::Button, "Settings")
        .bounding_box()
        .unwrap();
    let updates = named(&items, Role::Button, "Updates available")
        .bounding_box()
        .unwrap();
    assert!(settings.x1 <= updates.x0);
    press(vcx, "Updates available");
    let modal = tree(vcx);
    let items = nodes(&modal);
    let bounds = named(&items, Role::Dialog, "Update mcbench-lite and 1 CLI?")
        .bounding_box()
        .unwrap();
    let action = named(&items, Role::Button, "Update")
        .bounding_box()
        .unwrap();
    assert!(action.x1 <= bounds.x1 && action.y1 <= bounds.y1);
    let scale = f64::from(vcx.update(|window, _| window.scale_factor()));
    assert!(bounds.x0 >= 0. && bounds.x1 <= 410. * scale && bounds.y1 <= 560. * scale);
    press(vcx, "Cancel");
}

#[gpui::test]
fn a_new_app_release_arriving_mid_download_requires_another_confirmation(cx: &mut TestAppContext) {
    let mut restart = cx.expect_restart();
    let (shell, core, vcx) = open_standin(cx, "updates-arrival", gate_fixture(), None);
    offer(&shell, vcx, false, true);
    press(vcx, "Updates available");
    press(vcx, "Update");
    pump(&shell, vcx);
    offer(&shell, vcx, true, true);
    for _ in 0..5 {
        core.settings_tick();
        pump(&shell, vcx);
    }
    assert!(restart.try_recv().unwrap().is_none());
    named(&nodes(&tree(vcx)), Role::Dialog, "Update mcbench-lite?");
}
