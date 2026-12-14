//! A Settings section and row (`SettingsSection`, `SettingsRow`,
//! `web/app.js:651-671`; `style-viewer-routes.md` 1.10 `.s-section`,
//! `.s-card`, `.s-row`) with its control or value, the panes' head, a text
//! field.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

use crate::view::input::{Input, InputState};
use gpui::prelude::FluentBuilder as _;
use gpui::*;

use crate::ActionLog;
use crate::state::settings as panel;
use crate::view::controls::{CopyButton, fonts, pointer_tip};
use crate::view::theme::{self, TextKind, colour, shadow};
use crate::view::{Activate, Press};

thread_local! {
    static NARROW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The window is 980 px wide or less: rows stack their control under
/// their text (`.s-row` at 980 px and below). Set by the layer each frame.
pub fn set_narrow(narrow: bool) {
    NARROW.with(|n| n.set(narrow));
}

fn narrow() -> bool {
    NARROW.with(|n| n.get())
}

/// A section: its head (`h4` and an action at the right), then a card
/// holding the rows. A group named by its title.
pub fn section(
    id: impl Into<ElementId>,
    title: &str,
    action: Option<AnyElement>,
    rows: Vec<AnyElement>,
    cx: &App,
) -> AnyElement {
    let fonts = fonts(cx);
    div()
        .id(id.into())
        .role(Role::Group)
        .aria_label(title.to_string())
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(2.))
                .child(
                    theme::text(
                        div()
                            .id("section-head")
                            .role(Role::Heading)
                            .aria_label(title.to_string())
                            .aria_level(4),
                        TextKind::SettingsSectionHead,
                        &fonts,
                    )
                    .text_color(theme::settings::section_head())
                    .child(title.to_string()),
                )
                .children(action),
        )
        .child(
            div()
                .rounded(px(12.))
                .bg(theme::settings::card())
                .shadow(theme::settings::card_ring())
                .flex()
                .flex_col()
                .children(rows),
        )
        .into_any_element()
}

/// A row's help: plain text, or text with a failure after it.
pub enum Help {
    /// None.
    None,
    /// Text.
    Text(String),
    /// Any element (a link line, a failure line).
    Element(AnyElement),
}

/// A row's value at its end (`.s-value`), named and valued by its text.
pub enum Value {
    /// A path, an address or another identifier, monospace: past its room
    /// it is shortened in the middle (its start and its end, a file's name,
    /// kept), the whole of it on hover, beside a copy button named `copy`.
    Id {
        /// The text.
        text: String,
        /// The copy button's name and tip.
        copy: &'static str,
        /// The action log, where a copy is recorded.
        log: Option<ActionLog>,
    },
    /// A path containing personal info (e.g. OS username) that blurs and
    /// scrambles the personal segment until clicked.
    RedactedId {
        /// The real full path (copied by the copy button, shown when revealed).
        text: String,
        /// Whether the personal segment is currently revealed.
        revealed: bool,
        /// The copy button's name and tip.
        copy: &'static str,
        /// The action log, where a copy is recorded.
        log: Option<ActionLog>,
        /// Toggles reveal/blur when clicked.
        on_toggle: Press,
    },
    /// Free text: past its room beside the title it moves under it.
    Text(String),
}

/// The narrowest a row's title and help get beside a [`Value::Text`]
/// before the value moves under them.
const TITLE_MIN: f32 = 200.;

/// How a row's end gives way when it does not fit.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// A control: its own size, at most 60% of the row.
    Fixed,
    /// An identifier: at most 60% of the row, narrower when the title needs
    /// the room, shortened in the middle.
    Shrinks,
    /// Free text: beside the title when both fit, else under it.
    Wraps,
}

/// A row: its title and help on the left, its control or value on the
/// right; rows after the first draw a hairline above. `flash` draws the
/// palette's flash (`setting-flash`, 1.4 s) at `t` of its run. A value
/// never overlaps the title: an identifier is shortened, free text moves
/// under it.
pub struct Row {
    /// The element id.
    pub id: ElementId,
    /// The title, as the row's name.
    pub title: String,
    /// The help.
    pub help: Help,
    /// The control.
    pub control: Option<AnyElement>,
    /// The value, instead of a control.
    pub value: Option<Value>,
    /// The first row of its card.
    pub first: bool,
    /// The flash's progress, while it runs.
    pub flash: Option<f32>,
    /// The control's tip (`data-tip`), when it has one.
    pub tip: Option<&'static str>,
}

