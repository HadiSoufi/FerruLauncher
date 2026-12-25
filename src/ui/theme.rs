//! Fonts, glyphs and colours.

use crate::{
    config::{Appearance, Backdrop},
    window::{BrightnessBehind, brightness},
};
use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, style::{ScrollFadeStyle, ScrollStyle}};
use std::sync::Arc;

/// Segoe Fluent Icons / Segoe MDL2 Assets code points.
pub mod glyph {
    pub const SEARCH: &str = "\u{E721}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const PIN: &str = "\u{E718}";
    pub const UNPIN: &str = "\u{E77A}";
    pub const BACK: &str = "\u{E72B}";
    pub const FOLDER: &str = "\u{E8B7}";
    pub const DOCUMENT: &str = "\u{E8A5}";
    pub const APP: &str = "\u{E71D}";
    pub const COPY: &str = "\u{E8C8}";
    pub const ADMIN: &str = "\u{EA18}";
    pub const OPEN: &str = "\u{E8A7}";
    pub const LEFT: &str = "\u{E76B}";
    pub const RIGHT: &str = "\u{E76C}";
    pub const DELETE: &str = "\u{E74D}";
    pub const WARNING: &str = "\u{E7BA}";
    pub const COLOUR: &str = "\u{E790}";
    pub const CHAT: &str = "\u{E8F2}";
    pub const SEND: &str = "\u{E724}";
    pub const SORT: &str = "\u{E8CB}";
    pub const CHECK: &str = "\u{E73E}";
}

const ICON_FAMILY: &str = "icons";
const SEMIBOLD_FAMILY: &str = "semibold";

fn read_windows_font(file: &str) -> Option<Vec<u8>> {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    std::fs::read(format!("{windir}\\Fonts\\{file}")).ok()
}

/// Uses Segoe UI for text and Segoe Fluent Icons for glyphs, when Windows has them.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut add = |name: &str, files: &[&str]| {
        let bytes = files.iter().find_map(|file| read_windows_font(file))?;
        fonts.font_data.insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
        Some(name.to_owned())
    };
    let regular = add("segoe", &["segoeui.ttf"]);
    let semibold = add("segoe-semibold", &["seguisb.ttf"]);
    let icons = add("fluent-icons", &["SegoeIcons.ttf", "segmdl2.ttf"]);

    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    if let Some(regular) = regular {
        proportional.insert(0, regular);
    }
    let fallbacks = proportional.clone();
    for (family, first) in [(SEMIBOLD_FAMILY, semibold), (ICON_FAMILY, icons)] {
        let fonts_in_order = first.into_iter().chain(fallbacks.iter().cloned()).collect();
        fonts.families.insert(FontFamily::Name(family.into()), fonts_in_order);
    }
    ctx.set_fonts(fonts);
}

pub fn text(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD_FAMILY.into()))
}

pub fn icon(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(ICON_FAMILY.into()))
}

/// Colours read from Windows' personalisation settings.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct WindowsColours {
    /// Apps are set to dark mode.
    pub dark_mode: bool,
    /// The accent colour in the shade Windows uses for controls in this mode: lighter
    /// on dark backgrounds, darker on light ones.
    pub accent: [u8; 3],
}

impl WindowsColours {
    /// None when WinRT's UISettings cannot be created.
    pub fn read() -> Option<Self> {
        use windows::UI::ViewManagement::{UIColorType, UISettings};
        let settings = UISettings::new().ok()?;
        // Black in dark mode, white in light mode.
        let background = settings.GetColorValue(UIColorType::Background).ok()?;
        let dark_mode = u32::from(background.R) + u32::from(background.G) + u32::from(background.B) < 384;
        let shade = if dark_mode { UIColorType::AccentLight2 } else { UIColorType::AccentDark1 };
        let accent = settings.GetColorValue(shade).ok()?;
        Some(Self { dark_mode, accent: [accent.R, accent.G, accent.B] })
    }
}

