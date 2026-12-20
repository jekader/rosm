//! The ROSM theme: a tuned dark default with a light alternative.
//!
//! The look is a modern desktop tool rather than a JOSM Swing clone: flat
//! panels, one blue accent, soft rounded corners and roomy spacing. Both themes
//! are installed into the egui context up front so the View menu can switch
//! between them without rebuilding styles.

use egui::style::Widgets;
use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, Style, TextStyle, Visuals};

use super::ThemeMode;

/// The one accent colour used for selection, focus and active controls.
pub const ACCENT: Color32 = Color32::from_rgb(91, 157, 255);
/// A dimmed accent for selected backgrounds.
pub const ACCENT_DIM: Color32 = Color32::from_rgb(46, 84, 145);

/// The body font size the shell's layout was designed at. Every UI metric in
/// the chrome is expressed at this size and multiplied by [`ui_scale`].
pub const DESIGN_BODY_SIZE: f32 = 14.5;
/// The smallest body font size Preferences accepts.
pub const MIN_BODY_SIZE: f32 = 9.0;
/// The largest body font size Preferences accepts.
pub const MAX_BODY_SIZE: f32 = 24.0;

/// The one scale factor for the whole UI chrome, derived from the body font
/// size: at the old 14.5 pt design baseline it is 1.0, at the 9 pt default it
/// is about 0.62. Apply it to every spacing, icon, dock, overlay and cursor
/// metric so all of them shrink and grow together.
pub fn ui_scale(body_size: f32) -> f32 {
    body_size.clamp(MIN_BODY_SIZE, MAX_BODY_SIZE) / DESIGN_BODY_SIZE
}

/// Scales a margin, rounding to whole points.
pub fn scaled_margin(body_size: f32, margin: Margin) -> Margin {
    let scale = ui_scale(body_size);
    Margin {
        left: (margin.left as f32 * scale).round() as i8,
        right: (margin.right as f32 * scale).round() as i8,
        top: (margin.top as f32 * scale).round() as i8,
        bottom: (margin.bottom as f32 * scale).round() as i8,
    }
}

/// The current frame's UI scale, stored by [`apply`]. Falls back to 1.0 when a
/// context has not had a style applied yet (headless tests, for example).
pub fn scale(ctx: &egui::Context) -> f32 {
    ctx.data(|data| data.get_temp::<f32>(egui::Id::unique("rosm_ui_scale")))
        .unwrap_or(1.0)
}

/// Menu bar background (dark theme).
const MENU_BG: Color32 = Color32::from_rgb(21, 24, 30);
/// Toolbar background (dark theme).
const TOOLBAR_BG: Color32 = Color32::from_rgb(28, 32, 39);
/// Status bar background (dark theme).
const STATUS_BG: Color32 = Color32::from_rgb(20, 23, 28);
/// Dock background (dark theme).
const DOCK_BG: Color32 = Color32::from_rgb(27, 31, 38);
/// Section background inside docks and over the map (dark theme).
const SECTION_BG: Color32 = Color32::from_rgb(33, 38, 46);

const LIGHT_MENU_BG: Color32 = Color32::from_rgb(255, 255, 255);
const LIGHT_TOOLBAR_BG: Color32 = Color32::from_rgb(247, 249, 252);
const LIGHT_STATUS_BG: Color32 = Color32::from_rgb(255, 255, 255);
const LIGHT_DOCK_BG: Color32 = Color32::from_rgb(243, 245, 249);

/// Section title background inside the dock (dark theme): clearly lighter
/// than the dock, so the eye can tell where one item ends and the next starts.
const DOCK_HEADER_BG: Color32 = Color32::from_rgb(52, 60, 73);
/// Border around a dock section (dark theme).
const DOCK_SECTION_BORDER: Color32 = Color32::from_rgb(64, 73, 88);
const LIGHT_DOCK_HEADER_BG: Color32 = Color32::from_rgb(224, 230, 240);
const LIGHT_DOCK_SECTION_BORDER: Color32 = Color32::from_rgb(190, 198, 211);