impl Row {
    /// A row titled `title`.
    pub fn new(id: impl Into<ElementId>, title: impl Into<String>) -> Row {
        Row {
            id: id.into(),
            title: title.into(),
            help: Help::None,
            control: None,
            value: None,
            first: false,
            flash: None,
            tip: None,
        }
    }

    /// Its help text.
    pub fn help(mut self, help: impl Into<String>) -> Row {
        self.help = Help::Text(help.into());
        self
    }

    /// Its help as an element.
    pub fn help_element(mut self, help: AnyElement) -> Row {
        self.help = Help::Element(help);
        self
    }

    /// Its control.
    pub fn control(mut self, control: impl IntoElement) -> Row {
        assert!(self.value.is_none(), "{}: a control or a value", self.title);
        self.control = Some(control.into_any_element());
        self
    }

    /// Its value.
    pub fn value(mut self, value: Value) -> Row {
        assert!(
            self.control.is_none(),
            "{}: a control or a value",
            self.title
        );
        self.value = Some(value);
        self
    }

    /// The first row of its card.
    pub fn first(mut self, first: bool) -> Row {
        self.first = first;
        self
    }

    /// Its tip.
    pub fn tip(mut self, tip: &'static str) -> Row {
        self.tip = Some(tip);
        self
    }

    /// Flashing at `t`.
    pub fn flash(mut self, t: Option<f32>) -> Row {
        self.flash = t;
        self
    }

    /// The row.
    pub fn render(self, cx: &App) -> AnyElement {
        let fonts = fonts(cx);
        let help_selector = || format!("settings-row-help:{}", self.title);
        let help = match self.help {
            Help::None => None,
            Help::Text(text) => Some(
                theme::text(
                    div()
                        .id("help")
                        .debug_selector(help_selector)
                        .role(Role::Label)
                        .aria_label(text.clone())
                        .aria_value(text.clone()),
                    TextKind::SettingsRowHelp,
                    &fonts,
                )
                .text_color(theme::settings::help())
                .max_w(px(62. * 6.4))
                .child(text)
                .into_any_element(),
            ),
            Help::Element(element) => Some(
                theme::text(
                    div().debug_selector(help_selector),
                    TextKind::SettingsRowHelp,
                    &fonts,
                )
                .text_color(theme::settings::help())
                .max_w(px(62. * 6.4))
                .child(element)
                .into_any_element(),
            ),
        };
        // At 980 px and below the row stacks its end under its text.
        let stacked = narrow();
        let (end, fit) = match self.value {
            Some(value) => {
                let fit = match value {
                    Value::Id { .. } | Value::RedactedId { .. } => Fit::Shrinks,
                    Value::Text(_) => Fit::Wraps,
                };
                (Some(value_element(value, &fonts, cx)), fit)
            }
            None => (self.control, Fit::Fixed),
        };
        let title = self.title.clone();
        let end = end.map(|c| {
            div()
                .id("control")
                .debug_selector(|| format!("settings-row-control:{title}"))
                .flex()
                .items_center()
                .gap(px(4.))
                .map(|d| match fit {
                    Fit::Fixed => d
                        .flex_none()
                        .max_w(relative(if stacked { 1. } else { 0.6 })),
                    Fit::Shrinks => {
                        d.flex_initial()
                            .min_w_0()
                            .max_w(relative(if stacked { 1. } else { 0.6 }))
                    }
                    Fit::Wraps => d.flex_none().max_w_full(),
                })
                .map(|d| {
                    if stacked {
                        d.justify_start()
                    } else {
                        d.justify_end()
                    }
                })
                .child(c)
        });
        let wraps = fit == Fit::Wraps && !stacked;
        // A group named by its title, so its title is read with the
        // control inside it; its help a label under it.
        let row = div()
            .id(self.id)
            .debug_selector(|| format!("settings-row:{}", self.title))
            .role(Role::Group)
            .aria_label(self.title.clone())
            .relative()
            .min_h(px(56.))
            .px(px(16.))
            .py(px(12.))
            .flex()
            .map(|d| {
                if stacked {
                    d.flex_col().items_start().gap(px(10.))
                } else {
                    d.items_center().justify_between().gap_x(px(32.))
                }
            })
            .when(wraps, |d| d.flex_wrap().gap_y(px(10.)))
            .when(!self.first, |d| {
                d.border_t_1().border_color(theme::settings::hairline())
            })
            .when_some(self.flash, |d, t| {
                // 8% bone over the first 35%, then fading out.
                let strength = if t < 0.35 { 1. } else { (1. - t) / 0.65 };
                d.bg(theme::settings::flash().opacity(strength))
            })
            .child(
                div()
                    .flex_1()
                    .map(|d| {
                        if wraps {
                            d.min_w(px(TITLE_MIN))
                        } else {
                            d.min_w_0()
                        }
                    })
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        theme::text(div(), TextKind::SettingsRowTitle, &fonts)
                            .debug_selector(|| format!("settings-row-title:{}", self.title))
                            .child(self.title.clone()),
                    )
                    .children(help),
            )
            .children(end);
        // The row's tip (`data-tip` on its control) goes on the row's own
        // node, the one it describes.
        match self.tip {
            Some(tip) => crate::view::controls::tip(row, "row-tip", tip).into_any_element(),
            None => row.into_any_element(),
        }
    }
}