/// Tints used when matching Windows: its own dark and light window backgrounds.
const DARK_MODE_TINT: [u8; 3] = [32, 32, 32];
const LIGHT_MODE_TINT: [u8; 3] = [243, 243, 243];

/// Colours derived from the appearance settings.
#[derive(Clone, Copy, PartialEq)]
pub struct Palette {
    /// Light text on a dark tint, rather than dark text on a light one.
    pub dark: bool,
    /// Fill of the capsule and the panel, on top of the glass.
    pub tint: Color32,
    pub accent: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub text_faint: Color32,
    /// Raised surfaces inside the panel: settings cards, controls.
    pub surface: Color32,
    pub surface_hover: Color32,
    pub selection: Color32,
    /// Edge of the capsule, the panel and the settings cards.
    pub hairline: Color32,
    pub warning: Color32,
}

impl Palette {
    /// Text drawn on the accent colour: dark on a light accent, white on a dark one.
    pub fn on_accent(&self) -> Color32 {
        if brightness([self.accent.r(), self.accent.g(), self.accent.b()]) > 150.0 {
            Color32::from_rgb(20, 20, 22)
        } else {
            Color32::WHITE
        }
    }

    /// The outline of every glass shape: two points at 0.6 strength, because egui blends edges in sRGB.
    pub fn outline(&self, colour: Color32) -> egui::Stroke {
        egui::Stroke::new(2.0, colour.gamma_multiply(0.6))
    }

    /// `windows` is used when the appearance matches Windows. The tint is opaque without glass,
    /// and more opaque than configured when the screen `behind` would make text hard to read.
    pub fn new(appearance: &Appearance, windows: Option<WindowsColours>, has_glass: bool, behind: Option<BrightnessBehind>) -> Self {
        let matched = if appearance.match_windows { windows } else { None };
        let (tint, accent, dark) = match matched {
            Some(w) => (if w.dark_mode { DARK_MODE_TINT } else { LIGHT_MODE_TINT }, w.accent, w.dark_mode),
            None => (appearance.tint, appearance.accent, brightness(appearance.tint) < 128.0),
        };
        let opacity = if appearance.backdrop == Backdrop::Solid || !has_glass {
            1.0
        } else {
            let readable = behind.map_or(0.0, |behind| opacity_for_readable_text(dark, tint, behind));
            appearance.tint_opacity.max(readable).clamp(0.0, 1.0)
        };
        let [r, g, b] = tint;
        let [ar, ag, ab] = accent;
        let tint = Color32::from_rgba_unmultiplied(r, g, b, (opacity * 255.0) as u8);
        let accent = Color32::from_rgb(ar, ag, ab);
        if dark {
            Self {
                dark,
                tint,
                accent,
                text: Color32::from_rgb(242, 244, 248),
                text_muted: Color32::from_rgba_unmultiplied(235, 238, 245, 150),
                text_faint: Color32::from_rgba_unmultiplied(235, 238, 245, 90),
                surface: Color32::from_rgba_unmultiplied(255, 255, 255, 16),
                surface_hover: Color32::from_rgba_unmultiplied(255, 255, 255, 26),
                selection: Color32::from_rgba_unmultiplied(255, 255, 255, 22),
                hairline: Color32::from_rgba_unmultiplied(255, 255, 255, 28),
                warning: Color32::from_rgb(255, 196, 92),
            }
        } else {
            Self {
                dark,
                tint,
                accent,
                text: Color32::from_rgb(26, 26, 28),
                text_muted: Color32::from_rgba_unmultiplied(0, 0, 0, 155),
                text_faint: Color32::from_rgba_unmultiplied(0, 0, 0, 100),
                surface: Color32::from_rgba_unmultiplied(255, 255, 255, 120),
                surface_hover: Color32::from_rgba_unmultiplied(0, 0, 0, 14),
                selection: Color32::from_rgba_unmultiplied(0, 0, 0, 16),
                hairline: Color32::from_rgba_unmultiplied(0, 0, 0, 30),
                warning: Color32::from_rgb(157, 93, 0),
            }
        }
    }
}