/// Chrome colours, picked by the active theme. The map itself stays dark, so
/// the canvas controls always use the dark section colour.
pub fn menu_bg(dark: bool) -> Color32 {
    if dark { MENU_BG } else { LIGHT_MENU_BG }
}
pub fn toolbar_bg(dark: bool) -> Color32 {
    if dark { TOOLBAR_BG } else { LIGHT_TOOLBAR_BG }
}
pub fn status_bg(dark: bool) -> Color32 {
    if dark { STATUS_BG } else { LIGHT_STATUS_BG }
}
pub fn dock_bg(dark: bool) -> Color32 {
    if dark { DOCK_BG } else { LIGHT_DOCK_BG }
}
pub fn section_bg(dark: bool) -> Color32 {
    if dark { SECTION_BG } else { Color32::WHITE }
}
/// The dock section title's background: a step away from both the dock and
/// the section body so a title never blends into the item below it.
pub fn dock_header_bg(dark: bool) -> Color32 {
    if dark {
        DOCK_HEADER_BG
    } else {
        LIGHT_DOCK_HEADER_BG
    }
}
/// The outline around one dock section (header plus body).
pub fn dock_section_border(dark: bool) -> Color32 {
    if dark {
        DOCK_SECTION_BORDER
    } else {
        LIGHT_DOCK_SECTION_BORDER
    }
}

const PANEL_BG: Color32 = Color32::from_rgb(27, 31, 38);
const WINDOW_BG: Color32 = Color32::from_rgb(35, 40, 49);
const EXTREME_BG: Color32 = Color32::from_rgb(17, 19, 24);
const FAINT_BG: Color32 = Color32::from_rgb(33, 37, 44);
const BORDER: Color32 = Color32::from_rgb(52, 58, 69);
const TEXT: Color32 = Color32::from_rgb(228, 232, 240);
const WIDGET_BG: Color32 = Color32::from_rgb(43, 49, 59);
const WIDGET_HOVER: Color32 = Color32::from_rgb(56, 64, 77);
const WIDGET_ACTIVE: Color32 = Color32::from_rgb(58, 95, 160);

/// The effective `pixels_per_point` for this frame: the user's interface
/// scale times the monitor's native scale factor.
///
/// Keeping the two factors apart means a 2x display stays 2x (the old code
/// set `pixels_per_point` to the preference alone and flattened it to 1x),
/// while the preference still zooms the whole UI on top of the display scale.
pub fn pixels_per_point(interface_scale: f32, native_scale: Option<f32>) -> f32 {
    interface_scale.clamp(0.7, 2.0) * native_scale.unwrap_or(1.0)
}

/// Installs both styles and switches the context to `mode`.
pub fn apply(ctx: &egui::Context, mode: ThemeMode, font_size: f32) {
    install_script_fonts(ctx);
    ctx.set_theme(mode.preference());
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("rosm_ui_scale"), ui_scale(font_size)));
    ctx.set_style_of(egui::Theme::Dark, style_scaled(dark_visuals(), font_size));
    ctx.set_style_of(egui::Theme::Light, style_scaled(light_visuals(), font_size));
}

/// Adds the bundled Hebrew, Arabic and CJK faces as fallbacks after egui's own
/// fonts. Ubuntu-Light covers none of those scripts, so without this every
/// Hebrew, Arabic or Chinese/Japanese/Korean label is a tofu box.
///
/// The Noto files are under the SIL Open Font License (`fonts/OFL.txt`); the
/// default instance is regular weight. Noto Sans CJK SC is a pan-CJK face: one
/// file covers the Simplified, Traditional and Japanese glyph sets plus Hangul.
/// Installed once per context: `set_fonts` rebuilds the whole atlas, so calling
/// it every frame would be wasteful.
pub fn install_script_fonts(ctx: &egui::Context) {
    let installed = egui::Id::unique("rosm_script_fonts_installed");
    if ctx.data(|data| data.get_temp::<bool>(installed).unwrap_or(false)) {
        return;
    }
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "noto_hebrew".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../fonts/NotoSansHebrew.ttf"
        ))),
    );
    fonts.font_data.insert(
        "noto_arabic".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../fonts/NotoSansArabic.ttf"
        ))),
    );
    fonts.font_data.insert(
        "noto_cjk".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../fonts/NotoSansCJKsc-Regular.otf"
        ))),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        if let Some(list) = fonts.families.get_mut(&family) {
            list.push("noto_hebrew".to_owned());
            list.push("noto_arabic".to_owned());
            list.push("noto_cjk".to_owned());
        }
    }
    ctx.set_fonts(fonts);
    ctx.data_mut(|data| data.insert_temp(installed, true));
}