#[derive(Clone, Eq, PartialEq, Hash)]
struct BlurredKey {
    text: String,
    font: Font,
    font_size_bits: u32,
    line_height_bits: u32,
    scale_bits: u32,
    color_bgra: [u8; 4],
    sigma_bits: u32,
    gain_bits: u32,
}

#[derive(Clone)]
struct BlurredBitmap {
    image: Option<Arc<RenderImage>>,
    pad_px: i32,
    width_px: u32,
    height_px: u32,
}

fn blurred_cache() -> &'static Mutex<HashMap<BlurredKey, BlurredBitmap>> {
    static CACHE: OnceLock<Mutex<HashMap<BlurredKey, BlurredBitmap>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn gaussian_kernel(sigma: f32) -> Vec<f32> {
    let radius = (sigma * 3.0).ceil().max(1.0) as usize;
    let inv_two_sigma2 = 1.0 / (2.0 * sigma * sigma);
    let mut weights = Vec::with_capacity(radius + 1);
    let mut sum = 0.0f32;
    for i in 0..=radius {
        let x = i as f32;
        let w = (-x * x * inv_two_sigma2).exp();
        weights.push(w);
        sum += if i == 0 { w } else { 2.0 * w };
    }
    for w in &mut weights {
        *w /= sum;
    }
    weights
}

fn blur_separable(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let kernel = gaussian_kernel(sigma);
    let mut horiz = vec![0.0f32; w * h];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let mut acc = src[row + x] * kernel[0];
            for (d, &weight) in kernel.iter().enumerate().skip(1) {
                if x >= d {
                    acc += src[row + x - d] * weight;
                }
                if x + d < w {
                    acc += src[row + x + d] * weight;
                }
            }
            horiz[row + x] = acc;
        }
    }
    let mut out = vec![0.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = horiz[y * w + x] * kernel[0];
            for (d, &weight) in kernel.iter().enumerate().skip(1) {
                if y >= d {
                    acc += horiz[(y - d) * w + x] * weight;
                }
                if y + d < h {
                    acc += horiz[(y + d) * w + x] * weight;
                }
            }
            out[y * w + x] = acc;
        }
    }
    out
}