/// A thin pill, as wide as the accent bar of a highlighted row, which widens over a faint
/// track under the pointer. `widgets::scroll_area` places it.
fn scroll_bar() -> ScrollStyle {
    ScrollStyle {
        bar_width: 8.0,
        floating_width: 3.0,
        handle_min_length: 36.0,
        active_background_opacity: 0.0,
        interact_background_opacity: 1.0,
        dormant_handle_opacity: 0.35,
        active_handle_opacity: 0.5,
        interact_handle_opacity: 0.7,
        // It paints the background's colour over the ends of the contents. The backgrounds here
        // are see-through, so it would lighten the contents instead of hiding them.
        fade: ScrollFadeStyle { strength: 0.0, ..Default::default() },
        ..ScrollStyle::floating()
    }
}

/// egui's widget style, adjusted to sit on glass.
pub fn apply_style(ctx: &egui::Context, palette: &Palette) {
    let (preference, theme, base) = if palette.dark {
        (egui::ThemePreference::Dark, egui::Theme::Dark, egui::Visuals::dark())
    } else {
        (egui::ThemePreference::Light, egui::Theme::Light, egui::Visuals::light())
    };
    ctx.set_theme(preference);
    ctx.style_mut_of(theme, |style| {
        style.visuals = base;
        let v = &mut style.visuals;
        v.panel_fill = Color32::TRANSPARENT;
        v.window_fill = if palette.dark {
            Color32::from_rgba_unmultiplied(36, 36, 40, 250)
        } else {
            Color32::from_rgba_unmultiplied(249, 249, 249, 252)
        };
        v.window_stroke = egui::Stroke::new(1.0, palette.hairline);
        v.extreme_bg_color = palette.surface;
        v.selection.bg_fill = palette.accent.gamma_multiply(0.45);
        v.selection.stroke = egui::Stroke::new(1.0, palette.accent);
        v.hyperlink_color = palette.accent;
        v.override_text_color = Some(palette.text);
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = egui::CornerRadius::same(8);
        }
        v.widgets.inactive.weak_bg_fill = palette.surface;
        v.widgets.inactive.bg_fill = palette.surface;
        v.widgets.hovered.weak_bg_fill = palette.surface_hover;
        v.widgets.hovered.bg_fill = palette.surface_hover;
        v.widgets.active.weak_bg_fill = palette.accent.gamma_multiply(0.5);
        v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, palette.hairline);
        v.menu_corner_radius = egui::CornerRadius::same(10);
        v.window_corner_radius = egui::CornerRadius::same(10);
        style.spacing.scroll = scroll_bar();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        style.text_styles.insert(egui::TextStyle::Body, text(14.0));
        style.text_styles.insert(egui::TextStyle::Button, text(14.0));
        style.text_styles.insert(egui::TextStyle::Small, text(12.0));
        style.text_styles.insert(egui::TextStyle::Heading, semibold(20.0));
    });
}

/// How bright the tinted glass may get, as a grey level, before muted text on it falls
/// below about 3:1 contrast: at most this in dark mode, at least this in light mode.
const DARK_GLASS_BRIGHTEST: f32 = 90.0;
const LIGHT_GLASS_DARKEST: f32 = 140.0;

/// The least tint opacity that keeps the glass within those limits over the
/// brightest part of the screen behind it (dark mode) or the darkest (light mode).
/// The glass shows `tint × opacity + behind × (1 − opacity)`.
fn opacity_for_readable_text(dark: bool, tint: [u8; 3], behind: BrightnessBehind) -> f32 {
    let tint = brightness(tint);
    let (behind, past_limit) = if dark {
        (behind.brightest, behind.brightest - DARK_GLASS_BRIGHTEST)
    } else {
        (behind.darkest, LIGHT_GLASS_DARKEST - behind.darkest)
    };
    if past_limit <= 0.0 {
        return 0.0;
    }
    let distance_from_tint = (behind - tint).abs();
    if distance_from_tint < 1.0 {
        return 1.0;
    }
    (past_limit / distance_from_tint).clamp(0.0, 1.0)
}
