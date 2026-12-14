//! The local update dialog. CLI downloads use the same installer as Settings.
//! Only a verified, staged app release is offered for restart.
use std::collections::HashMap;

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::super::controls::{Button, Kind, fonts};
use super::super::theme::{self, TextKind, colour, shadow};
use super::super::{FocusNext, FocusPrevious, icons, keys};
use super::{APP_NAME, Shell};
use crate::state::{layers::Layer, quit, setup, vendor};
use crate::{AvailableUpdates, Command, InstallView};

#[derive(Default)]
pub(super) struct Updates {
    available: AvailableUpdates,
    installs: HashMap<String, InstallView>,
    dialog: Option<Dialog>,
}

struct Dialog {
    back: Option<FocusHandle>,
    cancel: FocusHandle,
    confirm: FocusHandle,
    // Closing the dialog withdraws consent to restart. Downloads continue.
    restart_after: Option<String>,
}

impl Updates {
    fn visible(&self) -> bool {
        self.available.app.is_some() || !self.available.clis.is_empty()
    }

    fn busy(&self) -> bool {
        self.installs.values().any(|i| i.state == "running")
    }
}

impl Shell {
    pub(super) fn available_updates(
        &mut self,
        available: AvailableUpdates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.updates.available = available;
        let visible = self.updates.visible();
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.updates_available = visible;
            cx.notify();
        });
        if !visible && self.updates.dialog.is_some() {
            self.close_updates(window, cx);
        }
    }

    pub(in crate::view) fn open_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.updates.visible() || self.updates.dialog.is_some() {
            return;
        }
        let dialog = Dialog {
            back: window.focused(cx),
            cancel: cx.focus_handle().tab_stop(true),
            confirm: cx.focus_handle().tab_stop(true),
            restart_after: None,
        };
        let this = cx.entity().downgrade();
        keys::open_layer(cx, Layer::Updates, move |window, cx| {
            let _ = this.update(cx, |s, cx| s.close_updates(window, cx));
        });
        window.focus(&dialog.cancel, cx);
        self.updates.dialog = Some(dialog);
        cx.notify();
    }

    fn close_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.updates.dialog.take() else {
            return;
        };
        keys::close_layer(cx, Layer::Updates);
        if let Some(back) = dialog.back.filter(|_| self.updates.visible()) {
            window.focus(&back, cx);
        } else if self.drawer_shown() {
            self.sidebar.update(cx, |b, cx| b.focus_current(window, cx));
        } else {
            self.chat.update(cx, |c, cx| c.focus_composer(window, cx));
        }
        cx.notify();
    }

    fn apply_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.updates.busy() {
            return;
        }
        let Some(dialog) = &mut self.updates.dialog else {
            return;
        };
        dialog.restart_after = self.updates.available.app.clone();
        window.focus(&dialog.cancel, cx);
        for cli in &self.updates.available.clis {
            let program = cli.program.clone();
            self.updates.installs.insert(
                program.clone(),
                InstallView {
                    state: "running".into(),
                    progress: None,
                    error: None,
                },
            );
            self.options.core.send(Command::InstallCli { program });
        }
        self.finish_updates(cx);
        cx.notify();
    }

    pub(super) fn cli_progress(
        &mut self,
        program: &str,
        state: &InstallView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if state.state == "done" {
            self.updates.installs.remove(program);
            let mut available = self.updates.available.clone();
            available.clis.retain(|c| c.program != program);
            self.available_updates(available, window, cx);
        } else {
            if state.state == "failed"
                && let Some(dialog) = &mut self.updates.dialog
            {
                dialog.restart_after = None;
            }
            self.updates
                .installs
                .insert(program.to_owned(), state.clone());
        }
        self.finish_updates(cx);
    }

    fn finish_updates(&mut self, cx: &mut Context<Self>) {
        if self.updates.busy() || !self.updates.available.clis.is_empty() {
            return;
        }
        let Some(dialog) = &mut self.updates.dialog else {
            return;
        };
        if let Some(version) = dialog.restart_after.take()
            && self.updates.available.app.as_ref() == Some(&version)
            && self.asking.is_none()
        {
            // GPUI quits normally, waits for the instance and install locks
            // to be released, then launches the app through its usual updater.
            self.save();
            #[cfg(target_os = "linux")]
            if let Some(image) = std::env::var_os("APPIMAGE") {
                cx.set_restart_path(image.into());
            }
            cx.restart();
        }
    }

    pub(super) fn updates_layer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.updates.dialog.as_ref()?;
        let available = &self.updates.available;
        let app = available.app.is_some();
        let busy = self.updates.busy();
        let count = available.clis.len();
        let title = if busy {
            "Updating software…".to_string()
        } else {
            match (app, count) {
                (true, 0) => "Update mcbench-lite?".into(),
                (true, 1) => "Update mcbench-lite and 1 CLI?".into(),
                (true, n) => format!("Update mcbench-lite and {n} CLIs?"),
                (false, 1) => format!("Update {}?", cli_name(&available.clis[0].program).0),
                (false, n) => format!("Update {n} CLIs?"),
            }
        };
        let running = quit::running(self.lists.read(cx).all());
        let note = if busy && dialog.restart_after.is_none() {
            "Downloads continue if you close this dialog.".to_string()
        } else if !app {
            "No restart needed.".into()
        } else if running == 0 {
            "mcbench-lite will restart to finish updating.".into()
        } else {
            let builds = if running == 1 {
                "1 running build".into()
            } else {
                format!("{running} running builds")
            };
            format!("Restarting will stop {builds}. Progress stays in your chats.")
        };
        let fonts = fonts(cx);
        let size = window.viewport_size();
        let compact = f32::from(size.width) < 510.;
        let mut rows = div()
            .id("update-list")
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        if let Some(next) = &available.app {
            rows = rows.child(update_row(
                APP_NAME,
                icons::app_mark(21.).into_any_element(),
                env!("CARGO_PKG_VERSION"),
                next,
                None,
                compact,
                cx,
            ));
        }
        for cli in &available.clis {
            let (label, logo) = cli_name(&cli.program);
            rows = rows.child(update_row(
                label,
                icons::logo(logo, 18.),
                &cli.current,
                &cli.available,
                self.updates.installs.get(&cli.program),
                compact,
                cx,
            ));
        }
        let this = cx.entity().downgrade();
        let close = move |window: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |s, cx| s.close_updates(window, cx));
        };
        let cancel = Button::new("updates-cancel", if busy { "Close" } else { "Cancel" })
            .focus(dialog.cancel.clone())
            .on_press(close.clone());
        let this = cx.entity().downgrade();
        let confirm = Button::new("updates-apply", if busy { "Updating…" } else { "Update" })
            .kind(Kind::Update)
            .disabled(busy)
            .focus(dialog.confirm.clone())
            .on_press(move |window, cx| {
                let _ = this.update(cx, |s, cx| s.apply_updates(window, cx));
            });
        let (first, last) = (dialog.cancel.clone(), dialog.confirm.clone());
        let tab = move |window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            window.focus(
                if !busy && first.is_focused(window) {
                    &last
                } else {
                    &first
                },
                cx,
            );
        };
        let back = tab.clone();
        let pad = px(if compact { 16. } else { 22. });
        let panel = div()
            .id("updates-dialog")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .aria_description(note.clone())
            .a11y_synthetic_children(|b| b.parent_node().set_modal())
            .on_action(move |_: &FocusNext, w, cx| tab(w, cx))
            .on_action(move |_: &FocusPrevious, w, cx| back(w, cx))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(552f32.min(f32::from(size.width) - 32.)))
            .max_h(size.height - px(32.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(16.))
            .border_1()
            .border_color(colour::line())
            .bg(colour::cave())
            .shadow(shadow::panel())
            .child(
                theme::text(
                    div().px(pad).pt(pad).pb(px(16.)),
                    TextKind::SettingsPaneTitle,
                    &fonts,
                )
                .text_size(px(19.))
                .child(title),
            )
            .when(!compact, |d| {
                d.child(
                    theme::text(
                        div().flex().mx(pad).pb(px(7.)),
                        TextKind::SettingsRowHelp,
                        &fonts,
                    )
                    .text_color(colour::ash())
                    .child(div().flex_1().child("Software"))
                    .child(div().w(px(115.)).child("Installed"))
                    .child(div().w(px(110.)).child("Available")),
                )
            })
            .child(rows.mx(pad).pb(px(10.)))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(14.))
                    .px(pad)
                    .py(px(16.))
                    .border_t_1()
                    .border_color(colour::line())
                    .bg(colour::well())
                    .map(|d| {
                        if compact {
                            d.flex_col()
                        } else {
                            d.items_center()
                        }
                    })
                    .child(
                        theme::text(div().min_w_0(), TextKind::SettingsRowHelp, &fonts)
                            .when(!compact, |d| d.flex_1())
                            .text_color(colour::ash())
                            .child(note),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(cancel)
                            .child(confirm),
                    ),
            );
        let scrim = div()
            .id("updates-scrim")
            .w(size.width)
            .h(size.height)
            .bg(theme::settings::scrim())
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| close(window, cx))
            .child(panel);
        Some(
            deferred(anchored().position(point(px(0.), px(0.))).child(scrim))
                .with_priority(35)
                .into_any_element(),
        )
    }
}