fn rasterize_blurred_line(
    layout: &LineLayout,
    line_height: Pixels,
    scale: f32,
    color_bgra: [u8; 4],
    sigma_logical: f32,
    alpha_gain: f32,
    text_system: &TextSystem,
) -> BlurredBitmap {
    let sigma_px = (sigma_logical * scale).max(1.0);
    let pad_px = (sigma_px * 3.0).ceil() as i32 + 2;
    let text_w_px = (f32::from(layout.width) * scale).ceil().max(1.0) as i32;
    let text_h_px = (f32::from(line_height) * scale).ceil().max(1.0) as i32;
    let buf_w = (text_w_px + 2 * pad_px) as usize;
    let buf_h = (text_h_px + 2 * pad_px) as usize;
    let mut alpha = vec![0.0f32; buf_w * buf_h];
    let padding_top = (line_height - layout.ascent - layout.descent) / 2.0;
    let baseline_y = padding_top + layout.ascent;
    let mut painted_any = false;

    for run in &layout.runs {
        for glyph in &run.glyphs {
            let params = RenderGlyphParams {
                font_id: run.font_id,
                glyph_id: glyph.id,
                font_size: layout.font_size,
                subpixel_variant: Point::default(),
                scale_factor: scale,
                is_emoji: false,
                subpixel_rendering: false,
                dilation: 0,
            };
            let Ok(raster_bounds) = text_system.raster_bounds(&params) else {
                continue;
            };
            if raster_bounds.is_zero() {
                continue;
            }
            let Ok((bitmap_size, bytes)) = text_system.rasterize_glyph(&params) else {
                continue;
            };
            let bw = bitmap_size.width.0.max(0) as usize;
            let bh = bitmap_size.height.0.max(0) as usize;
            if bw == 0 || bh == 0 || bytes.is_empty() {
                continue;
            }
            let gx = (f32::from(glyph.position.x) * scale).round() as i32;
            let gy = (f32::from(baseline_y + glyph.position.y) * scale).round() as i32;
            let dst_x0 = pad_px + gx + raster_bounds.origin.x.0;
            let dst_y0 = pad_px + gy + raster_bounds.origin.y.0;
            let stride = if bytes.len() == bw * bh * 4 {
                4
            } else if bytes.len() == bw * bh {
                1
            } else {
                continue;
            };
            for ly in 0..bh {
                let dy = dst_y0 + ly as i32;
                if dy < 0 || dy >= buf_h as i32 {
                    continue;
                }
                let dst_row = dy as usize * buf_w;
                let src_row = ly * bw * stride;
                for lx in 0..bw {
                    let dx = dst_x0 + lx as i32;
                    if dx < 0 || dx >= buf_w as i32 {
                        continue;
                    }
                    let cov = if stride == 4 {
                        bytes[src_row + lx * 4 + 3]
                    } else {
                        bytes[src_row + lx]
                    } as f32
                        / 255.0;
                    if cov > 0.0 {
                        painted_any = true;
                        let cell = &mut alpha[dst_row + dx as usize];
                        *cell += cov * (1.0 - *cell);
                    }
                }
            }
        }
    }

    if !painted_any {
        return BlurredBitmap {
            image: None,
            pad_px,
            width_px: buf_w as u32,
            height_px: buf_h as u32,
        };
    }

    let blurred = blur_separable(&alpha, buf_w, buf_h, sigma_px);
    let mut raw = vec![0u8; buf_w * buf_h * 4];
    let base_a = color_bgra[3] as f32 / 255.0;
    for (i, &val) in blurred.iter().enumerate() {
        let a = (val * alpha_gain * base_a).clamp(0.0, 1.0);
        let a_u8 = (a * 255.0).round() as u8;
        if a_u8 > 0 {
            let p = i * 4;
            raw[p] = color_bgra[0];
            raw[p + 1] = color_bgra[1];
            raw[p + 2] = color_bgra[2];
            raw[p + 3] = a_u8;
        }
    }
    let rgba = image::RgbaImage::from_raw(buf_w as u32, buf_h as u32, raw)
        .expect("blurred text bitmap matches dimensions");
    BlurredBitmap {
        image: Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]))),
        pad_px,
        width_px: buf_w as u32,
        height_px: buf_h as u32,
    }
}

/// Renders text through the window's `TextSystem` and applies a real separable
/// Gaussian blur to the rasterized glyph mask (CSS `filter: blur(...)` parity),
/// preserving the exact unblurred text advance width and baseline.
struct BlurredText {
    text: SharedString,
    sigma: f32,
    alpha_gain: f32,
}

impl BlurredText {
    fn new(text: impl Into<SharedString>, sigma: f32, alpha_gain: f32) -> Self {
        Self {
            text: text.into(),
            sigma,
            alpha_gain,
        }
    }
}

struct BlurredLayout {
    line: Arc<LineLayout>,
    font: Font,
    line_height: Pixels,
    color: Hsla,
}

