//! Behavior and infrastructure foundations for GPUI applications.

mod a11y_disabled;
pub mod actions;
pub mod animation;
mod auto_scroll;
mod event;
mod focus_trap;
mod geometry;
mod global_state;
pub mod input;
mod layout_direction;
#[cfg(all(target_os = "macos", not(test)))]
mod macos_accessibility;
mod observe;
mod overscroll;
mod reduce_motion;
mod root;
mod scroll_bounce;
mod scrollbar;
mod state_style;
mod styled;
mod text_boundary;
mod theme;
pub mod theme_tokens;
mod touch_selection;

pub use auto_scroll::AutoScroll;
pub use event::{InteractiveElementExt, OngoingScrollExt};
pub use focus_trap::FocusTrapElement;
#[doc(hidden)]
pub use focus_trap::active_focus_trap;
pub use geometry::*;
pub use global_state::{DeferredPopover, GlobalState};
pub use input::{Input, InputBase, InputStyles, Textarea};
pub use layout_direction::{LayoutDirection, LogicalStyledExt};
#[cfg(all(target_os = "macos", not(test)))]
#[doc(hidden)]
pub use macos_accessibility::install_window_hit_test_forwarder;
pub use observe::{ObservedElement, ObservedTextElement, TestSupportExt, TestTextExt};
pub use reduce_motion::{
    ReduceMotionPreference, apply_system_reduce_motion, set_reduce_motion_preference,
};
pub use root::{Root, RootPlugin};
pub use scroll_bounce::{ScrollBounce, ScrollBounceMotion};
pub use scrollbar::{
    Scrollbar, ScrollbarAxis, ScrollbarEntrance, ScrollbarHandle, ScrollbarMode, ScrollbarMotion,
    ScrollbarStyles, ScrollbarThumbStyle, ScrollbarTrackStyle,
};
pub use state_style::StateStyle;
#[cfg(any(feature = "inspector", debug_assertions))]
pub use styled::styled_ext_reflection_methods;
pub use styled::{RoleOverride, StyledExt, box_shadow, h_flex, v_flex};
pub use theme::{ScrollbarTheme, Theme, ThemeAppearance};
pub use theme_tokens::{
    ColorTokens, RadiusTokens, SemanticThemeTokens, ShadowTokens, SpacingTokens, TextStyleToken,
    TypographyTokens,
};
pub use touch_selection::{SelectionEdge, TouchHandle, TouchSelectionSnapshot};

use gpui::App;

/// Returns whether the application is compiled for iOS or Android.
#[inline]
pub const fn is_mobile() -> bool {
    cfg!(any(target_os = "ios", target_os = "android"))
}

/// Initializes global infrastructure owned by the base layer.
pub fn init(cx: &mut App) {
    let _ = Theme::global_mut(cx);
    GlobalState::init(cx);
    reduce_motion::init(cx);
    layout_direction::init(cx);
    focus_trap::init(cx);
    input::init(cx);
    root::init(cx);
}
