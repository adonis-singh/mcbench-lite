//! The Add provider modal and empty-state welcome for Settings -> Providers.

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::{SettingsLayer, logo};
use crate::state::settings::{self as panel, Draft};
use crate::view::controls::{Button, Kind, fonts};
use crate::view::icons::{self, Icon};
use crate::view::theme::{self, TextKind, colour, shadow};
use crate::view::{Activate, ring};

impl SettingsLayer {
    /// Empty state rendered inside the Providers pane when no providers are
    /// configured or staged yet.
    pub(super) fn render_empty_providers(
        &mut self,
        draft: &Draft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fonts = fonts(cx);
        let shown = draft.shown(self.os);
        let quick_ids = ["codex-cli", "claude-code", "antigravity", "openrouter"];
        let mut quick = div()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(px(8.))
            .mt(px(6.));
        for id in quick_ids {
            let Some(entry) = shown.iter().copied().find(|p| p.id == id) else {
                continue;
            };
            let label = entry.label.clone();
            let pid = entry.id.clone();
            let this = cx.entity().downgrade();
            let press = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                let pid = pid.clone();
                let _ = this.update(cx, |s, cx| s.confirm_add_provider(pid, window, cx));
            });
            let (click, key, a11y) = (press.clone(), press.clone(), press);
            let focus = crate::view::controls::focus_for(
                SharedString::from(format!("quick-{id}")),
                window,
                cx,
            )
            .tab_stop(true);
            quick = quick.child(
                theme::text(
                    ring(
                        div()
                            .id(SharedString::from(format!("quick-{id}")))
                            .role(Role::Button)
                            .aria_label(format!("Add {label}"))
                            .track_focus(&focus)
                            .key_context("Part")
                            .on_click(move |_, window, cx| click(window, cx))
                            .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                                a11y(window, cx)
                            })
                            .on_action(move |_: &Activate, window, cx| key(window, cx)),
                    )
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(colour::raised())
                    .border_1()
                    .border_color(colour::line())
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .hover(|s| s.bg(colour::hover())),
                    TextKind::Button,
                    &fonts,
                )
                .text_size(px(12.5))
                .child(logo(&entry.id, 15.))
                .child(label),
            );
        }
        let this = cx.entity().downgrade();
        let add_btn = Button::new("empty-add-provider", "Add provider")
            .kind(Kind::Primary)
            .with_icon(Icon::Plus, 14.)
            .on_press(move |_, cx| {
                let _ = this.update(cx, |s, cx| s.open_add_modal(cx));
            });
        div()
            .id("providers-empty")
            .flex_1()
            .min_h(px(300.))
            .mx(px(if self.narrow { 16. } else { 32. }))
            .mb(px(16.))
            .rounded(px(12.))
            .bg(theme::settings::card())
            .border_1()
            .border_color(colour::line())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(28.))
            .py(px(36.))
            .gap(px(12.))
            .child(
                div()
                    .w(px(40.))
                    .h(px(40.))
                    .rounded(px(10.))
                    .bg(colour::raised())
                    .border_1()
                    .border_color(colour::line())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(colour::ash())
                    .child(icons::icon(Icon::Plug, 20.)),
            )
            .child(
                theme::text(
                    div()
                        .id("providers-empty-title")
                        .role(Role::Heading)
                        .aria_label("Connect an AI provider")
                        .aria_level(3),
                    TextKind::SettingsRowTitle,
                    &fonts,
                )
                .text_size(px(16.))
                .font_weight(FontWeight(600.))
                .child("Connect an AI provider"),
            )
            .child(
                theme::text(
                    super::parts::text_label(
                        "providers-empty-help",
                        "Sign in with a Codex, Claude, or Antigravity subscription, or add an API key.",
                    ),
                    TextKind::SettingsRowHelp,
                    &fonts,
                )
                .text_color(colour::dim())
                .max_w(px(420.))
                .text_center(),
            )
            .child(div().mt(px(4.)).child(add_btn))
            .child(
                theme::text(
                    super::parts::text_label("providers-empty-or", "Or jump straight in"),
                    TextKind::SettingsValue,
                    &fonts,
                )
                .mt(px(10.))
                .text_size(px(11.5))
                .text_color(colour::dim()),
            )
            .child(quick)
            .into_any_element()
    }

    /// Centered Add provider modal overlaid on Settings when `self.add_modal`
    /// is open.
    pub(super) fn render_add_modal(
        &mut self,
        draft: &Draft,
        selected_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fonts = fonts(cx);
        let entries = draft.shown(self.os);
        let groups = panel::addable_groups(&entries);
        let active_logins = self.active_login_ids();
        let configured_ids: std::collections::HashSet<&str> =
            panel::configured_providers(draft, self.os, &active_logins, &self.added_providers)
                .into_iter()
                .map(|p| p.id.as_str())
                .collect();
        let selected_entry = entries
            .iter()
            .copied()
            .find(|p| p.id == selected_id)
            .or_else(|| entries.first().copied())
            .expect("at least one provider shown");
        let chosen_id = selected_entry.id.clone();
        let cta_label = panel::add_action_label(selected_entry);

        let mut body = div().flex().flex_col().gap(px(20.));
        let cols: u16 = if self.narrow { 1 } else { 2 };
        for (way, providers) in groups {
            let mut grid = div().grid().grid_cols(cols).gap(px(8.));
            for p in providers {
                let is_selected = p.id == chosen_id;
                let already_added = configured_ids.contains(p.id.as_str());
                let pid = p.id.clone();
                let label = p.label.clone();
                let this = cx.entity().downgrade();
                let select = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                    let pid = pid.clone();
                    let _ = this.update(cx, |s, cx| {
                        s.add_modal = Some(pid);
                        cx.notify();
                    });
                });
                let (click, key, a11y) = (select.clone(), select.clone(), select);
                let focus = crate::view::controls::focus_for(
                    SharedString::from(format!("add-tile-{}", p.id)),
                    window,
                    cx,
                )
                .tab_stop(true);
                grid = grid.child(
                    ring(
                        div()
                            .id(SharedString::from(format!("add-tile-{}", p.id)))
                            .role(Role::Tab)
                            .aria_label(label.clone())
                            .aria_selected(is_selected)
                            .track_focus(&focus)
                            .key_context("Part")
                            .on_click(move |_, window, cx| click(window, cx))
                            .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                                a11y(window, cx)
                            })
                            .on_action(move |_: &Activate, window, cx| key(window, cx)),
                    )
                    .w_full()
                    .min_w_0()
                    .h(px(44.))
                    .px(px(12.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(if is_selected {
                        theme::settings::selected_tile_border()
                    } else {
                        colour::line()
                    })
                    .bg(if is_selected {
                        theme::settings::selected_tile_bg()
                    } else {
                        theme::settings::card()
                    })
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .when(!is_selected, |d| {
                        d.hover(|s| {
                            s.bg(colour::hover_well())
                                .border_color(colour::input_line())
                        })
                    })
                    .child(logo(&p.id, 16.))
                    .child(
                        theme::text(div(), TextKind::SettingsRowTitle, &fonts)
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .font_weight(FontWeight(500.))
                            .truncate()
                            .child(label),
                    )
                    .when(is_selected, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .w(px(18.))
                                .h(px(18.))
                                .rounded_full()
                                .bg(colour::waiting())
                                .text_color(colour::white())
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icons::icon(Icon::Check, 11.)),
                        )
                    })
                    .when(!is_selected && already_added, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(colour::dim())
                                .child("Added"),
                        )
                    }),
                );
            }
            body = body.child(
                div()
                    .id(SharedString::from(format!("add-group-{}", way.key)))
                    .role(Role::Group)
                    .aria_label(way.title)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        theme::text(
                            div()
                                .id(SharedString::from(format!("add-head-{}", way.key)))
                                .role(Role::Heading)
                                .aria_label(way.title)
                                .aria_level(4),
                            TextKind::SettingsSectionHead,
                            &fonts,
                        )
                        .text_size(px(12.))
                        .text_color(colour::ash())
                        .child(way.title),
                    )
                    .child(grid),
            );
        }

        let close_this = cx.entity().downgrade();
        let cancel_this = cx.entity().downgrade();
        let scrim_this = cx.entity().downgrade();
        let confirm_this = cx.entity().downgrade();
        let confirm_id = chosen_id.clone();
        let max_h = (f32::from(window.viewport_size().height) - 96.).max(320.);

        div()
            .id("add-provider-backdrop")
            .absolute()
            .inset_0()
            .bg(theme::settings::modal_scrim())
            .flex()
            .items_center()
            .justify_center()
            .p(px(20.))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                let _ = scrim_this.update(cx, |s, cx| s.close_add_modal(cx));
            })
            .child(
                div()
                    .id("add-provider-modal")
                    .role(Role::Dialog)
                    .aria_label("Add provider")
                    .a11y_synthetic_children(|builder| {
                        builder.parent_node().set_modal();
                    })
                    .w(px(540.))
                    .max_w_full()
                    .max_h(px(max_h))
                    .rounded(px(14.))
                    .bg(colour::cave())
                    .border_1()
                    .border_color(theme::settings::modal_border())
                    .shadow(shadow::panel())
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .px(px(24.))
                            .pt(px(22.))
                            .pb(px(4.))
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(
                                        theme::text(
                                            div()
                                                .id("add-provider-title")
                                                .role(Role::Heading)
                                                .aria_label("Add provider")
                                                .aria_level(3),
                                            TextKind::SettingsRowTitle,
                                            &fonts,
                                        )
                                        .text_size(px(16.))
                                        .font_weight(FontWeight(600.))
                                        .child("Add provider"),
                                    )
                                    .child(
                                        theme::text(
                                            super::parts::text_label(
                                                "add-provider-subtitle",
                                                "Connect a subscription CLI or paste an API key.",
                                            ),
                                            TextKind::SettingsRowHelp,
                                            &fonts,
                                        )
                                        .text_size(px(12.5))
                                        .text_color(colour::dim()),
                                    ),
                            )
                            .child(
                                Button::icon("add-modal-close", Icon::X, "Close add provider")
                                    .with_icon(Icon::X, 15.)
                                    .on_press(move |_, cx| {
                                        let _ =
                                            close_this.update(cx, |s, cx| s.close_add_modal(cx));
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("add-provider-body")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(24.))
                            .py(px(18.))
                            .child(body),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(24.))
                            .pt(px(4.))
                            .pb(px(20.))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("add-modal-cancel", "Cancel")
                                    .kind(Kind::Ghost)
                                    .on_press(move |_, cx| {
                                        let _ =
                                            cancel_this.update(cx, |s, cx| s.close_add_modal(cx));
                                    }),
                            )
                            .child(
                                Button::new("add-modal-confirm", cta_label)
                                    .kind(Kind::Primary)
                                    .on_press(move |window, cx| {
                                        let id = confirm_id.clone();
                                        let _ = confirm_this.update(cx, |s, cx| {
                                            s.confirm_add_provider(id, window, cx)
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }
}
