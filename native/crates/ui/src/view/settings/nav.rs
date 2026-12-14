//! Settings' top-level navigation: `Providers` and `General`.
//!
//! Accessibility: a vertical tab list named `Settings sections` (horizontal on
//! narrow windows); it is one Tab stop, walked with Up, Down, Home and End,
//! and activated with Enter, Space or a click.

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::SettingsLayer;
use crate::state::settings::{Draft, Pane};
use crate::view::controls::fonts;
use crate::view::icons::{self, Icon};
use crate::view::theme::{self, TextKind, colour};
use crate::view::{Activate, MoveFirst, MoveLast, MoveNext, MovePrevious, ring};

/// One top-level navigation row.
struct Item {
    id: &'static str,
    name: &'static str,
    icon: Icon,
    pane: Pane,
}

impl SettingsLayer {
    /// The top-level sections in order.
    fn nav_items() -> [Item; 2] {
        [
            Item {
                id: crate::state::settings::PROVIDERS,
                name: "Providers",
                icon: Icon::Plug,
                pane: Pane::Providers(None),
            },
            Item {
                id: "general",
                name: "General",
                icon: Icon::Wrench,
                pane: Pane::General,
            },
        ]
    }

    /// Moves focus along the top-level rows (Up, Down, Home, End).
    fn nav_step(&mut self, step: crate::state::Step, window: &mut Window, cx: &mut Context<Self>) {
        let items = Self::nav_items();
        let current = items
            .iter()
            .position(|i| self.nav.get(i.id).is_some_and(|f| f.is_focused(window)));
        let Some(next) = crate::state::step(current, items.len(), step) else {
            return;
        };
        let id = items[next].id.to_string();
        self.nav_current = Some(id.clone());
        let focus = self.nav_focus(&id, cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn render_nav(
        &mut self,
        _draft: &Draft,
        view: &Pane,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fonts = fonts(cx);
        let items = Self::nav_items();
        let count = items.len();
        let current = self
            .nav_current
            .clone()
            .unwrap_or_else(|| view.id().to_string());
        let narrow = self.narrow;
        let mut nav = div()
            .id("settings-nav")
            .debug_selector(|| "settings-nav".into())
            .role(Role::TabList)
            .aria_label("Settings sections")
            .aria_orientation(if narrow {
                accesskit::Orientation::Horizontal
            } else {
                accesskit::Orientation::Vertical
            })
            .key_context("SettingsNav")
            .on_action(cx.listener(|this, _: &MovePrevious, window, cx| {
                this.nav_step(crate::state::Step::Previous, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveNext, window, cx| {
                this.nav_step(crate::state::Step::Next, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveFirst, window, cx| {
                this.nav_step(crate::state::Step::First, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveLast, window, cx| {
                this.nav_step(crate::state::Step::Last, window, cx)
            }))
            .flex_none()
            .bg(colour::bedrock())
            .map(|d| {
                if narrow {
                    d.w_full()
                        .border_b_1()
                        .border_color(colour::line())
                        .px(px(16.))
                        .py(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                } else {
                    d.w(px(196.))
                        .h_full()
                        .border_r_1()
                        .border_color(colour::line())
                        .pt(px(20.))
                        .px(px(12.))
                        .pb(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                }
            });
        if !narrow {
            nav = nav.child(
                theme::text(
                    div()
                        .id("settings-nav-title")
                        .role(Role::Heading)
                        .aria_label("Settings")
                        .aria_level(2),
                    TextKind::SettingsNavTitle,
                    &fonts,
                )
                .px(px(10.))
                .pb(px(12.))
                .child("Settings"),
            );
        }
        for (index, item) in items.into_iter().enumerate() {
            let active = view.id() == item.id;
            let focus = self.nav_focus(item.id, cx).tab_stop(item.id == current);
            let pane = item.pane.clone();
            let item_id = item.id;
            let this = cx.entity().downgrade();
            let show = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                let pane = pane.clone();
                let _ = this.update(cx, |s, cx| {
                    s.nav_current = Some(item_id.to_string());
                    s.show_pane(pane, window, cx);
                });
            });
            let (click, key, a11y) = (show.clone(), show.clone(), show);
            let row = ring(
                div()
                    .id(SharedString::from(format!("nav-{}", item.id)))
                    .role(Role::Tab)
                    .aria_label(item.name)
                    .aria_selected(active)
                    .aria_position_in_set(index)
                    .aria_size_of_set(count)
                    .track_focus(&focus)
                    .key_context("Part")
                    .on_click(move |_, window, cx| click(window, cx))
                    .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                        a11y(window, cx)
                    })
                    .on_action(move |_: &Activate, window, cx| key(window, cx)),
            )
            .map(|d| if narrow { d } else { d.w_full() })
            .px(px(10.))
            .py(px(8.))
            .min_h(px(36.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(colour::hover_well()))
            .when(active, |d| d.bg(colour::raised()))
            .child(
                div()
                    .w(px(18.))
                    .flex()
                    .justify_center()
                    .text_color(if active {
                        colour::bone()
                    } else {
                        colour::ash()
                    })
                    .child(icons::icon(item.icon, 16.)),
            )
            .child(
                theme::text(div(), TextKind::SettingsNavItem, &fonts)
                    .text_color(if active {
                        colour::bone()
                    } else {
                        colour::ash()
                    })
                    .child(item.name),
            );
            nav = nav.child(row);
        }
        nav.into_any_element()
    }
}