/// Shared spacing and typography around a given [`Visuals`], at the current
/// design baseline.
#[cfg(test)]
pub fn style(visuals: Visuals) -> Style {
    style_scaled(visuals, DESIGN_BODY_SIZE)
}

/// Like [`style`] with the body font size the Preferences set. One scale from
/// [`ui_scale`] drives the typography and every egui spacing metric, so the
/// widgets shrink and grow with the text instead of leaving large padding
/// around tiny labels.
pub fn style_scaled(visuals: Visuals, body_size: f32) -> Style {
    let body_size = body_size.clamp(MIN_BODY_SIZE, MAX_BODY_SIZE);
    let scale = ui_scale(body_size);
    let mut style = Style::default();
    style.visuals = visuals;
    // egui defaults this debug option to `cfg!(debug_assertions)`, so every
    // debug build painted orange "Unaligned" lines along dock and window
    // edges that landed on fractional coordinates. Those are a diagnostic
    // for egui's own development, not something ROSM users should ever see:
    // keep the option off in every build profile. egui itself only compiles
    // `Style::debug` into debug builds, so a release build has nothing to
    // turn off.
    #[cfg(debug_assertions)]
    {
        style.debug.show_unaligned = false;
    }
    style.spacing.item_spacing = egui::vec2(8.0, 6.0) * scale;
    style.spacing.button_padding = egui::vec2(8.0, 3.0) * scale;
    style.spacing.menu_margin = scaled_margin(body_size, Margin::symmetric(8, 5));
    style.spacing.window_margin = scaled_margin(body_size, Margin::same(8));
    style.spacing.indent = 14.0 * scale;
    style.spacing.interact_size = egui::vec2(40.0, 24.0) * scale;
    style.spacing.slider_width = 120.0 * scale;
    style.spacing.scroll.bar_width *= scale;
    style.spacing.scroll.handle_min_length *= scale;
    style.spacing.scroll.bar_inner_margin *= scale;
    style.spacing.scroll.bar_outer_margin *= scale;
    style.spacing.scroll.floating_width *= scale;
    style.spacing.scroll.floating_allocated_width *= scale;
    style.spacing.scroll.content_margin =
        scaled_margin(body_size, style.spacing.scroll.content_margin);
    style.animation_time = 0.12;
    style.text_styles = [
        (
            TextStyle::Heading,
            FontId::new(19.0 * scale, FontFamily::Proportional),
        ),
        (
            TextStyle::Body,
            FontId::new(body_size, FontFamily::Proportional),
        ),
        (
            TextStyle::Button,
            FontId::new(13.5 * scale, FontFamily::Proportional),
        ),
        (
            TextStyle::Small,
            FontId::new(11.5 * scale, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(13.0 * scale, FontFamily::Monospace),
        ),
    ]
    .into();
    style
}

pub fn dark_visuals() -> Visuals {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = PANEL_BG;
    visuals.window_fill = WINDOW_BG;
    visuals.extreme_bg_color = EXTREME_BG;
    visuals.faint_bg_color = FAINT_BG;
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = ACCENT_DIM;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);

    visuals.widgets.noninteractive.bg_fill = PANEL_BG;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);

    visuals.widgets.inactive.weak_bg_fill = WIDGET_BG;
    visuals.widgets.inactive.bg_fill = WIDGET_BG;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);

    visuals.widgets.hovered.weak_bg_fill = WIDGET_HOVER;
    visuals.widgets.hovered.bg_fill = WIDGET_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);

    visuals.widgets.active.weak_bg_fill = WIDGET_ACTIVE;
    visuals.widgets.active.bg_fill = WIDGET_ACTIVE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);

    visuals.widgets.open.weak_bg_fill = WIDGET_HOVER;
    visuals.widgets.open.bg_fill = WIDGET_HOVER;
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, TEXT);

    round_widgets(&mut visuals.widgets, 6);
    visuals
}

