//! The Providers workspace (`Settings -> Providers`): a master-detail split
//! with configured providers on the left (each with logo, name, version,
//! status summary and enable switch, plus `+ Add provider` at the bottom)
//! and the selected provider's detail view on the right (Account / Sign-in,
//! Models and Runtime).

use std::rc::Rc;

use crate::view::input::Input;
use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::parts::{
    PaneParts, Row, Value, field, pane_head, pane_title, redacted_inline, section, working_dots,
};
use super::{SettingsLayer, logo, now_ms};
use crate::state::settings::{self as panel, Draft, Pane};
use crate::state::sign_in::{self, Rows};
use crate::view::controls::{Button, CopyButton, Kind, Toggle, fonts};
use crate::view::icons::{self, Icon};
use crate::view::theme::{self, TextKind, colour, shadow};
use crate::view::{Activate, ring};
use crate::{Command, ProviderSettings};

impl SettingsLayer {
    /// Renders the top-level `Providers` workspace: header (`Providers`,
    /// `+ Add`, `Checked <ago>`) and either the empty welcome state or the
    /// master-detail split.
    pub(super) fn render_providers_pane(
        &mut self,
        draft: &Draft,
        selected: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneParts {
        let checked = format!("Checked {}", panel::ago(draft.checked_at, now_ms()));
        let recheck_this = cx.entity().downgrade();
        let recheck = Button::new("recheck", checked)
            .kind(Kind::Ghost)
            .with_icon(Icon::Refresh, 13.)
            .tip("Check logins, keys and versions again")
            .on_press(move |_, cx| {
                let _ = recheck_this.update(cx, |s, _| s.recheck());
            });
        let add_this = cx.entity().downgrade();
        let add_btn = Button::new("providers-header-add", "Add provider")
            .kind(Kind::Raised)
            .with_icon(Icon::Plus, 13.)
            .tip("Connect a subscription CLI or API key")
            .on_press(move |_, cx| {
                let _ = add_this.update(cx, |s, cx| s.open_add_modal(cx));
            });
        let head = pane_head(vec![
            div()
                .text_color(colour::ash())
                .child(icons::icon(Icon::Plug, 20.))
                .into_any_element(),
            pane_title("Providers", cx),
            div()
                .ml_auto()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(recheck)
                .child(add_btn)
                .into_any_element(),
        ]);

        let active_logins = self.active_login_ids();
        let configured: Vec<ProviderSettings> =
            panel::configured_providers(draft, self.os, &active_logins, &self.added_providers)
                .into_iter()
                .cloned()
                .collect();
        if configured.is_empty() {
            return PaneParts {
                head,
                body: self.render_empty_providers(draft, window, cx),
            };
        }

        let active_id = selected
            .filter(|id| configured.iter().any(|p| p.id == *id))
            .map(str::to_string)
            .unwrap_or_else(|| configured[0].id.clone());

        let master = self.render_provider_master(&configured, &active_id, window, cx);
        let detail = self.render_provider_detail(draft, &active_id, window, cx);
        let narrow = self.narrow;

        let split = div()
            .id("providers-split")
            .flex_1()
            .min_h_0()
            .border_t_1()
            .border_color(colour::line())
            .overflow_hidden()
            .flex()
            .map(|d| if narrow { d.flex_col() } else { d.flex_row() })
            .child(master)
            .child(detail)
            .into_any_element();

        PaneParts { head, body: split }
    }

    /// Left column of the Providers split: compact list of configured
    /// providers with logos, version badges, status subtitles, enable
    /// toggles, and `+ Add provider` at the bottom.
    pub(super) fn render_provider_master(
        &mut self,
        configured: &[ProviderSettings],
        active_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fonts = fonts(cx);
        let narrow = self.narrow;
        let count = configured.len();
        let mut list = div()
            .id("providers-master-list")
            .role(Role::TabList)
            .aria_label("Configured providers")
            .aria_orientation(accesskit::Orientation::Vertical)
            .aria_size_of_set(count)
            .flex()
            .flex_col()
            .gap(px(3.));

        for (index, e) in configured.iter().enumerate() {
            let pid = e.id.clone();
            let active = pid == active_id;
            let off = !e.enabled;
            let muted = !panel::usable(e);
            let version = e
                .version
                .as_ref()
                .map(|v| format!(" v{v}"))
                .unwrap_or_default();
            let accessible_name = format!("{}{version}, {}", e.label, e.summary);
            let focus = crate::view::controls::focus_for(
                SharedString::from(format!("provider-item-{pid}")),
                window,
                cx,
            )
            .tab_stop(true);
            let select_id = pid.clone();
            let select_this = cx.entity().downgrade();
            let select = Rc::new(move |window: &mut Window, cx: &mut App| {
                let id = select_id.clone();
                let _ = select_this.update(cx, |s, cx| {
                    s.show_pane(Pane::Providers(Some(id)), window, cx);
                });
            });
            let (click, key, a11y) = (select.clone(), select.clone(), select);
            let toggle_id = pid.clone();
            let toggle_this = cx.entity().downgrade();

            let row = ring(
                div()
                    .id(SharedString::from(format!("provider-row-{pid}")))
                    .role(Role::Tab)
                    .aria_label(accessible_name)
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
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(if active {
                colour::line()
            } else {
                colour::none()
            })
            .flex()
            .items_center()
            .gap(px(10.))
            .cursor_pointer()
            .when(active, |d| d.bg(colour::raised()))
            .when(!active, |d| d.hover(|s| s.bg(colour::hover_well())))
            .child(
                div()
                    .w(px(18.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .when(off, |d| d.opacity(0.45))
                    .child(logo(&pid, 16.)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(6.))
                            .min_w_0()
                            .child(
                                theme::text(div(), TextKind::SettingsNavItem, &fonts)
                                    .text_size(px(13.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(if off { colour::dim() } else { colour::bone() })
                                    .truncate()
                                    .child(e.label.clone()),
                            )
                            .when_some(e.version.clone(), |d, v| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .font_family(fonts.data.clone())
                                        .text_size(px(10.5))
                                        .text_color(colour::dim())
                                        .child(format!("v{v}")),
                                )
                            }),
                    )
                    .child(
                        theme::text(div(), TextKind::SettingsValue, &fonts)
                            .text_size(px(11.5))
                            .text_color(if muted { colour::dim() } else { colour::ash() })
                            .truncate()
                            .child(e.summary.clone()),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(Toggle::new(
                        SharedString::from(format!("offer-{pid}")),
                        format!("Offer {} in the model picker", e.label),
                        e.enabled,
                        move |on, _, cx| {
                            let id = toggle_id.clone();
                            let _ = toggle_this.update(cx, |s, cx| {
                                s.log("toggled", serde_json::json!({ "provider": id, "on": on }));
                                s.edit(|d| d.provider_mut(&id).entry.enabled = on, cx);
                            });
                        },
                    )),
            );

            list = list.child(row);
        }

        let add_this = cx.entity().downgrade();
        let add_focus =
            crate::view::controls::focus_for("master-add-provider", window, cx).tab_stop(true);
        let add_press = Rc::new(move |_: &mut Window, cx: &mut App| {
            let _ = add_this.update(cx, |s, cx| s.open_add_modal(cx));
        });
        let (add_click, add_key, add_a11y) = (add_press.clone(), add_press.clone(), add_press);
        let add_row = ring(
            div()
                .id("master-add-provider")
                .role(Role::Button)
                .aria_label("Add provider")
                .track_focus(&add_focus)
                .key_context("Part")
                .on_click(move |_, window, cx| add_click(window, cx))
                .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                    add_a11y(window, cx)
                })
                .on_action(move |_: &Activate, window, cx| add_key(window, cx)),
        )
        .w_full()
        .mt(px(4.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .text_color(colour::ash())
        .hover(|s| s.bg(colour::hover_well()).text_color(colour::bone()))
        .child(icons::icon(Icon::Plus, 14.))
        .child(
            theme::text(div(), TextKind::SettingsNavItem, &fonts)
                .text_size(px(12.5))
                .child("Add provider"),
        );

        div()
            .id("providers-master")
            .flex_none()
            .bg(colour::bedrock())
            .map(|d| {
                if narrow {
                    d.w_full()
                        .max_h(px(184.))
                        .border_b_1()
                        .border_color(colour::line())
                } else {
                    d.w(px(252.))
                        .h_full()
                        .border_r_1()
                        .border_color(colour::line())
                }
            })
            .overflow_y_scroll()
            .p(px(10.))
            .flex()
            .flex_col()
            .child(list)
            .child(add_row)
            .into_any_element()
    }

    /// Right column of the Providers split: the selected provider's header,
    /// Account / Sign-in, Models, and Runtime sections.
    fn render_provider_detail(
        &mut self,
        draft: &Draft,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fonts = fonts(cx);
        let entry = draft.provider(id).entry.clone();
        let update = entry.sign_in.as_ref().filter(|offer| offer.can_update);
        let install = self.logins.get(id).and_then(|login| login.install.as_ref());
        let failure = update.and(install).and_then(|i| i.error.clone());
        let detail_head = div()
            .id("provider-detail-head")
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .pb(px(4.))
            .child(logo(id, 22.))
            .child(
                theme::text(
                    div()
                        .id("provider-detail-title")
                        .role(Role::Heading)
                        .aria_label(entry.label.clone())
                        .aria_level(3),
                    TextKind::SettingsRowTitle,
                    &fonts,
                )
                .text_size(px(16.))
                .font_weight(FontWeight(600.))
                .child(entry.label.clone()),
            )
            .when_some(entry.version.clone(), |d, v| {
                d.child(
                    div()
                        .font_family(fonts.data.clone())
                        .text_size(px(11.5))
                        .text_color(colour::dim())
                        .child(format!("v{v}")),
                )
            })
            .when_some(update, |d, offer| {
                let program = offer.program.name.clone();
                let this = cx.entity().downgrade();
                let busy = install.is_some_and(|i| i.state == "running" || i.state == "done");
                let label = if busy {
                    install.and_then(|i| i.progress).map_or_else(
                        || "Updating…".to_string(),
                        |p| crate::state::setup::megabytes(p.done, p.total),
                    )
                } else {
                    "Update".to_string()
                };
                d.child(
                    Button::new("update-cli", label)
                        .tip(format!(
                            "Update to {} ({})",
                            offer.program.title,
                            crate::state::setup::download_size(offer.program.bytes)
                        ))
                        .disabled(busy)
                        .on_press(move |_, cx| {
                            let _ = this.update(cx, |s, _| {
                                s.core.send(Command::InstallCli {
                                    program: program.clone(),
                                });
                            });
                        }),
                )
            })
            .child(
                theme::text(
                    super::parts::text_label("provider-detail-status", entry.summary.clone()),
                    TextKind::SettingsValue,
                    &fonts,
                )
                .ml_auto()
                .px(px(9.))
                .py(px(3.))
                .rounded_full()
                .bg(colour::well())
                .border_1()
                .border_color(colour::line())
                .text_size(px(11.5))
                .text_color(if panel::usable(&entry) {
                    colour::ash()
                } else {
                    colour::dim()
                }),
            );

        let account = self.account(draft, &entry, window, cx);
        let models = self.render_models(&entry, window, cx);
        let runtime = self.runtime(&entry, cx);

        div()
            .id("providers-detail")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.detail_scroll)
            .p(px(if self.narrow { 16. } else { 22. }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(22.))
                    .child(detail_head)
                    .when_some(failure.filter(|_| entry.connected), |d, error| {
                        d.child(
                            super::parts::text_label("cli-update-error", error)
                                .role(Role::Alert)
                                .text_color(colour::err()),
                        )
                    })
                    .child(account)
                    .child(models)
                    .child(runtime),
            )
            .into_any_element()
    }

    fn account(
        &mut self,
        draft: &Draft,
        entry: &ProviderSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(env_key) = &entry.env_key {
            let input = self
                .keys_inputs
                .get(&entry.id)
                .cloned()
                .expect("a key provider has its key field");
            let help = panel::key_help(entry.key_source, env_key, &draft.settings_file);
            rows.push(
                Row::new("row-api-key", "API key")
                    .first(true)
                    .help(help)
                    .control(key_field(&input, window, cx))
                    .render(cx),
            );
        } else if sign_in::is_signed_in(entry) {
            let (_, plan) = sign_in::signed_in_row(entry);
            let this = cx.entity().downgrade();
            let id = entry.id.clone();
            let mut row = Row::new("row-account", "Signed in").first(true);
            if let Some(account) = entry.account.as_deref() {
                let reveal_key = format!("account:{}", entry.id);
                let revealed = self.is_personal_revealed(&reveal_key);
                let toggle_this = cx.entity().downgrade();
                let toggle: crate::view::Press = Rc::new(move |_, cx| {
                    let key = reveal_key.clone();
                    let _ = toggle_this.update(cx, |s, cx| s.toggle_personal(key, cx));
                });
                let pill = redacted_inline(
                    SharedString::from(format!("account-email-{}", entry.id)),
                    account,
                    revealed,
                    false,
                    toggle,
                    cx,
                );
                let line = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(pill)
                    .when_some(plan, |d, plan| {
                        d.child(div().text_color(colour::dim()).child("\u{b7}"))
                            .child(div().text_color(colour::ash()).child(plan))
                    })
                    .into_any_element();
                row = row.help_element(line);
            } else if let Some(plan) = plan {
                row = row.help(plan);
            }
            rows.push(
                row.control(Button::new("sign-out", "Sign out").on_press(move |_, cx| {
                    let id = id.clone();
                    let _ = this.update(cx, |s, _| {
                        s.log("sign out", serde_json::json!({ "provider": id }));
                        s.core.send(Command::SignOut { provider: id });
                    });
                }))
                .render(cx),
            );
        } else {
            rows.extend(self.sign_in_rows(entry, window, cx));
        }
        section("account", "Account", None, rows, cx)
    }

    /// `SignInRows`.
    fn sign_in_rows(
        &mut self,
        entry: &ProviderSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let login = self.logins.get(&entry.id).cloned().unwrap_or_default();
        let focus = self.sign_in_focus.clone();
        self.sign_in_rows_with(entry, login, focus, window, cx)
    }

    /// `SignInRows` for `login`, the row's controls sharing `focus`.
    pub(super) fn sign_in_rows_with(
        &mut self,
        entry: &ProviderSettings,
        login: crate::state::sign_in::Login,
        focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let fonts = fonts(cx);
        let id = entry.id.clone();
        let cancel = |cx: &mut Context<Self>| {
            let this = cx.entity().downgrade();
            let id = id.clone();
            Button::new("sign-in-cancel", "Cancel")
                .focus(focus.clone())
                .on_press(move |_, cx| {
                    let id = id.clone();
                    let _ = this.update(cx, |s, _| {
                        s.log("cancel sign-in", serde_json::json!({ "provider": id }));
                        s.core.send(Command::CancelSignIn { provider: id });
                    });
                })
        };
        let failure_help = |help: String, failure: Option<String>| {
            div()
                .flex()
                .flex_col()
                .child(super::parts::text_label("help", help))
                .when_some(failure, |d, failure| {
                    d.child(
                        div()
                            .id("sign-in-error")
                            .role(Role::Alert)
                            .aria_label(failure.clone())
                            .mt(px(6.))
                            .text_color(colour::err())
                            .child(failure),
                    )
                })
                .into_any_element()
        };
        match sign_in::rows(entry, &login) {
            Rows::Installing { title, help } => vec![
                crate::view::ring(div().id("installing"))
                    .role(Role::Status)
                    .aria_label(format!("{title}. {help}"))
                    .track_focus(&focus.clone().tab_stop(false))
                    .child(
                        Row::new("row-installing", title)
                            .first(true)
                            .help(help)
                            .control(working_dots())
                            .render(cx),
                    )
                    .into_any_element(),
            ],
            Rows::Starting => vec![
                Row::new("row-starting", "Starting the sign-in")
                    .first(true)
                    .control(cancel(cx))
                    .render(cx),
            ],
            Rows::Waiting {
                next,
                url,
                user_code,
                wants_input,
            } => {
                let mut rows = Vec::new();
                let link = {
                    let focus =
                        crate::view::controls::focus_for("sign-in-link", window, cx).tab_stop(true);
                    let (opener, log, address) =
                        (self.opener.clone(), self.log.clone(), url.clone());
                    let press = Rc::new(move |_: &mut Window, cx: &mut App| {
                        if let Some(log) = &log {
                            log.record("link activated", serde_json::json!({ "url": address }));
                        }
                        opener(&address, cx);
                    });
                    let (click, key, a11y) = (press.clone(), press.clone(), press);
                    ring(
                        div()
                            .id("sign-in-link")
                            .role(Role::Link)
                            .aria_label(url.clone())
                            .aria_value(url.clone())
                            .track_focus(&focus)
                            .key_context("Part")
                            .on_click(move |_, window, cx| click(window, cx))
                            .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                                a11y(window, cx)
                            })
                            .on_action(move |_: &Activate, window, cx| key(window, cx)),
                    )
                    .min_w_0()
                    .rounded(px(3.))
                    .font_family(fonts.data.clone())
                    .text_size(px(12.))
                    .text_color(colour::bone())
                    .underline()
                    .cursor_pointer()
                    .truncate()
                    .child(url.clone())
                };
                let log = self.log.clone();
                let help = div()
                    .flex()
                    .flex_col()
                    .child(super::parts::text_label("help", next))
                    .child(
                        div()
                            .mt(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .min_w_0()
                            .child(link)
                            .child(
                                CopyButton::new("copy-address", url.clone(), "Copy address")
                                    .on_copied(move |text, _| {
                                        if let Some(log) = &log {
                                            log.record(
                                                "copied",
                                                serde_json::json!({ "text": text }),
                                            );
                                        }
                                    }),
                            ),
                    )
                    .into_any_element();
                rows.push(
                    Row::new("row-waiting", "Open the sign-in page")
                        .first(true)
                        .help_element(help)
                        .control(cancel(cx))
                        .render(cx),
                );
                if let Some(code) = user_code {
                    let log = self.log.clone();
                    rows.push(
                        Row::new("row-user-code", "One-time code")
                            .control(
                                div()
                                    .id("user-code")
                                    .role(Role::Group)
                                    .aria_label(format!("One-time code, {code}"))
                                    .h(px(32.))
                                    .pl(px(11.))
                                    .pr(px(4.))
                                    .flex()
                                    .items_center()
                                    .gap(px(2.))
                                    .rounded(px(8.))
                                    .bg(colour::raised())
                                    .shadow(shadow::control_face())
                                    .child(
                                        div()
                                            .id("user-code-text")
                                            .role(Role::Label)
                                            .aria_label(code.clone())
                                            .aria_value(code.clone())
                                            .font_family(fonts.data.clone())
                                            .text_size(px(12.))
                                            .text_color(colour::bone())
                                            .child(code.clone()),
                                    )
                                    .child(
                                        CopyButton::new("copy-code", code.clone(), "Copy code")
                                            .on_copied(move |text, _| {
                                                if let Some(log) = &log {
                                                    log.record(
                                                        "copied",
                                                        serde_json::json!({ "text": text }),
                                                    );
                                                }
                                            }),
                                    ),
                            )
                            .render(cx),
                    );
                }
                if let Some(help) = wants_input {
                    let input = self
                        .code
                        .clone()
                        .expect("open settings have the code field");
                    let empty = input.read(cx).value().trim().is_empty();
                    let this = cx.entity().downgrade();
                    let form = div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(8.))
                        .child(field(
                            &input,
                            "Code from the sign-in page",
                            240.,
                            34.,
                            true,
                            true,
                            window,
                            cx,
                        ))
                        .child(
                            Button::new("submit-code", "Submit")
                                .kind(Kind::Primary)
                                .disabled(empty)
                                .on_press(move |_, cx| {
                                    let _ = this.update(cx, |s, cx| s.submit_code(cx));
                                }),
                        );
                    let mut row = Row::new("row-code", "Code from the sign-in page");
                    if let Some(help) = help {
                        row = row.help(help);
                    }
                    rows.push(row.control(form).render(cx));
                }
                rows
            }
            Rows::LoginOnly {
                title,
                help,
                failure,
                button,
            } => {
                let this = cx.entity().downgrade();
                let id = entry.id.clone();
                vec![
                    Row::new("row-login-only", title)
                        .first(true)
                        .help_element(failure_help(help, failure))
                        .control(
                            Button::new("install-cli", button)
                                .kind(Kind::Primary)
                                .focus(focus.clone())
                                .on_press(move |_, cx| {
                                    let id = id.clone();
                                    let _ = this.update(cx, |s, cx| s.begin_sign_in(&id, None, cx));
                                }),
                        )
                        .render(cx),
                ]
            }
            Rows::NotSignedIn {
                help,
                failure,
                starts,
            } => {
                let mut buttons = div().flex().flex_wrap().justify_end().gap(px(8.));
                for (index, start) in starts.into_iter().enumerate() {
                    let this = cx.entity().downgrade();
                    let id = entry.id.clone();
                    let method = start.method.clone();
                    let mut button = Button::new(
                        SharedString::from(format!("sign-in-{index}")),
                        start.label.clone(),
                    )
                    .kind(if start.primary {
                        Kind::Primary
                    } else {
                        Kind::Raised
                    })
                    .on_press(move |_, cx| {
                        let (id, method) = (id.clone(), method.clone());
                        let _ = this.update(cx, |s, cx| s.begin_sign_in(&id, method, cx));
                    });
                    if index == 0 {
                        button = button.focus(focus.clone());
                    }
                    buttons = buttons.child(button);
                }
                vec![
                    Row::new("row-not-signed-in", "Not signed in")
                        .first(true)
                        .help_element(failure_help(help, failure))
                        .control(buttons)
                        .render(cx),
                ]
            }
        }
    }

    /// The Runtime section.
    fn runtime(&mut self, entry: &ProviderSettings, cx: &mut Context<Self>) -> AnyElement {
        let mut rows: Vec<Row> = Vec::new();
        let id = |text: String, copy: &'static str| Value::Id {
            text,
            copy,
            log: self.log.clone(),
        };
        let path_value = |this: &Self, key_prefix: &str, text: String, copy: &'static str| {
            if panel::split_personal_path(&text).is_some() {
                let key = format!("runtime:{key_prefix}:{}", entry.id);
                let revealed = this.is_personal_revealed(&key);
                let toggle_this = cx.entity().downgrade();
                let on_toggle: crate::view::Press = Rc::new(move |_, cx| {
                    let key = key.clone();
                    let _ = toggle_this.update(cx, |s, cx| s.toggle_personal(key, cx));
                });
                Value::RedactedId {
                    text,
                    revealed,
                    copy,
                    log: this.log.clone(),
                    on_toggle,
                }
            } else {
                Value::Id {
                    text,
                    copy,
                    log: this.log.clone(),
                }
            }
        };
        if let Some(runtime) = &entry.runtime {
            let binary = runtime
                .binary_value
                .clone()
                .unwrap_or_else(|| runtime.binary.clone());
            rows.push(Row::new("row-binary", "Binary").value(path_value(
                self,
                "binary",
                binary,
                "Copy the binary's path",
            )));
            rows.push(Row::new("row-home", "Config folder").value(path_value(
                self,
                "home",
                runtime.resolved_home.clone(),
                "Copy the folder's path",
            )));
        }
        if let Some(endpoint) = &entry.endpoint {
            rows.push(
                Row::new("row-endpoint", "Endpoint")
                    .value(id(endpoint.clone(), "Copy the address")),
            );
        }
        rows.push(Row::new("row-protocol", "Protocol").value(Value::Text(entry.protocol.clone())));
        if !entry.harness {
            rows.push(Row::new("row-loop", panel::LOOP.0).help(panel::LOOP.1));
        }
        for (index, (title, help)) in panel::runtime_notes(&entry.id).iter().enumerate() {
            rows.push(
                Row::new(SharedString::from(format!("row-note-{index}")), *title).help(*help),
            );
        }
        let rows = rows
            .into_iter()
            .enumerate()
            .map(|(i, r)| r.first(i == 0).render(cx))
            .collect();
        section("runtime", "Runtime", None, rows, cx)
    }
}