fn cli_name(program: &str) -> (&'static str, vendor::Logo) {
    match program {
        "codex" => ("Codex CLI", vendor::Logo::Codex),
        "claude" => ("Claude Code", vendor::Logo::Claude),
        "agy" => ("Antigravity CLI", vendor::Logo::Gemini),
        _ => unreachable!("unknown CLI {program}"),
    }
}

fn update_row(
    label: &'static str,
    icon: AnyElement,
    current: &str,
    next: &str,
    install: Option<&InstallView>,
    compact: bool,
    cx: &App,
) -> impl IntoElement {
    let fonts = fonts(cx);
    let status = install.map(|i| match (&i.error, i.progress) {
        (Some(message), _) => message.clone(),
        (_, Some(p)) => setup::megabytes(p.done, p.total),
        _ => "Updating…".to_string(),
    });
    let summary = format!("{label} from {current} to {next}");
    let name = theme::text(
        div().flex().items_center().gap(px(9.)),
        TextKind::SettingsRowTitle,
        &fonts,
    )
    .child(div().w(px(21.)).flex().justify_center().child(icon))
    .child(label);
    let versions = theme::text(div().flex().items_center(), TextKind::SettingsValue, &fonts)
        .font_family(fonts.data.clone())
        .text_size(px(12.))
        .child(
            div()
                .when(!compact, |d| d.w(px(115.)))
                .child(current.to_owned()),
        )
        .when(compact, |d| d.child(div().px(px(6.)).child("→")))
        .child(
            div()
                .when(!compact, |d| d.w(px(110.)))
                .text_color(colour::bone())
                .child(next.to_owned()),
        );
    div()
        .id(label)
        .role(Role::Group)
        .aria_label(summary)
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(5.))
        .border_t_1()
        .border_color(colour::line())
        .py(px(12.))
        .child(
            div()
                .flex()
                .gap(px(4.))
                .map(|d| {
                    if compact {
                        d.flex_col()
                    } else {
                        d.items_center()
                    }
                })
                .child(name.when(!compact, |d| d.flex_1()))
                .child(versions.when(compact, |d| d.ml(px(30.)))),
        )
        .when_some(status, |d, text| {
            let failed = install.is_some_and(|i| i.error.is_some());
            d.child(
                theme::text(
                    div()
                        .id("update-status")
                        .ml(px(30.))
                        .role(if failed { Role::Alert } else { Role::Status })
                        .aria_label(text.clone()),
                    TextKind::SettingsRowHelp,
                    &fonts,
                )
                .text_color(if failed { colour::err() } else { colour::ash() })
                .child(text),
            )
        })
}
