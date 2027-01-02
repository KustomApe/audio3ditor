use std::sync::Arc;

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Margin};

pub const BG: Color32 = Color32::from_rgb(0x17, 0x19, 0x1d);
pub const PANEL: Color32 = Color32::from_rgb(0x21, 0x24, 0x2a);
pub const LANE: Color32 = Color32::from_rgb(0x1d, 0x20, 0x25);
pub const LANE_ALT: Color32 = Color32::from_rgb(0x20, 0x23, 0x29);
pub const LANE_SELECTED: Color32 = Color32::from_rgb(0x26, 0x2b, 0x33);
pub const GRID_BAR: Color32 = Color32::from_rgb(0x3a, 0x3f, 0x48);
pub const GRID_BEAT: Color32 = Color32::from_rgb(0x2b, 0x2f, 0x36);
pub const GRID_SUB: Color32 = Color32::from_rgb(0x24, 0x27, 0x2d);
pub const TEXT: Color32 = Color32::from_rgb(0xdc, 0xdf, 0xe4);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x8b, 0x91, 0x9b);
pub const PLAYHEAD: Color32 = Color32::from_rgb(0xff, 0x5a, 0x4f);
pub const MARKER: Color32 = Color32::from_rgb(0x4c, 0xd4, 0xd0);
pub const LOOP: Color32 = Color32::from_rgb(0xf2, 0xc9, 0x4c);
pub const RECORD: Color32 = Color32::from_rgb(0xe5, 0x3e, 0x3e);
pub const ACCENT: Color32 = Color32::from_rgb(0x4f, 0x9d, 0xf7);
pub const MUTE: Color32 = Color32::from_rgb(0xf2, 0x9b, 0x38);
pub const SOLO: Color32 = Color32::from_rgb(0xf2, 0xd3, 0x38);
pub const METER_LOW: Color32 = Color32::from_rgb(0x4c, 0xd1, 0x7a);
pub const METER_MID: Color32 = Color32::from_rgb(0xf2, 0xc9, 0x4c);
pub const METER_HIGH: Color32 = Color32::from_rgb(0xef, 0x4b, 0x4b);
/// The keys of the piano roll and the words on them.
pub const KEY_WHITE: Color32 = Color32::from_gray(214);
pub const KEY_BLACK: Color32 = Color32::from_gray(30);
pub const KEY_LABEL: Color32 = Color32::from_gray(60);
/// Text a step softer than [`TEXT`], for every other row of a list.
pub const TEXT_SOFT: Color32 = Color32::from_gray(190);
/// The handles of EQ bands, in order.
pub const BANDS: [Color32; 8] = [
    Color32::from_rgb(0xef, 0x6b, 0x5b),
    MUTE,
    SOLO,
    METER_LOW,
    MARKER,
    ACCENT,
    Color32::from_rgb(0x9b, 0x7b, 0xf2),
    Color32::from_rgb(0xe0, 0x6f, 0xc8),
];

/// Text sizes, by role.
/// Tags and the smallest figures: a track's kind, key and pad names, band numbers.
pub const SIZE_TAG: f32 = 9.0;
/// Values and secondary lines drawn in lanes, graphs and knobs.
pub const SIZE_SMALL: f32 = 10.0;
/// Names drawn in lanes: clips, markers, takes, automation lanes, step rows.
pub const SIZE_LABEL: f32 = 11.0;
/// Track names and glyph buttons drawn in lanes.
pub const SIZE_NAME: f32 = 12.5;
/// Hints shown in an empty area.
pub const SIZE_NOTICE: f32 = 14.0;
/// The transport's buttons.
pub const SIZE_BUTTON: f32 = 16.0;
/// The position readout.
pub const SIZE_CLOCK: f32 = 17.0;

/// Corner rounding, by role.
/// Thin marks: notes, keys, folder bars.
pub const ROUND_MARK: u8 = 1;
/// Small pieces: steps, takes, markers, meters.
pub const ROUND_SMALL: u8 = 2;
/// Clips, graphs and drawn buttons.
pub const ROUND: u8 = 3;
/// Framed boxes: the position readout, mixer strips.
pub const ROUND_FRAME: u8 = 4;

/// Inner margins of the window's bars and panels.
pub const MARGIN_TOOLBAR: Margin = Margin::symmetric(10, 6);
pub const MARGIN_SLIM: Margin = Margin::symmetric(10, 3);
pub const MARGIN_PANEL: Margin = Margin::same(6);

/// A proportional font of `size`, one of the sizes above.
pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn track_color(rgb: [u8; 3]) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

/// The clip body: the track colour darkened.
pub fn clip_fill(rgb: [u8; 3], selected: bool) -> Color32 {
    let k = if selected { 0.55 } else { 0.38 };
    Color32::from_rgb(
        (rgb[0] as f32 * k) as u8,
        (rgb[1] as f32 * k) as u8,
        (rgb[2] as f32 * k) as u8,
    )
}

pub fn setup(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    // Japanese and other CJK file and track names, from the system's fonts.
    for (name, path) in [
        ("hiragino", "/System/Library/Fonts/ヒラギノ角ゴシック W4.ttc"),
        ("hiragino", "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc"),
        ("hiragino", "/System/Library/Fonts/Hiragino Sans GB.ttc"),
    ] {
        if fonts.font_data.contains_key(name) {
            break;
        }
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(name.into(), Arc::new(FontData::from_owned(bytes)));
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                fonts.families.entry(family).or_default().push(name.into());
            }
        }
    }
    // The ⇧, ⌥ and ⌫ of shortcuts, which the other fonts lack.
    if let Ok(bytes) = std::fs::read("/System/Library/Fonts/Apple Symbols.ttf") {
        fonts
            .font_data
            .insert("symbols".into(), Arc::new(FontData::from_owned(bytes)));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("symbols".into());
        }
    }
    ctx.set_fonts(fonts);

    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = PANEL;
    style.visuals.window_fill = PANEL;
    style.visuals.extreme_bg_color = BG;
    style.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.7);
    style.visuals.override_text_color = Some(TEXT);
    style.spacing.item_spacing = egui::vec2(6.0, 4.0);
    style.spacing.button_padding = egui::vec2(6.0, 2.0);
    ctx.set_style(style);
}