/// The API key field: a password field (dots, no value or text for
/// assistive technology, no copy, cut or keyboard selection; paste works),
/// monospace, 300 px.
pub(super) fn key_field(
    input: &Entity<crate::view::input::InputState>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    use crate::view::input::{
        Copy, Cut, SelectAll, SelectToEnd, SelectToEndOfLine, SelectToNextWordEnd,
        SelectToPreviousWordStart, SelectToStart, SelectToStartOfLine,
    };
    use crate::view::input::{SelectDown, SelectLeft, SelectRight, SelectUp};
    let fonts = fonts(cx);
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    let refuse = |d: Stateful<Div>| {
        d.capture_action(|_: &SelectAll, _, cx| cx.stop_propagation())
            .capture_action(|_: &SelectLeft, _, cx| cx.stop_propagation())
            .capture_action(|_: &SelectRight, _, cx| cx.stop_propagation())
            .capture_action(|_: &SelectUp, _, cx| cx.stop_propagation())
            .capture_action(|_: &SelectDown, _, cx| cx.stop_propagation())
            .capture_action(|_: &SelectToStart, _, cx| cx.stop_propagation())
            .capture_action(|_: &SelectToEnd, _, cx| cx.stop_propagation())
            .capture_action(|_: &SelectToStartOfLine, _, cx| cx.stop_propagation())
            .capture_action(|_: &SelectToEndOfLine, _, cx| cx.stop_propagation())
            .capture_action(|_: &SelectToNextWordEnd, _, cx| cx.stop_propagation())
            .capture_action(|_: &SelectToPreviousWordStart, _, cx| cx.stop_propagation())
            .capture_action(|_: &Copy, _, cx| cx.stop_propagation())
            .capture_action(|_: &Cut, _, cx| cx.stop_propagation())
    };
    refuse(
        div()
            .id("api-key-field")
            .w(px(300.))
            .max_w_full()
            .h(px(34.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(colour::raised())
            .shadow(if focused {
                theme::settings::input_focus(true)
            } else {
                shadow::field_face()
            })
            .font_family(fonts.data.clone())
            .text_size(px(12.5))
            .text_color(colour::bone()),
    )
    .child(
        div().flex_1().min_w_0().child(
            Input::new(input)
                .aria_label("API key")
                .password()
                .appearance(false)
                .text_size(px(12.5)),
        ),
    )
    .into_any_element()
}
