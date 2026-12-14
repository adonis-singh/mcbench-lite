//! Single-line and multi-line text inputs backed directly by `gpui_base::input`.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, DefiniteLength, Edges, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Rems, RenderOnce, Role, SharedString, StyleRefinement, Styled,
    TextAlign, Window, div, px,
};
use gpui_base::{InputBase, RoleOverride, StyledExt as _};

pub use gpui_base::actions::{SelectDown, SelectLeft, SelectRight, SelectUp};
pub use gpui_base::input::{
    Copy, CursorBlink, Cut, Enter, Escape, IndentInline, InlineField, InlineFieldError,
    InlineFieldStyle, InlineToken, InputContent, InputEvent, InputState, MoveDown, MoveUp,
    OutdentInline, Paste, Position, SelectAll, SelectToEnd, SelectToEndOfLine, SelectToNextWordEnd,
    SelectToPreviousWordStart, SelectToStart, SelectToStartOfLine, TextareaState,
};

use super::theme::colour;

const LINE_HEIGHT: Rems = Rems(1.25);

fn editor_style() -> gpui_base::input::InputEditorStyle {
    gpui_base::input::InputEditorStyle {
        foreground: colour::bone(),
        muted_foreground: colour::dim(),
        background: colour::well(),
        border: colour::line(),
        selection: colour::selection(),
        caret: colour::bone(),
        ..Default::default()
    }
}

fn default_token_renderer() -> gpui_base::input::InlineTokenRenderer {
    Rc::new(|ctx, _, _| {
        let (bg, border) = if ctx.is_selected() {
            (colour::selection(), colour::selection().alpha(1.))
        } else {
            (colour::raised(), colour::line())
        };
        div()
            .id("input-token")
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .h(ctx.line_height())
            .max_w(ctx.available_width())
            .rounded(px(6.))
            .border_1()
            .bg(bg)
            .border_color(border)
            .text_color(colour::bone())
            .when(ctx.is_disabled(), |this| this.opacity(0.5))
            .child(
                div()
                    .min_w_0()
                    .text_ellipsis()
                    .child(ctx.token().label().clone()),
            )
            .into_any_element()
    })
}

/// A single-line text input element bound to an [`InputState`].
#[derive(IntoElement)]
pub struct Input {
    state: Entity<InputState>,
    style: StyleRefinement,
    appearance: bool,
    password: bool,
    large: bool,
    aria_label: Option<SharedString>,
}

impl Input {
    /// Creates an input bound to `state`.
    pub fn new(state: &Entity<InputState>) -> Self {
        Self {
            state: state.clone(),
            style: StyleRefinement::default(),
            appearance: true,
            password: false,
            large: false,
            aria_label: None,
        }
    }

    /// Sets the accessibility label announced for this input.
    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Controls whether the input draws its own background and border.
    pub fn appearance(mut self, appearance: bool) -> Self {
        self.appearance = appearance;
        self
    }

    /// Marks the input as a password field (secret role, value hidden from a11y).
    pub fn password(mut self) -> Self {
        self.password = true;
        self
    }

    /// Uses a 44 px tall input box (matching the prompt editor's title field).
    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }
}

impl Styled for Input {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Input {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let text_align = self.style.text.text_align.unwrap_or(TextAlign::Left);
        let state = self.state.clone();
        let password = self.password;
        state.update(cx, |s, cx| {
            s.install_token_presentation(Some(default_token_renderer()), None, password);
            s.set_editor_style(editor_style());
            s.set_editor_paddings(Edges::default());
            s.set_text_align(text_align, cx);
        });

        let presentation = state.read(cx).presentation();
        let is_password = password || presentation.is_masked();
        let role = if is_password {
            Role::PasswordInput
        } else {
            Role::TextInput
        };
        #[cfg(target_os = "macos")]
        if presentation.focus_handle().is_focused(window) && !presentation.is_disabled() {
            gpui_base::input::set_text_content_type(window, is_password.then_some("password"));
        }