impl IntoElement for BlurredText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for BlurredText {
    type RequestLayoutState = BlurredLayout;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let text_style = window.text_style();
        let font = text_style.font();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = text_style.line_height_in_pixels(window.rem_size());
        let run = TextRun {
            len: self.text.len(),
            font: font.clone(),
            color: text_style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .layout_line(&self.text, font_size, &[run], None);
        let mut style = Style::default();
        style.size.width = line.width.into();
        style.size.height = line_height.into();
        let layout_id = window.request_layout(style, [], cx);
        (
            layout_id,
            BlurredLayout {
                line,
                font,
                line_height,
                color: text_style.color,
            },
        )
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let scale = window.scale_factor();
        let rgba: Rgba = layout.color.into();
        let color_bgra = [
            (rgba.b * 255.0).round() as u8,
            (rgba.g * 255.0).round() as u8,
            (rgba.r * 255.0).round() as u8,
            (rgba.a * 255.0).round() as u8,
        ];
        let key = BlurredKey {
            text: self.text.to_string(),
            font: layout.font.clone(),
            font_size_bits: f32::from(layout.line.font_size).to_bits(),
            line_height_bits: f32::from(layout.line_height).to_bits(),
            scale_bits: scale.to_bits(),
            color_bgra,
            sigma_bits: self.sigma.to_bits(),
            gain_bits: self.alpha_gain.to_bits(),
        };
        let cached = {
            let mut cache = blurred_cache().lock().unwrap();
            if let Some(hit) = cache.get(&key) {
                hit.clone()
            } else {
                let rendered = rasterize_blurred_line(
                    &layout.line,
                    layout.line_height,
                    scale,
                    color_bgra,
                    self.sigma,
                    self.alpha_gain,
                    window.text_system(),
                );
                if cache.len() >= 64 {
                    cache.clear();
                }
                cache.insert(key, rendered.clone());
                rendered
            }
        };
        let Some(image) = cached.image else {
            return;
        };
        let pad = px(cached.pad_px as f32 / scale);
        let img_bounds = Bounds {
            origin: point(bounds.origin.x - pad, bounds.origin.y - pad),
            size: size(
                px(cached.width_px as f32 / scale),
                px(cached.height_px as f32 / scale),
            ),
        };
        let _ = window.paint_image(img_bounds, img_bounds, Corners::default(), image, 0, false);
    }
}

/// A click-to-reveal Gaussian-blurred + scrambled inline control for personal
/// info (emails, OS home usernames). While blurred, deterministic scrambled
/// glyphs are rasterized and Gaussian-blurred into a sprite so the real
/// characters are never painted or exposed to assistive tech until clicked.
pub fn redacted_inline(
    id: impl Into<ElementId>,
    real: &str,
    revealed: bool,
    mono: bool,
    on_toggle: Press,
    cx: &App,
) -> AnyElement {
    let fonts = fonts(cx);
    let id: ElementId = id.into();
    let (click, key, a11y) = (on_toggle.clone(), on_toggle.clone(), on_toggle);
    let label = if revealed {
        format!("{real}, click to hide")
    } else {
        "Hidden personal info, click to reveal".to_string()
    };
    let base = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .key_context("Part")
        .on_click(move |_, window, cx| click(window, cx))
        .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
            a11y(window, cx)
        })
        .on_action(move |_: &Activate, window, cx| key(window, cx))
        .relative()
        .flex()
        .items_center()
        .rounded(px(5.))
        .px(px(4.))
        .py(px(1.))
        .mx(px(-4.))
        .cursor_pointer()
        .hover(|s| s.bg(colour::hover_well()))
        .when(mono, |d| {
            d.font_family(fonts.data.clone()).text_size(px(12.5))
        });
    if revealed {
        base.text_color(colour::bone()).child(real.to_string())
    } else {
        let scrambled = panel::scramble_secret(real);
        base.text_color(colour::ash())
            .child(BlurredText::new(scrambled, 3.4, 1.5))
    }
    .into_any_element()
}

