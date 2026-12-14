//! The composer's `/` menu (slash agent; `state::slash`, T3 Code's
//! `ComposerCommandMenu`): with a CLI's model chosen in a Build chat, a
//! `/word` at the caret lists that CLI's commands (at the message's start)
//! and skills, read with `Command::ReadCliExtras` when the model or the
//! chat changes and kept from the core's pushed `Update::CliExtras`. Each
//! row is its name, its own one-line description and, for a skill, its
//! source. Up and Down move round, Enter or Tab chooses, Escape closes it
//! for that word; the pointer highlights and a click chooses, the composer
//! keeping the focus. A command goes in as `/name `; a skill as a chip
//! whose text is `$name`, which the core reads per CLI. With another model
//! `/` is plain text.

use crate::view::input::InlineToken;
use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::ChatPane;
use crate::state::slash::{self, Item, Triggers};
use crate::view::controls::fonts;
use crate::view::theme::{self, TextKind, colour, shadow};
use crate::{CliExtras, Command};

/// T3 Code's row while the list is read (`ComposerCommandMenu.tsx`).
pub const LOADING: &str = "Searching workspace skills...";
/// T3 Code's row when nothing matches under `/`.
pub const NO_MATCH: &str = "No matching command.";

/// The chosen CLI's list as last read.
pub enum Read {
    /// Asked, not yet answered.
    Loading,
    /// Its commands and skills.
    Ready(CliExtras),
    /// The core's sentence.
    Failed(String),
}

/// The menu's state in the chat pane.
#[derive(Default)]
pub struct SlashState {
    /// The provider and chat asked about, and their list.
    pub extras: Option<((String, Option<String>), Read)>,
    /// The open trigger and what Escape dismissed.
    pub triggers: Triggers,
    /// The row the person moved to, and the search it was moved in.
    pub highlighted: Option<(String, String)>,
    /// The composer's text when last seen: a change is an edit, else a
    /// caret move.
    seen: String,
    scroll: ScrollHandle,
}

/// What the open menu shows.
pub enum Rows {
    /// The loading row.
    Loading,
    /// The failure's row.
    Failed(String),
    /// The rows and the highlighted one.
    Items(Vec<Item>, Option<String>),
}

impl ChatPane {
    /// The chosen model or the chat changed: a CLI's list is read for that
    /// pair once; another provider has none.
    pub(crate) fn sync_extras(&mut self, cx: &mut Context<Self>) {
        let provider = self.pickers.read(cx).choice().provider.clone();
        if !slash::is_cli(&provider) {
            if self.slash.extras.take().is_some() {
                self.slash.triggers.reset();
                cx.notify();
            }
            return;
        }
        let key = (provider, self.open.clone());
        if self.slash.extras.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        self.slash.extras = Some((key.clone(), Read::Loading));
        self.slash.highlighted = None;
        self.options.core.send(Command::ReadCliExtras {
            provider: key.0,
            workspace: key.1,
        });
        cx.notify();
    }

    /// `Update::CliExtras`: kept when it answers the pair asked about.
    pub fn cli_extras(
        &mut self,
        provider: String,
        workspace: Option<String>,
        extras: Result<CliExtras, String>,
        cx: &mut Context<Self>,
    ) {
        let Some((key, read)) = self.slash.extras.as_mut() else {
            return;
        };
        if key.0 != provider || key.1 != workspace {
            return;
        }
        *read = match extras {
            Ok(extras) => Read::Ready(extras),
            Err(error) => Read::Failed(error),
        };
        cx.notify();
    }

    /// The composer changed or its caret moved: the trigger at a collapsed
    /// caret opens, follows or closes the menu (`state::slash::Triggers`).
    pub(crate) fn slash_follow(&mut self, cx: &mut Context<Self>) {
        let (text, at) = {
            let c = self.composer.read(cx);
            (c.value().to_string(), c.selected_range())
        };
        let offered = self.slash.extras.is_some()
            && self.palette.is_none()
            && self.bench.surface == super::bench::Surface::Chat;
        let found = (offered && at.start == at.end)
            .then(|| slash::trigger(&text, at.end))
            .flatten();
        let before = self.slash.triggers.clone();
        if text != self.slash.seen {
            self.slash.seen = text;
            self.slash.triggers.edited(found);
        } else {
            self.slash.triggers.caret_moved(found);
        }
        if self.slash.triggers != before {
            cx.notify();
        }
    }