        let placeholder = Some(presentation.placeholder().clone()).filter(|p| !p.is_empty());
        let aria_label = self.aria_label.or_else(|| placeholder.clone());
        state.update(cx, |s, _| {
            s.set_accessibility(
                gpui_base::input::InputAccessibility::new(Some(role))
                    .with_label(aria_label)
                    .with_placeholder(placeholder)
                    .with_value_exposed(!is_password),
            );
        });

        let focused = !presentation.is_disabled() && state.read(cx).has_selection_focus(window, cx);
        let (h, pad_x, pad_y): (Pixels, Pixels, Pixels) = if self.large {
            (px(44.), px(12.), px(10.))
        } else {
            (px(32.), px(10.), px(8.))
        };
        let id: ElementId = ("input", state.entity_id()).into();

        InputBase::new(id)
            .semantic_owner(state.entity_id())
            .focused(focused)
            .role(RoleOverride::Presentational)
            .flex()
            .flex_row()
            .size_full()
            .line_height(LINE_HEIGHT)
            .px(pad_x)
            .py(pad_y)
            .h(h)
            .text_sm()
            .items_center()
            .when(self.appearance, |this| {
                this.bg(colour::well())
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if focused {
                        colour::bone_24()
                    } else {
                        colour::line()
                    })
            })
            .refine_style(&self.style)
            .child(state)
            .relative()
            .render(window, cx)
    }
}

/// A multi-line text input element bound to a [`TextareaState`].
#[derive(IntoElement)]
pub struct Textarea {
    state: Entity<TextareaState>,
    style: StyleRefinement,
    height: Option<DefiniteLength>,
    appearance: bool,
    aria_label: Option<SharedString>,
}

impl Textarea {
    /// Creates a multi-line textarea bound to `state`.
    pub fn new(state: &Entity<TextareaState>) -> Self {
        Self {
            state: state.clone(),
            style: StyleRefinement::default(),
            height: None,
            appearance: true,
            aria_label: None,
        }
    }

    /// Sets the accessibility label announced for this textarea.
    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Controls whether the textarea draws its own background and border.
    pub fn appearance(mut self, appearance: bool) -> Self {
        self.appearance = appearance;
        self
    }

    /// Sets an explicit height on the textarea.
    pub fn h(mut self, height: impl Into<DefiniteLength>) -> Self {
        self.height = Some(height.into());
        self
    }
}

impl Styled for Textarea {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Textarea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let text_align = self.style.text.text_align.unwrap_or(TextAlign::Left);
        let state = self.state.clone();
        state.update(cx, |s, cx| {
            s.install_token_presentation(Some(default_token_renderer()), None, false);
            s.set_editor_style(editor_style());
            s.set_editor_paddings(Edges {
                top: px(8.),
                right: px(10.),
                bottom: px(8.),
                left: px(10.),
            });
            s.set_text_align(text_align, cx);
        });

        let presentation = state.read(cx).presentation();
        let placeholder = Some(presentation.placeholder().clone()).filter(|p| !p.is_empty());
        let aria_label = self.aria_label.or_else(|| placeholder.clone());
        state.update(cx, |s, _| {
            s.set_accessibility(
                gpui_base::input::InputAccessibility::new(Some(Role::MultilineTextInput))
                    .with_label(aria_label)
                    .with_placeholder(placeholder)
                    .with_value_exposed(true),
            );
        });

        let focused = !presentation.is_disabled() && state.read(cx).has_selection_focus(window, cx);
        let id: ElementId = ("input", state.entity_id()).into();

        InputBase::new(id)
            .semantic_owner(state.entity_id())
            .focused(focused)
            .role(RoleOverride::Presentational)
            .flex()
            .flex_row()
            .size_full()
            .line_height(LINE_HEIGHT)
            .text_sm()
            .h_auto()
            .when_some(self.height, |this, height| this.h(height))
            .when(self.appearance, |this| {
                this.bg(colour::well())
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if focused {
                        colour::bone_24()
                    } else {
                        colour::line()
                    })
            })
            .items_center()
            .refine_style(&self.style)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .child(div().relative().flex_1().child(state)),
            )
            .relative()
            .render(window, cx)
    }
}