/// A value's elements: its text as a label (and, for an identifier, the
/// tip with the whole of it and the copy button).
fn value_element(value: Value, fonts: &theme::Fonts, cx: &App) -> AnyElement {
    let label = |text: &str| {
        let text = text.to_string();
        theme::text(
            div()
                .id("value")
                .debug_selector(|| format!("settings-value:{text}"))
                .role(Role::Label)
                .aria_label(text.clone())
                .aria_value(text.clone()),
            TextKind::SettingsValue,
            fonts,
        )
    };
    match value {
        Value::Id { text, copy, log } => {
            let shown = label(&text)
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_middle()
                .font_family(fonts.data.clone())
                .text_size(px(12.5))
                .child(text.clone());
            // The tip on a box around the label, which clips its text and
            // would clip the tip with it; the label already holds the
            // whole text for assistive technology.
            let whole = pointer_tip(
                div().id("value-whole").min_w_0().flex().child(shown),
                "value-tip",
                text.clone(),
            );
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(whole)
                .child(
                    CopyButton::new("copy-value", text, copy).on_copied(move |text, _| {
                        if let Some(log) = &log {
                            log.record("copied", serde_json::json!({ "text": text }));
                        }
                    }),
                )
                .into_any_element()
        }
        Value::RedactedId {
            text,
            revealed,
            copy,
            log,
            on_toggle,
        } => {
            let shown = if let Some((prefix, user, suffix)) = panel::split_personal_path(&text) {
                div()
                    .id("value-redacted")
                    .min_w_0()
                    .flex()
                    .items_center()
                    .font_family(fonts.data.clone())
                    .text_size(px(12.5))
                    .text_color(colour::ash())
                    .child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .child(prefix.to_string()),
                    )
                    .child(redacted_inline(
                        "value-personal-user",
                        user,
                        revealed,
                        true,
                        Rc::clone(&on_toggle),
                        cx,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .child(suffix.to_string()),
                    )
                    .into_any_element()
            } else {
                redacted_inline("value-personal-all", &text, revealed, true, on_toggle, cx)
            };
            let display = if revealed {
                pointer_tip(
                    div().id("value-whole").min_w_0().flex().child(shown),
                    "value-tip",
                    text.clone(),
                )
                .into_any_element()
            } else {
                div()
                    .id("value-whole")
                    .min_w_0()
                    .flex()
                    .child(shown)
                    .into_any_element()
            };
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(display)
                .child(
                    CopyButton::new("copy-value", text, copy).on_copied(move |text, _| {
                        if let Some(log) = &log {
                            log.record("copied", serde_json::json!({ "text": text }));
                        }
                    }),
                )
                .into_any_element()
        }
        Value::Text(text) => label(&text).child(text).into_any_element(),
    }
}

/// A text field (`.s-input`, `.s-filter`): `width` wide, `height` high, on
/// `--raised` with the field face, the gold inset ring when focused (with
/// the glow for `.s-input`), the text monospace when `mono`.
#[allow(clippy::too_many_arguments)]
pub fn field(
    input: &Entity<InputState>,
    name: &str,
    width: f32,
    height: f32,
    mono: bool,
    glow: bool,
    window: &Window,
    cx: &App,
) -> Div {
    let fonts = fonts(cx);
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    // The input draws its own 11 px inset (`padding: 0 11px`).
    let text = Input::new(input)
        .aria_label(name.to_string())
        .appearance(false)
        .text_size(px(if mono { 12.5 } else { 13. }));
    div()
        .w(px(width))
        .max_w_full()
        .h(px(height))
        .flex()
        .items_center()
        .rounded(px(8.))
        .bg(colour::raised())
        .shadow(if focused {
            theme::settings::input_focus(glow)
        } else {
            shadow::field_face()
        })
        .font_family(if mono {
            fonts.data.clone()
        } else {
            fonts.ui.clone()
        })
        .text_size(px(if mono { 12.5 } else { 13. }))
        .text_color(colour::bone())
        .child(div().flex_1().min_w_0().child(text))
}

/// A line of text assistive technology reads (a label named and valued
/// by its text).
pub fn text_label(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text: SharedString = text.into();
    div()
        .id(id.into())
        .role(Role::Label)
        .aria_label(text.clone())
        .aria_value(text.clone())
        .child(text)
}

/// A pane: its head, which stays above the scrolling body (the close
/// button beside it, never over the body), and its body.
pub struct PaneParts {
    /// The head (`pane_head`).
    pub head: AnyElement,
    /// The sections.
    pub body: AnyElement,
}

/// The panes' head (`.pane-head`): its children, then room for the close
/// button.
pub fn pane_head(children: Vec<AnyElement>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(11.))
        .min_h(px(32.))
        .pr(px(40.))
        .children(children)
        .into_any_element()
}

/// A pane's title (`.pane-head h3`), a heading of level 3.
pub fn pane_title(title: &str, cx: &App) -> AnyElement {
    let fonts = fonts(cx);
    theme::text(
        div()
            .id("pane-title")
            .role(Role::Heading)
            .aria_label(title.to_string())
            .aria_level(3),
        TextKind::SettingsPaneTitle,
        &fonts,
    )
    .child(title.to_string())
    .into_any_element()
}

/// The working dots (`.working-dots`), still (as the composer's held line).
pub fn working_dots() -> AnyElement {
    div()
        .flex()
        .gap(px(3.))
        .children((0..3).map(|_| div().size(px(4.)).rounded_full().bg(colour::ash())))
        .into_any_element()
}