    /// The search the highlight belongs to.
    fn slash_search(&self) -> String {
        self.slash
            .triggers
            .open
            .as_ref()
            .map(|t| format!("{}:{}", t.range.start, t.query))
            .unwrap_or_default()
    }

    /// What the open menu shows; none while it is closed.
    pub fn slash_rows(&self) -> Option<Rows> {
        let trigger = self.slash.triggers.open.as_ref()?;
        let (_, read) = self.slash.extras.as_ref()?;
        Some(match read {
            Read::Loading => Rows::Loading,
            Read::Failed(error) => Rows::Failed(error.clone()),
            Read::Ready(extras) => {
                let items = slash::search(extras, &trigger.query, trigger.range.start == 0);
                let active = slash::active(
                    &items,
                    self.slash.highlighted.as_ref(),
                    &self.slash_search(),
                );
                Rows::Items(items, active)
            }
        })
    }

    /// The menu's keys, before the palette's and the text box's: Up, Down,
    /// Enter or Tab (no Shift), Escape. True when the key was its own.
    pub(crate) fn slash_key(
        &mut self,
        key: &str,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(rows) = self.slash_rows() else {
            return false;
        };
        if key == "escape" {
            self.slash.triggers.dismiss();
            self.slash.highlighted = None;
            cx.notify();
            return true;
        }
        let Rows::Items(items, active) = rows else {
            return false;
        };
        match key {
            "down" | "up" if !shift && !items.is_empty() => {
                let next = slash::nudge(&items, active.as_deref(), key == "down")
                    .expect("a row to move to");
                let at = items.iter().position(|i| i.id() == next).expect("listed");
                self.slash.highlighted = Some((next, self.slash_search()));
                self.slash.scroll.scroll_to_item(at);
                let said = row_name(&items[at]);
                self.options
                    .announcer
                    .update(cx, |a, cx| a.polite(said, cx));
                cx.notify();
                true
            }
            "enter" | "tab" if !shift => {
                let chosen = active
                    .and_then(|id| items.iter().find(|i| i.id() == id).cloned())
                    .or_else(|| items.first().cloned());
                match chosen {
                    Some(item) => {
                        self.choose_slash(item, window, cx);
                        true
                    }
                    None => false,
                }
            }
            _ => false,
        }
    }

    /// Puts the chosen row in place of the `/word` (a space after it
    /// reused): a command as `/name `, a skill as its chip (`$name`) and a
    /// space. The menu closes.
    pub(crate) fn choose_slash(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let Some(trigger) = self.slash.triggers.open.clone() else {
            return;
        };
        self.slash.triggers.reset();
        self.slash.highlighted = None;
        let text = self.composer.read(cx).value().to_string();
        self.log("slash", serde_json::json!({ "chose": item.id() }));
        match item {
            Item::Command(command) => {
                let replacement = format!("/{} ", command.name);
                let end = slash::extend_for_trailing_space(&text, trigger.range.end, &replacement);
                self.composer.update(cx, |c, cx| {
                    c.set_selected_range(trigger.range.start..end, cx);
                    c.replace(replacement, window, cx);
                });
            }
            Item::Skill(skill) => {
                let end = slash::extend_for_trailing_space(&text, trigger.range.end, " ");
                let token = InlineToken::new(
                    format!("{}{}", slash::SKILL_TOKEN, skill.name),
                    slash::skill_text(&skill.name),
                );
                self.composer.update(cx, |c, cx| {
                    c.replace_range_with_token(trigger.range.start..end, token, window, cx)
                        .unwrap_or_else(|e| panic!("a skill's chip fits the composer: {e:?}"));
                    c.insert(" ", window, cx);
                });
            }
        }
        self.composer_empty = false;
        self.slash.seen = self.composer.read(cx).value().to_string();
        self.composer.update(cx, |c, cx| c.focus(window, cx));
        cx.notify();
    }