pub fn light_visuals() -> Visuals {
    let mut visuals = Visuals::light();
    visuals.panel_fill = Color32::from_rgb(243, 245, 249);
    visuals.window_fill = Color32::WHITE;
    visuals.extreme_bg_color = Color32::WHITE;
    visuals.faint_bg_color = Color32::from_rgb(234, 238, 245);
    visuals.window_stroke = Stroke::new(1.0, Color32::from_rgb(198, 205, 216));
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);

    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(27, 32, 40));
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(228, 233, 241);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(228, 233, 241);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(27, 32, 40));
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(211, 219, 232);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(211, 219, 232);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(187, 210, 245);
    visuals.widgets.active.bg_fill = Color32::from_rgb(187, 210, 245);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);

    round_widgets(&mut visuals.widgets, 6);
    visuals
}

fn round_widgets(widgets: &mut Widgets, radius: u8) {
    let corner = CornerRadius::same(radius);
    for widget in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        widget.corner_radius = corner;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_is_the_default_look_and_light_is_its_inverse() {
        assert!(dark_visuals().dark_mode);
        assert!(!light_visuals().dark_mode);
        assert_eq!(dark_visuals().selection.bg_fill, ACCENT_DIM);
        assert_eq!(light_visuals().selection.bg_fill, ACCENT);
    }

    #[test]
    fn style_is_tuned_for_a_desktop_tool() {
        let style = style(dark_visuals());
        assert!(style.spacing.item_spacing.y >= 4.0);
        assert!(style.spacing.button_padding.x >= 4.0);
        assert_eq!(
            style
                .text_styles
                .get(&TextStyle::Body)
                .map(|font| font.size),
            Some(14.5)
        );
        assert_eq!(
            style.visuals.widgets.inactive.corner_radius,
            CornerRadius::same(6)
        );
    }

    #[test]
    fn system_preference_follows_the_desktop_theme() {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.system_theme = Some(egui::Theme::Light);
        let mut output = ctx.run_ui(input, |ui| {
            apply(ui.ctx(), ThemeMode::System, 14.5);
        });
        output.textures_delta.clear();
        assert_eq!(ctx.theme(), egui::Theme::Light);

        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.system_theme = Some(egui::Theme::Light);
        let mut output = ctx.run_ui(input, |ui| {
            apply(ui.ctx(), ThemeMode::Dark, 14.5);
        });
        output.textures_delta.clear();
        assert_eq!(ctx.theme(), egui::Theme::Dark, "an explicit choice wins");
    }

    #[test]
    fn the_interface_scale_multiplies_the_monitor_scale() {
        let close = |actual: f32, expected: f32| {
            assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
        };
        // A 2x monitor at the default preference stays 2x.
        close(pixels_per_point(1.0, Some(2.0)), 2.0);
        // A fractional Wayland scale passes through unchanged.
        close(pixels_per_point(1.0, Some(1.25)), 1.25);
        // The preference zooms on top of the monitor scale.
        close(pixels_per_point(1.5, Some(2.0)), 3.0);
        // Without a reported native scale the preference is the whole factor.
        close(pixels_per_point(1.25, None), 1.25);
        // The preference is clamped, the monitor scale is not.
        close(pixels_per_point(9.0, Some(1.5)), 3.0);
        close(pixels_per_point(0.1, Some(1.5)), 1.05);
    }

    #[test]
    fn one_scale_drives_typography_spacing_and_widget_metrics() {
        assert!((ui_scale(DESIGN_BODY_SIZE) - 1.0).abs() < 1e-6);
        let factor = ui_scale(9.0);
        assert!((factor - 9.0 / DESIGN_BODY_SIZE).abs() < 1e-6);
        // Out-of-range sizes clamp to the Preferences bounds.
        assert_eq!(ui_scale(2.0), ui_scale(MIN_BODY_SIZE));
        assert_eq!(ui_scale(99.0), ui_scale(MAX_BODY_SIZE));

        let base = style_scaled(dark_visuals(), DESIGN_BODY_SIZE);
        let small = style_scaled(dark_visuals(), 9.0);
        let close =
            |a: f32, b: f32| assert!((a - b * factor).abs() < 1e-5, "{a} != {b} * {factor}");
        close(small.spacing.item_spacing.x, base.spacing.item_spacing.x);
        close(small.spacing.item_spacing.y, base.spacing.item_spacing.y);
        close(
            small.spacing.button_padding.x,
            base.spacing.button_padding.x,
        );
        close(small.spacing.interact_size.x, base.spacing.interact_size.x);
        close(small.spacing.interact_size.y, base.spacing.interact_size.y);
        close(small.spacing.slider_width, base.spacing.slider_width);
        close(small.spacing.indent, base.spacing.indent);
        close(
            small.spacing.scroll.bar_width,
            base.spacing.scroll.bar_width,
        );
        // Margins are whole points, so the scaled value is rounded.
        assert!(
            (f32::from(small.spacing.menu_margin.left)
                - f32::from(base.spacing.menu_margin.left) * factor)
                .abs()
                <= 0.5
        );
        let body = small.text_styles.get(&TextStyle::Body).unwrap().size;
        let heading = small.text_styles.get(&TextStyle::Heading).unwrap().size;
        let base_heading = base.text_styles.get(&TextStyle::Heading).unwrap().size;
        assert_eq!(body, 9.0);
        close(heading, base_heading);
    }

    #[test]
    fn the_body_font_size_scales_the_whole_typography() {
        let style = style_scaled(dark_visuals(), 20.0);
        assert_eq!(
            style
                .text_styles
                .get(&TextStyle::Body)
                .map(|font| font.size),
            Some(20.0)
        );
        let heading = style
            .text_styles
            .get(&TextStyle::Heading)
            .map(|font| font.size)
            .unwrap();
        assert!(heading > 19.0);
        let clamped = style_scaled(dark_visuals(), 2.0);
        assert_eq!(
            clamped
                .text_styles
                .get(&TextStyle::Body)
                .map(|font| font.size),
            Some(9.0)
        );
    }

    // egui only exposes the option when debug assertions are on; a release
    // build compiles the whole overlay out, so there is nothing to check.
    #[cfg(debug_assertions)]
    #[test]
    fn the_unaligned_debug_overlay_is_never_enabled() {
        // egui turns this on in debug builds; ROSM must not paint the orange
        // "Unaligned" diagnostic lines in any profile.
        for visuals in [dark_visuals(), light_visuals()] {
            let style = style_scaled(visuals, 14.5);
            assert!(!style.debug.show_unaligned);
        }
    }

    #[test]
    fn chrome_colours_follow_the_theme() {
        for (dark, light) in [
            (menu_bg(true), menu_bg(false)),
            (toolbar_bg(true), toolbar_bg(false)),
            (status_bg(true), status_bg(false)),
            (dock_bg(true), dock_bg(false)),
            (section_bg(true), section_bg(false)),
            (dock_header_bg(true), dock_header_bg(false)),
            (dock_section_border(true), dock_section_border(false)),
        ] {
            assert_ne!(dark, light);
        }
        assert!(menu_bg(false).r() > 200, "light chrome should be light");
        assert!(menu_bg(true).r() < 60, "dark chrome should be dark");
        // A dock title must stand apart from the dock and from its own body.
        for dark in [true, false] {
            assert_ne!(dock_header_bg(dark), dock_bg(dark));
            assert_ne!(dock_header_bg(dark), section_bg(dark));
        }
    }
}