    /// The menu's element, over the composer box; none while closed.
    pub(crate) fn slash_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let rows = self.slash_rows()?;
        let fonts = fonts(cx);
        let width = f32::from(window.viewport_size().width);
        let mut list = div()
            .id("slash-list")
            .role(Role::ListBox)
            .aria_label("Commands and skills")
            .track_scroll(&self.slash.scroll)
            .max_h(px(288.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(6.));
        let line = |id: &'static str, role: Role, text: String| {
            theme::text(
                div()
                    .id(id)
                    .role(role)
                    .aria_label(text.clone())
                    .px(px(8.))
                    .py(px(8.)),
                TextKind::EmptySub,
                &fonts,
            )
            .child(text)
        };
        match rows {
            Rows::Loading => list = list.child(line("slash-loading", Role::Status, LOADING.into())),
            Rows::Failed(error) => list = list.child(line("slash-failed", Role::Alert, error)),
            Rows::Items(items, _) if items.is_empty() => {
                list = list.child(line("slash-empty", Role::Status, NO_MATCH.into()))
            }
            Rows::Items(items, active) => {
                let count = items.len();
                list = list.aria_size_of_set(count);
                let search = self.slash_search();
                for (position, item) in items.into_iter().enumerate() {
                    let id = item.id();
                    let on = active.as_deref() == Some(id.as_str());
                    let this = cx.entity().downgrade();
                    let hover_this = this.clone();
                    let hover = (id.clone(), search.clone());
                    let description = item.description().map(str::to_string);
                    let (prefix, name, badge) = match &item {
                        Item::Command(c) => ("/", c.name.clone(), None),
                        Item::Skill(s) => ("/skill:", s.name.clone(), Some(slash::badge(s.source))),
                    };
                    let label = div().flex_none().max_w(px(width * 0.45)).truncate().child(
                        StyledText::new(format!("{prefix}{name}")).with_highlights(
                            matches!(item, Item::Skill(_)).then(|| {
                                (
                                    0..prefix.len(),
                                    HighlightStyle {
                                        color: Some(colour::dim()),
                                        ..Default::default()
                                    },
                                )
                            }),
                        ),
                    );
                    let row = theme::text(
                        div()
                            .id(("slash-row", position))
                            .role(Role::ListBoxOption)
                            .aria_label(row_name(&item))
                            .aria_selected(on)
                            .aria_position_in_set(position)
                            .aria_size_of_set(count)
                            .on_hover(move |hovered, _, cx| {
                                if *hovered {
                                    let hover = hover.clone();
                                    let _ = hover_this.update(cx, |c, cx| {
                                        if c.slash.highlighted.as_ref() != Some(&hover) {
                                            c.slash.highlighted = Some(hover);
                                            cx.notify();
                                        }
                                    });
                                }
                            })
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.prevent_default()
                            })
                            .on_click(move |_, window, cx| {
                                let item = item.clone();
                                let _ = this.update(cx, |c, cx| c.choose_slash(item, window, cx));
                            }),
                        TextKind::MenuItem,
                        &fonts,
                    )
                    .flex_none()
                    .h(px(32.))
                    .px(px(9.))
                    .rounded(px(7.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(colour::ash())
                    .when(on, |d| d.bg(colour::raised()).text_color(colour::bone()))
                    .child(label)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(colour::dim())
                            .children(description),
                    )
                    .children(badge.map(|badge| {
                        div()
                            .flex_none()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(5.))
                            .bg(colour::raised())
                            .text_size(px(11.))
                            .text_color(colour::ash())
                            .child(badge)
                    }));
                    list = list.child(row);
                }
            }
        }
        Some(
            div()
                .id("slash-menu")
                .occlude()
                .rounded(px(12.))
                .overflow_hidden()
                .bg(colour::well())
                .shadow(shadow::panel())
                // A press outside the composer's box closes it, as the
                // palette's.
                .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if this.in_composer_box(event.position) {
                        return;
                    }
                    this.slash.triggers.dismiss();
                    cx.notify();
                }))
                .child(list)
                .into_any_element(),
        )
    }
}

/// A row's name for assistive technology: what it shows, in order.
fn row_name(item: &Item) -> String {
    let mut name = match item {
        Item::Command(c) => format!("/{}", c.name),
        Item::Skill(s) => format!("/skill:{}", s.name),
    };
    if let Some(description) = item.description() {
        name.push_str(", ");
        name.push_str(description);
    }
    if let Item::Skill(s) = item {
        name.push_str(", ");
        name.push_str(slash::badge(s.source));
    }
    name
}
