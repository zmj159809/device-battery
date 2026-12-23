//! Visual skin presets, WCAG-verified palettes, and canvas painters for the battery popup.

use core_model::{ChargeState, DeviceKind, PopupLayout, PopupSkin};
use cpui::{
    Color, ColorStop, Font, GradientShape, LineCap, Painter, Path, Rect, StrokeStyle,
};
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};

/// Canonical skin catalog: `(variant, display label, short descriptor)`.
pub const SKIN_OPTIONS: [(PopupSkin, &str, &str); 5] = [
    (PopupSkin::Classic, "经典", "简约 macOS"),
    (PopupSkin::Gauge, "仪表盘", "刻度表盘"),
    (PopupSkin::Matrix, "点阵", "LED 格点"),
    (PopupSkin::Telemetry, "遥测", "HUD 角标"),
    (PopupSkin::Soft, "柔和", "渐变柔光"),
];

/// Color and geometry tokens for a single `(PopupSkin, dark)` theme pair.
#[derive(Debug, Clone, Copy)]
pub struct SkinPalette {
    pub panel_bg: Color,
    pub panel_border: Color,
    pub card_bg: Color,
    pub card_bg_end: Color,
    pub card_border: Color,
    pub track: Color,
    pub fg: Color,
    pub muted_fg: Color,
    pub accent: Color,
    pub good: Color,
    pub good_end: Color,
    pub mid: Color,
    pub mid_end: Color,
    pub low: Color,
    pub low_end: Color,
    pub charging: Color,
    pub charging_end: Color,
    pub asleep: Color,
    pub chrome: Color,
    pub radius: f32,
}

/// Returns the high-contrast palette for `skin` in light or dark mode.
pub const fn skin_palette(skin: PopupSkin, dark: bool) -> SkinPalette {
    match (skin, dark) {
        (PopupSkin::Classic, false) => SkinPalette {
            panel_bg: Color::hex(0xFFFFFF),
            panel_border: Color::hex(0xD1D1D6),
            card_bg: Color::hex(0xFFFFFF),
            card_bg_end: Color::hex(0xFFFFFF),
            card_border: Color::hex(0xD1D1D6),
            track: Color::hex(0xD1D1D6),
            fg: Color::hex(0x1D1D1F),
            muted_fg: Color::hex(0x515158),
            accent: Color::hex(0x0068D6),
            good: Color::hex(0x22C55E),
            good_end: Color::hex(0x22C55E),
            mid: Color::hex(0xF59E0B),
            mid_end: Color::hex(0xF59E0B),
            low: Color::hex(0xEF4444),
            low_end: Color::hex(0xEF4444),
            charging: Color::hex(0x22C55E),
            charging_end: Color::hex(0x22C55E),
            asleep: Color::hex(0x94A3B8),
            chrome: Color::hex(0xD1D1D6),
            radius: 10.0,
        },
        (PopupSkin::Classic, true) => SkinPalette {
            panel_bg: Color::hex(0x2C2C2E),
            panel_border: Color::hex(0x3D3D40),
            card_bg: Color::hex(0x2C2C2E),
            card_bg_end: Color::hex(0x2C2C2E),
            card_border: Color::hex(0x3D3D40),
            track: Color::hex(0x3D3D40),
            fg: Color::hex(0xF5F5F7),
            muted_fg: Color::hex(0xB0B0B8),
            accent: Color::hex(0x0969DA),
            good: Color::hex(0x22C55E),
            good_end: Color::hex(0x22C55E),
            mid: Color::hex(0xF59E0B),
            mid_end: Color::hex(0xF59E0B),
            low: Color::hex(0xEF4444),
            low_end: Color::hex(0xEF4444),
            charging: Color::hex(0x22C55E),
            charging_end: Color::hex(0x22C55E),
            asleep: Color::hex(0x94A3B8),
            chrome: Color::hex(0x3D3D40),
            radius: 10.0,
        },
        (PopupSkin::Gauge, false) => SkinPalette {
            panel_bg: Color::hex(0xF3F6FA),
            panel_border: Color::hex(0xC6D2E1),
            card_bg: Color::hex(0xFFFFFF),
            card_bg_end: Color::hex(0xFFFFFF),
            card_border: Color::hex(0xCBD5E1),
            track: Color::hex(0xDCE4EE),
            fg: Color::hex(0x0F172A),
            muted_fg: Color::hex(0x475569),
            accent: Color::hex(0x0F5FA8),
            good: Color::hex(0x0F5FA8),
            good_end: Color::hex(0x2589BD),
            mid: Color::hex(0xD97706),
            mid_end: Color::hex(0xF59E0B),
            low: Color::hex(0xDC2626),
            low_end: Color::hex(0xEF4444),
            charging: Color::hex(0x0D9488),
            charging_end: Color::hex(0x14B8A6),
            asleep: Color::hex(0x94A3B8),
            chrome: Color::hex(0x0F5FA8),
            radius: 8.0,
        },
        (PopupSkin::Gauge, true) => SkinPalette {
            panel_bg: Color::hex(0x181C24),
            panel_border: Color::hex(0x2E3849),
            card_bg: Color::hex(0x222834),
            card_bg_end: Color::hex(0x222834),
            card_border: Color::hex(0x334054),
            track: Color::hex(0x364257),
            fg: Color::hex(0xF1F5F9),
            muted_fg: Color::hex(0xA3B1C6),
            accent: Color::hex(0x58A6FF),
            good: Color::hex(0x3B82F6),
            good_end: Color::hex(0x58A6FF),
            mid: Color::hex(0xF59E0B),
            mid_end: Color::hex(0xFBBF24),
            low: Color::hex(0xEF4444),
            low_end: Color::hex(0xF87171),
            charging: Color::hex(0x2DD4BF),
            charging_end: Color::hex(0x5EEAD4),
            asleep: Color::hex(0x64748B),
            chrome: Color::hex(0x58A6FF),
            radius: 8.0,
        },
        (PopupSkin::Matrix, false) => SkinPalette {
            panel_bg: Color::hex(0xF4F4F2),
            panel_border: Color::hex(0xD2D2CC),
            card_bg: Color::hex(0xFFFFFF),
            card_bg_end: Color::hex(0xFFFFFF),
            card_border: Color::hex(0xD4D4CE),
            track: Color::hex(0xE0E0DA),
            fg: Color::hex(0x111113),
            muted_fg: Color::hex(0x525256),
            accent: Color::hex(0xD71920),
            good: Color::hex(0x18181B),
            good_end: Color::hex(0x18181B),
            mid: Color::hex(0x52525B),
            mid_end: Color::hex(0x52525B),
            low: Color::hex(0xD71920),
            low_end: Color::hex(0xD71920),
            charging: Color::hex(0x16A34A),
            charging_end: Color::hex(0x16A34A),
            asleep: Color::hex(0xA1A1AA),
            chrome: Color::hex(0xA1A1AA),
            radius: 6.0,
        },
        (PopupSkin::Matrix, true) => SkinPalette {
            panel_bg: Color::hex(0x0E0E0F),
            panel_border: Color::hex(0x2B2B2F),
            card_bg: Color::hex(0x171719),
            card_bg_end: Color::hex(0x171719),
            card_border: Color::hex(0x2E2E34),
            track: Color::hex(0x303036),
            fg: Color::hex(0xF4F4F5),
            muted_fg: Color::hex(0xA1A1AA),
            accent: Color::hex(0xFF3B30),
            good: Color::hex(0xF4F4F5),
            good_end: Color::hex(0xF4F4F5),
            mid: Color::hex(0xA1A1AA),
            mid_end: Color::hex(0xA1A1AA),
            low: Color::hex(0xFF3B30),
            low_end: Color::hex(0xFF3B30),
            charging: Color::hex(0x22C55E),
            charging_end: Color::hex(0x22C55E),
            asleep: Color::hex(0x52525B),
            chrome: Color::hex(0x63636B),
            radius: 6.0,
        },
        (PopupSkin::Telemetry, false) => SkinPalette {
            panel_bg: Color::hex(0xEEF3F8),
            panel_border: Color::hex(0xC2D2E3),
            card_bg: Color::hex(0xF8FBFF),
            card_bg_end: Color::hex(0xEDF4FC),
            card_border: Color::hex(0xB8CEE3),
            track: Color::hex(0xD2E0EE),
            fg: Color::hex(0x0F172A),
            muted_fg: Color::hex(0x42546D),
            accent: Color::hex(0x0077B6),
            good: Color::hex(0x0077B6),
            good_end: Color::hex(0x6D28D9),
            mid: Color::hex(0xD97706),
            mid_end: Color::hex(0xEA580C),
            low: Color::hex(0xDC2626),
            low_end: Color::hex(0xE11D48),
            charging: Color::hex(0x059669),
            charging_end: Color::hex(0x0891B2),
            asleep: Color::hex(0x94A3B8),
            chrome: Color::hex(0x0077B6),
            radius: 6.0,
        },
        (PopupSkin::Telemetry, true) => SkinPalette {
            panel_bg: Color::hex(0x0D1420),
            panel_border: Color::hex(0x1F324B),
            card_bg: Color::hex(0x141D2E),
            card_bg_end: Color::hex(0x0F1726),
            card_border: Color::hex(0x253D5E),
            track: Color::hex(0x22354F),
            fg: Color::hex(0xE2EEFC),
            muted_fg: Color::hex(0x92AAC9),
            accent: Color::hex(0x22D3EE),
            good: Color::hex(0x22D3EE),
            good_end: Color::hex(0x818CF8),
            mid: Color::hex(0xFBBF24),
            mid_end: Color::hex(0xF97316),
            low: Color::hex(0xFB7185),
            low_end: Color::hex(0xEF4444),
            charging: Color::hex(0x34D399),
            charging_end: Color::hex(0x22D3EE),
            asleep: Color::hex(0x64748B),
            chrome: Color::hex(0x22D3EE),
            radius: 6.0,
        },
        (PopupSkin::Soft, false) => SkinPalette {
            panel_bg: Color::hex(0xF6F2EC),
            panel_border: Color::hex(0xE2D9CE),
            card_bg: Color::hex(0xFFFFFF),
            card_bg_end: Color::hex(0xF1F5F9),
            card_border: Color::hex(0xE5DDD3),
            track: Color::hex(0xE7E2DC),
            fg: Color::hex(0x2B2420),
            muted_fg: Color::hex(0x61564F),
            accent: Color::hex(0x2A9D8F),
            good: Color::hex(0x2A9D8F),
            good_end: Color::hex(0x68C3A3),
            mid: Color::hex(0xF4A261),
            mid_end: Color::hex(0xE9C46A),
            low: Color::hex(0xE76F51),
            low_end: Color::hex(0xF28482),
            charging: Color::hex(0x2A9D8F),
            charging_end: Color::hex(0x7FD1AE),
            asleep: Color::hex(0xB5ACA4),
            chrome: Color::hex(0xFFFFFF),
            radius: 12.0,
        },
        (PopupSkin::Soft, true) => SkinPalette {
            panel_bg: Color::hex(0x1D1A21),
            panel_border: Color::hex(0x36303E),
            card_bg: Color::hex(0x2A2530),
            card_bg_end: Color::hex(0x221E28),
            card_border: Color::hex(0x3B3445),
            track: Color::hex(0x3F3749),
            fg: Color::hex(0xF5EFF7),
            muted_fg: Color::hex(0xB8AEC2),
            accent: Color::hex(0x68D3B8),
            good: Color::hex(0x4FBBA6),
            good_end: Color::hex(0x8BE0C5),
            mid: Color::hex(0xF4A261),
            mid_end: Color::hex(0xF7C97E),
            low: Color::hex(0xF08080),
            low_end: Color::hex(0xF4978E),
            charging: Color::hex(0x5CC8BE),
            charging_end: Color::hex(0x9BE5CE),
            asleep: Color::hex(0x7A7185),
            chrome: Color::hex(0xFFFFFF),
            radius: 12.0,
        },
    }
}

/// Returns `(start, end)` gradient colors representing the current battery state.
pub fn battery_gradient(
    palette: &SkinPalette,
    percent: Option<u8>,
    charge: ChargeState,
    asleep: bool,
    low_threshold: u8,
) -> (Color, Color) {
    if asleep {
        return (palette.asleep, palette.asleep);
    }
    if matches!(charge, ChargeState::Charging | ChargeState::Full) {
        return (palette.charging, palette.charging_end);
    }
    match percent {
        Some(p) if p <= low_threshold => (palette.low, palette.low_end),
        Some(p) if p >= 50 => (palette.good, palette.good_end),
        Some(_) => (palette.mid, palette.mid_end),
        None => (palette.accent.alpha(0.45), palette.accent.alpha(0.45)),
    }
}

/// Applies a tiny 1-bit alpha delta when `!settled` so Win32 `SWP_ASYNCWINDOWPOS` +
/// `UpdateLayeredWindow` always receives one post-show commit.
pub fn settle_color(color: Color, settled: bool) -> Color {
    if settled {
        color
    } else if color.a > 0.5 {
        color.alpha(color.a - 0.01)
    } else {
        color.alpha(color.a + 0.01)
    }
}

/// Paints a card's rounded background, 1px border, and skin-specific decorative chrome.
pub fn paint_card_chrome(p: &mut Painter<'_>, rect: Rect, skin: PopupSkin, palette: &SkinPalette) {
    if rect.w <= 1.0 || rect.h <= 1.0 {
        return;
    }
    let radius = palette.radius.min(rect.w.min(rect.h) * 0.5);

    match skin {
        PopupSkin::Soft | PopupSkin::Telemetry => {
            let stops = [
                ColorStop::new(palette.card_bg, 0.0),
                ColorStop::new(palette.card_bg_end, 1.0),
            ];
            p.fill_gradient(rect, radius, GradientShape::Linear(135.0), &stops);
        }
        _ => {
            p.rounded(rect, radius, palette.card_bg);
        }
    }

    // Crisp 1px border inset by half a pixel to avoid edge clipping.
    let border_rect = Rect::new(
        rect.x + 0.5,
        rect.y + 0.5,
        (rect.w - 1.0).max(0.0),
        (rect.h - 1.0).max(0.0),
    );
    let mut border_path = Path::new();
    border_path.rounded_rect(border_rect, (radius - 0.5).max(0.0));
    p.stroke_path(&border_path, StrokeStyle::new(1.0), palette.card_border);

    // Subtle decorative chrome per skin.
    let is_dark_card = (0.2126 * palette.card_bg.r + 0.7152 * palette.card_bg.g + 0.0722 * palette.card_bg.b) < 0.35;
    match skin {
        PopupSkin::Classic => {}
        PopupSkin::Gauge => {
            let inset = radius.max(8.0);
            if rect.w > inset * 2.0 + 4.0 {
                p.line(
                    (rect.x + inset, rect.y + 1.5),
                    (rect.right() - inset, rect.y + 1.5),
                    1.0,
                    palette.chrome.alpha(if is_dark_card { 0.28 } else { 0.32 }),
                );
            }
        }
        PopupSkin::Matrix => {
            let dot_c = palette.chrome.alpha(0.34);
            let step = 5.0;
            // Subtle 2x2 dot accents in top-right and bottom-left corners.
            for gx in 0..2 {
                for gy in 0..2 {
                    let tx = rect.right() - 8.5 - gx as f32 * step;
                    let ty = rect.y + 7.5 + gy as f32 * step;
                    p.rounded(Rect::new(tx - 1.0, ty - 1.0, 2.0, 2.0), 1.0, dot_c);

                    let bx = rect.x + 8.5 + gx as f32 * step;
                    let by = rect.bottom() - 7.5 - gy as f32 * step;
                    p.rounded(Rect::new(bx - 1.0, by - 1.0, 2.0, 2.0), 1.0, dot_c);
                }
            }
        }
        PopupSkin::Telemetry => {
            let bracket_color = palette.chrome.alpha(0.75);
            draw_corner_brackets(
                p,
                Rect::new(rect.x + 0.75, rect.y + 0.75, rect.w - 1.5, rect.h - 1.5),
                8.0,
                1.5,
                bracket_color,
            );
        }
        PopupSkin::Soft => {
            let inset = radius.max(10.0);
            if rect.w > inset * 2.0 + 6.0 {
                p.line(
                    (rect.x + inset, rect.y + 1.5),
                    (rect.right() - inset, rect.y + 1.5),
                    1.2,
                    palette.chrome.alpha(if is_dark_card { 0.12 } else { 0.42 }),
                );
            }
        }
    }
}

/// Paints the ring-mode battery indicator for `skin` with an inner device-type glyph.
///
/// For non-`Classic` skins, the percentage readout is rendered below the glyph inside the ring.
#[allow(clippy::too_many_arguments)]
pub fn paint_ring_indicator(
    p: &mut Painter<'_>,
    skin: PopupSkin,
    palette: &SkinPalette,
    kind: DeviceKind,
    percent: Option<u8>,
    charge: ChargeState,
    asleep: bool,
    low_threshold: u8,
    settled: bool,
) {
    let (w, h) = p.size();
    let min_dim = w.min(h);
    if min_dim < 12.0 {
        return;
    }
    let center = (w * 0.5, h * 0.5);
    let track = settle_color(palette.track, settled);
    let (c_start, c_end) = battery_gradient(palette, percent, charge, asleep, low_threshold);
    let frac = percent.map(|v| f32::from(v.min(100)) / 100.0).unwrap_or(0.0);
    let pct_text = percent.map(|v| format!("{v}%")).unwrap_or_else(|| "--".into());

    match skin {
        PopupSkin::Classic => {
            let radius = min_dim * 0.5 - 7.0;
            p.circle(center, radius, 6.0, track);
            if frac > 0.0 {
                let start = -FRAC_PI_2;
                let end = start + TAU * frac.min(0.999);
                let mut arc = Path::new();
                arc.arc(center, radius, start, end);
                p.stroke_path(&arc, StrokeStyle::new(6.0).cap(LineCap::Round), c_start);
            }
            if min_dim >= 32.0 {
                paint_device_glyph(p, kind, center, min_dim * 0.36, palette.fg.alpha(0.84));
            }
        }
        PopupSkin::Gauge => {
            let stroke = (min_dim * 0.072).clamp(3.0, 6.2);
            let outer_r = min_dim * 0.5 - 2.0;
            let tick_inner = outer_r - (min_dim * 0.065).clamp(2.5, 5.5);
            let radius = tick_inner - stroke * 0.85 - 2.0;
            let start = 3.0 * FRAC_PI_4; // 135 deg
            let sweep = 1.5 * PI; // 270 deg

            // 13 radial dial ticks (major at 0/25/50/75/100%).
            for i in 0..=12 {
                let t = i as f32 / 12.0;
                let ang = start + sweep * t;
                let is_major = i % 3 == 0;
                let r_in = if is_major {
                    tick_inner - 1.2
                } else {
                    tick_inner + (outer_r - tick_inner) * 0.35
                };
                let (sin_a, cos_a) = ang.sin_cos();
                let from = (center.0 + cos_a * r_in, center.1 + sin_a * r_in);
                let to = (center.0 + cos_a * outer_r, center.1 + sin_a * outer_r);
                let tick_color = if is_major {
                    palette.muted_fg.alpha(0.75)
                } else {
                    palette.muted_fg.alpha(0.35)
                };
                p.line(from, to, if is_major { 1.6 } else { 1.0 }, tick_color);
            }

            // Open dial track.
            let mut track_arc = Path::new();
            track_arc.arc(center, radius, start, start + sweep);
            p.stroke_path(
                &track_arc,
                StrokeStyle::new(stroke).cap(LineCap::Round),
                track,
            );

            // Progress arc + crisp endpoint cap dot.
            if frac > 0.0 {
                stroke_gradient_arc(p, center, radius, start, sweep * frac, stroke, c_start, c_end);
                let tip_ang = start + sweep * frac;
                let tip = (
                    center.0 + tip_ang.cos() * radius,
                    center.1 + tip_ang.sin() * radius,
                );
                let dot_r = stroke * 0.56;
                p.rounded(
                    Rect::new(tip.0 - dot_r, tip.1 - dot_r, dot_r * 2.0, dot_r * 2.0),
                    dot_r,
                    palette.card_bg,
                );
                let inner_r = dot_r * 0.58;
                p.rounded(
                    Rect::new(tip.0 - inner_r, tip.1 - inner_r, inner_r * 2.0, inner_r * 2.0),
                    inner_r,
                    c_end,
                );
            }

            if min_dim >= 56.0 {
                paint_device_glyph(
                    p,
                    kind,
                    (center.0, center.1 - min_dim * 0.14),
                    min_dim * 0.19,
                    palette.muted_fg.alpha(0.92),
                );
                let font = Font::ui(min_dim * 0.19).bold().tabular_nums();
                draw_centered_text(p, center, min_dim * 0.13, font, &pct_text, palette.fg);
            } else if min_dim >= 32.0 {
                paint_device_glyph(p, kind, center, min_dim * 0.32, palette.muted_fg.alpha(0.92));
            }
        }
        PopupSkin::Matrix => {
            let dot_count = if min_dim >= 56.0 { 24 } else { 16 };
            let lit_count = if frac > 0.0 {
                (frac * dot_count as f32).round().clamp(1.0, dot_count as f32) as usize
            } else {
                0
            };
            let dot_r = (min_dim * 0.036).clamp(1.5, 3.2);
            let ring_r = min_dim * 0.5 - dot_r - 3.5;

            for i in 0..dot_count {
                let ang = -FRAC_PI_2 + TAU * (i as f32 / dot_count as f32);
                let dx = center.0 + ang.cos() * ring_r;
                let dy = center.1 + ang.sin() * ring_r;
                let color = if i < lit_count { c_start } else { track };
                p.rounded(
                    Rect::new(dx - dot_r, dy - dot_r, dot_r * 2.0, dot_r * 2.0),
                    dot_r,
                    color,
                );
            }

            if min_dim >= 56.0 {
                paint_device_glyph(
                    p,
                    kind,
                    (center.0, center.1 - min_dim * 0.145),
                    min_dim * 0.19,
                    palette.muted_fg.alpha(0.92),
                );
                let font = Font::mono(min_dim * 0.18).bold().tabular_nums();
                draw_centered_text(p, center, min_dim * 0.13, font, &pct_text, palette.fg);
            } else if min_dim >= 32.0 {
                paint_device_glyph(p, kind, center, min_dim * 0.32, palette.muted_fg.alpha(0.92));
            }
        }
        PopupSkin::Telemetry => {
            let bracket_len = (min_dim * 0.16).clamp(5.0, 12.0);
            let bracket_col = palette.chrome.alpha(0.75);
            draw_corner_brackets(
                p,
                Rect::new(1.5, 1.5, w - 3.0, h - 3.0),
                bracket_len,
                1.5,
                bracket_col,
            );

            let outer_r = min_dim * 0.5 - 6.0;
            p.circle(center, outer_r, 1.0, palette.chrome.alpha(0.28));
            // 4 cardinal ticks.
            for i in 0..4 {
                let ang = i as f32 * FRAC_PI_2;
                let (s, c) = ang.sin_cos();
                p.line(
                    (center.0 + c * (outer_r - 2.5), center.1 + s * (outer_r - 2.5)),
                    (center.0 + c * (outer_r + 2.5), center.1 + s * (outer_r + 2.5)),
                    1.2,
                    palette.chrome.alpha(0.78),
                );
            }

            let stroke = (min_dim * 0.064).clamp(2.5, 5.4);
            let radius = outer_r - stroke - 3.0;
            p.circle(center, radius, stroke, track);
            if frac > 0.0 {
                stroke_gradient_arc(
                    p,
                    center,
                    radius,
                    -FRAC_PI_2,
                    TAU * frac.min(0.999),
                    stroke,
                    c_start,
                    c_end,
                );
            }

            if min_dim >= 56.0 {
                paint_device_glyph(
                    p,
                    kind,
                    (center.0, center.1 - min_dim * 0.145),
                    min_dim * 0.18,
                    palette.chrome.alpha(0.88),
                );
                let font = Font::mono(min_dim * 0.175).bold().tabular_nums();
                draw_centered_text(p, center, min_dim * 0.13, font, &pct_text, palette.fg);
            } else if min_dim >= 32.0 {
                paint_device_glyph(p, kind, center, min_dim * 0.30, palette.chrome.alpha(0.88));
            }
        }
        PopupSkin::Soft => {
            let stroke = (min_dim * 0.095).clamp(4.0, 8.0);
            let radius = min_dim * 0.5 - stroke * 0.5 - 5.0;

            // Soft tinted circular halo behind the ring.
            let halo_r = radius + stroke * 0.45;
            p.rounded(
                Rect::new(
                    center.0 - halo_r,
                    center.1 - halo_r,
                    halo_r * 2.0,
                    halo_r * 2.0,
                ),
                halo_r,
                c_start.alpha(0.11),
            );

            p.circle(center, radius, stroke, track);
            if frac > 0.0 {
                let sweep = TAU * frac.min(0.999);
                stroke_gradient_arc(p, center, radius, -FRAC_PI_2, sweep, stroke, c_start, c_end);

                // Glossy endpoint cap dot.
                let tip_ang = -FRAC_PI_2 + sweep;
                let tip = (
                    center.0 + tip_ang.cos() * radius,
                    center.1 + tip_ang.sin() * radius,
                );
                let dot_r = stroke * 0.36;
                p.rounded(
                    Rect::new(tip.0 - dot_r, tip.1 - dot_r, dot_r * 2.0, dot_r * 2.0),
                    dot_r,
                    Color::hex(0xFFFFFF).alpha(0.92),
                );
            }

            if min_dim >= 56.0 {
                paint_device_glyph(
                    p,
                    kind,
                    (center.0, center.1 - min_dim * 0.145),
                    min_dim * 0.19,
                    palette.muted_fg.alpha(0.92),
                );
                let font = Font::ui(min_dim * 0.19).bold().tabular_nums();
                draw_centered_text(p, center, min_dim * 0.13, font, &pct_text, palette.fg);
            } else if min_dim >= 32.0 {
                paint_device_glyph(p, kind, center, min_dim * 0.32, palette.muted_fg.alpha(0.92));
            }
        }
    }
}

/// Draws a crisp vector silhouette thumbnail representing `kind` inside a `size x size` box.
fn paint_device_glyph(
    p: &mut Painter<'_>,
    kind: DeviceKind,
    center: (f32, f32),
    size: f32,
    color: Color,
) {
    if size < 8.0 {
        return;
    }
    let (cx, cy) = center;
    let sw = (size * 0.085).clamp(1.1, 2.0);
    let style = StrokeStyle::new(sw).cap(LineCap::Round);

    match kind {
        DeviceKind::Mouse => {
            let bw = size * 0.60;
            let bh = size * 0.88;
            let bx = cx - bw * 0.5;
            let by = cy - bh * 0.5;
            let mut body = Path::new();
            body.rounded_rect(Rect::new(bx, by, bw, bh), bw * 0.5);
            p.stroke_path(&body, style, color);
            // Center button split line + scroll wheel pill.
            p.line((cx, by + sw * 0.4), (cx, by + bh * 0.36), sw * 0.75, color);
            let ww = (size * 0.11).max(1.4);
            let wh = (size * 0.19).max(2.2);
            p.rounded(
                Rect::new(cx - ww * 0.5, by + bh * 0.21, ww, wh),
                ww * 0.5,
                color,
            );
        }
        DeviceKind::Keyboard => {
            let bw = size * 0.96;
            let bh = size * 0.60;
            let bx = cx - bw * 0.5;
            let by = cy - bh * 0.5;
            let mut body = Path::new();
            body.rounded_rect(Rect::new(bx, by, bw, bh), size * 0.11);
            p.stroke_path(&body, style, color);
            // Two rows of compact keycaps.
            let kw = (size * 0.12).max(1.4);
            let kh = (size * 0.095).max(1.2);
            let pad_x = bw * 0.14;
            let span_w = bw - pad_x * 2.0 - kw;
            for row in 0..2 {
                let ky = by + bh * (0.24 + row as f32 * 0.24);
                for col in 0..4 {
                    let kx = bx + pad_x + span_w * (col as f32 / 3.0);
                    p.rounded(Rect::new(kx, ky, kw, kh), kh * 0.35, color);
                }
            }
            // Spacebar along bottom row.
            let sp_w = bw * 0.50;
            let sp_y = by + bh * 0.73;
            p.rounded(Rect::new(cx - sp_w * 0.5, sp_y, sp_w, kh), kh * 0.4, color);
        }
        DeviceKind::Headset => {
            let arc_r = size * 0.36;
            let arc_cy = cy + size * 0.02;
            let mut headband = Path::new();
            headband.arc((cx, arc_cy), arc_r, PI, TAU);
            p.stroke_path(&headband, StrokeStyle::new(sw * 1.1).cap(LineCap::Round), color);
            // Left and right ear cups.
            let cw = (size * 0.20).max(2.0);
            let ch = (size * 0.38).max(3.6);
            let cup_y = arc_cy - ch * 0.08;
            p.rounded(Rect::new(cx - arc_r - cw * 0.35, cup_y, cw, ch), cw * 0.45, color);
            p.rounded(Rect::new(cx + arc_r - cw * 0.65, cup_y, cw, ch), cw * 0.45, color);
        }
        DeviceKind::Gamepad => {
            let bw = size * 0.94;
            let bh = size * 0.54;
            let bx = cx - bw * 0.5;
            let by = cy - bh * 0.5;
            let mut body = Path::new();
            body.rounded_rect(Rect::new(bx, by, bw, bh), bh * 0.46);
            p.stroke_path(&body, style, color);
            // Left D-pad cross.
            let dx = bx + bw * 0.28;
            let arm = size * 0.11;
            let dsw = (sw * 0.85).max(1.1);
            p.line((dx - arm, cy), (dx + arm, cy), dsw, color);
            p.line((dx, cy - arm), (dx, cy + arm), dsw, color);
            // Right diagonal face buttons.
            let rx = bx + bw * 0.72;
            let br = (size * 0.06).max(1.0);
            let off = size * 0.085;
            p.rounded(
                Rect::new(rx - off - br, cy + off * 0.45 - br, br * 2.0, br * 2.0),
                br,
                color,
            );
            p.rounded(
                Rect::new(rx + off - br, cy - off * 0.45 - br, br * 2.0, br * 2.0),
                br,
                color,
            );
        }
        DeviceKind::Other => {
            let side = size * 0.56;
            let x0 = cx - side * 0.5;
            let y0 = cy - side * 0.5;
            let mut chip = Path::new();
            chip.rounded_rect(Rect::new(x0, y0, side, side), size * 0.12);
            p.stroke_path(&chip, style, color);
            // Short pins along all four sides + center dot.
            let pin = size * 0.12;
            let off = side * 0.22;
            let psw = (sw * 0.8).max(1.0);
            for s in [-off, off] {
                p.line((cx + s, y0), (cx + s, y0 - pin), psw, color);
                p.line((cx + s, y0 + side), (cx + s, y0 + side + pin), psw, color);
                p.line((x0, cy + s), (x0 - pin, cy + s), psw, color);
                p.line((x0 + side, cy + s), (x0 + side + pin, cy + s), psw, color);
            }
            let dr = (size * 0.08).max(1.2);
            p.rounded(Rect::new(cx - dr, cy - dr, dr * 2.0, dr * 2.0), dr, color);
        }
    }
}

/// Paints the horizontal bar-mode battery indicator for `skin`.
#[allow(clippy::too_many_arguments)]
pub fn paint_bar_indicator(
    p: &mut Painter<'_>,
    skin: PopupSkin,
    palette: &SkinPalette,
    percent: Option<u8>,
    charge: ChargeState,
    asleep: bool,
    low_threshold: u8,
    settled: bool,
) {
    let (w, h) = p.size();
    if w < 12.0 || h < 4.0 {
        return;
    }
    let track = settle_color(palette.track, settled);
    let (c_start, c_end) = battery_gradient(palette, percent, charge, asleep, low_threshold);
    let frac = percent.map(|v| f32::from(v.min(100)) / 100.0).unwrap_or(0.0);

    match skin {
        PopupSkin::Classic => {
            p.rounded(Rect::new(0.0, 0.0, w, h), h * 0.5, track);
            if frac > 0.0 {
                let fill_w = (w * frac).max(h);
                p.rounded(Rect::new(0.0, 0.0, fill_w, h), h * 0.5, c_start);
            }
        }
        PopupSkin::Gauge => {
            let bar_h = (h * 0.56).clamp(5.0, 10.0);
            let bar_rect = Rect::new(0.0, 0.0, w, bar_h);
            p.rounded(bar_rect, 3.0, track);
            if frac > 0.0 {
                let fill_w = (w * frac).clamp(4.0, w);
                let fill_rect = Rect::new(0.0, 0.0, fill_w, bar_h);
                let stops = [ColorStop::new(c_start, 0.0), ColorStop::new(c_end, 1.0)];
                p.fill_gradient(fill_rect, 3.0, GradientShape::Linear(90.0), &stops);
                // Crisp vertical endpoint notch.
                let nx = fill_w.clamp(1.0, w - 1.0);
                p.line((nx, 0.0), (nx, bar_h + 2.0), 1.8, palette.fg);
            }
            // Ruler ticks at 0/25/50/75/100%.
            let tick_y0 = bar_h + 1.5;
            let tick_y1 = h.min(bar_h + 5.5);
            for i in 0..=4 {
                let tx = (w * (i as f32 / 4.0)).clamp(0.75, w - 0.75);
                let is_end = i == 0 || i == 4;
                p.line(
                    (tx, tick_y0),
                    (tx, tick_y1),
                    if is_end { 1.3 } else { 1.0 },
                    palette.muted_fg.alpha(if is_end { 0.75 } else { 0.45 }),
                );
            }
        }
        PopupSkin::Matrix => {
            let cells = 16usize;
            let gap = if w >= 120.0 { 3.0 } else { 2.0 };
            let cell_w = ((w - gap * (cells - 1) as f32) / cells as f32).max(2.0);
            let lit = if frac > 0.0 {
                (frac * cells as f32).round().clamp(1.0, cells as f32) as usize
            } else {
                0
            };
            let cell_r = (cell_w.min(h) * 0.28).max(1.0);
            for i in 0..cells {
                let x = i as f32 * (cell_w + gap);
                let color = if i < lit { c_start } else { track };
                p.rounded(Rect::new(x, 0.0, cell_w, h), cell_r, color);
            }
        }
        PopupSkin::Telemetry => {
            let bracket_col = palette.chrome.alpha(0.8);
            // Thin left/right end-bracket ticks.
            p.line((0.75, 0.0), (0.75, h), 1.5, bracket_col);
            p.line((0.75, 0.75), (4.0, 0.75), 1.2, bracket_col);
            p.line((0.75, h - 0.75), (4.0, h - 0.75), 1.2, bracket_col);
            p.line((w - 0.75, 0.0), (w - 0.75, h), 1.5, bracket_col);
            p.line((w - 0.75, 0.75), (w - 4.0, 0.75), 1.2, bracket_col);
            p.line((w - 0.75, h - 0.75), (w - 4.0, h - 0.75), 1.2, bracket_col);

            let pad_x = 5.0;
            let inner_w = (w - pad_x * 2.0).max(4.0);
            let inner_h = (h - 4.0).max(4.0);
            let cells = 12usize;
            let gap = if inner_w >= 120.0 { 3.0 } else { 2.0 };
            let cell_w = ((inner_w - gap * (cells - 1) as f32) / cells as f32).max(2.0);
            let lit = if frac > 0.0 {
                (frac * cells as f32).round().clamp(1.0, cells as f32) as usize
            } else {
                0
            };

            // Faint underglow track strip.
            p.rounded(
                Rect::new(pad_x, h - 2.5, inner_w, 1.5),
                0.75,
                palette.chrome.alpha(0.18),
            );
            for i in 0..cells {
                let x = pad_x + i as f32 * (cell_w + gap);
                let color = if i < lit {
                    let t = if cells > 1 {
                        i as f32 / (cells - 1) as f32
                    } else {
                        0.0
                    };
                    c_start.mix(c_end, t)
                } else {
                    track
                };
                p.rounded(Rect::new(x, 2.0, cell_w, inner_h), 1.5, color);
            }
        }
        PopupSkin::Soft => {
            let r = h * 0.5;
            p.rounded(Rect::new(0.0, 0.0, w, h), r, track);
            if frac > 0.0 {
                let fill_w = (w * frac).max(h).min(w);
                let stops = [ColorStop::new(c_start, 0.0), ColorStop::new(c_end, 1.0)];
                p.fill_gradient(
                    Rect::new(0.0, 0.0, fill_w, h),
                    r,
                    GradientShape::Linear(90.0),
                    &stops,
                );
                // Translucent top highlight strip.
                let sheen_w = (fill_w - r).max(0.0);
                if sheen_w > 4.0 {
                    p.rounded(
                        Rect::new(r * 0.5, h * 0.16, sheen_w, (h * 0.24).max(1.5)),
                        h * 0.12,
                        Color::hex(0xFFFFFF).alpha(0.32),
                    );
                }
            }
        }
    }
}

/// Renders a miniature (~84x44 logical px) skin preview card at 78% for the Settings picker.
pub fn paint_skin_preview(
    p: &mut Painter<'_>,
    skin: PopupSkin,
    dark: bool,
    layout: PopupLayout,
) {
    let (w, h) = p.size();
    if w < 24.0 || h < 18.0 {
        return;
    }
    let palette = skin_palette(skin, dark);
    let panel_rect = Rect::new(0.5, 0.5, w - 1.0, h - 1.0);
    let panel_r = palette.radius.min(8.0);
    p.rounded(panel_rect, panel_r, palette.panel_bg);

    let mut panel_border = Path::new();
    panel_border.rounded_rect(panel_rect, panel_r);
    p.stroke_path(&panel_border, StrokeStyle::new(1.0), palette.panel_border);

    let pad = 4.0;
    let card_rect = Rect::new(pad, pad, w - pad * 2.0, h - pad * 2.0);
    paint_card_chrome(p, card_rect, skin, &palette);

    let (c_start, c_end) = battery_gradient(&palette, Some(78), ChargeState::Discharging, false, 20);
    let frac = 0.78_f32;

    match layout {
        PopupLayout::Ring => {
            let cy = card_rect.y + card_rect.h * 0.5;
            let cx = card_rect.x + card_rect.w * 0.30;
            let r = (card_rect.h * 0.33).clamp(6.0, 12.0);
            match skin {
                PopupSkin::Classic => {
                    p.circle((cx, cy), r, 2.6, palette.track);
                    let mut arc = Path::new();
                    arc.arc((cx, cy), r, -FRAC_PI_2, -FRAC_PI_2 + TAU * frac);
                    p.stroke_path(&arc, StrokeStyle::new(2.6).cap(LineCap::Round), c_start);
                }
                PopupSkin::Gauge => {
                    let start = 3.0 * FRAC_PI_4;
                    let sweep = 1.5 * PI;
                    let mut tr = Path::new();
                    tr.arc((cx, cy), r, start, start + sweep);
                    p.stroke_path(&tr, StrokeStyle::new(2.6).cap(LineCap::Round), palette.track);
                    stroke_gradient_arc(p, (cx, cy), r, start, sweep * frac, 2.6, c_start, c_end);
                }
                PopupSkin::Matrix => {
                    let dots = 12usize;
                    let lit = 9usize;
                    let dr = 1.5;
                    for i in 0..dots {
                        let ang = -FRAC_PI_2 + TAU * (i as f32 / dots as f32);
                        let dx = cx + ang.cos() * r;
                        let dy = cy + ang.sin() * r;
                        let col = if i < lit { c_start } else { palette.track };
                        p.rounded(Rect::new(dx - dr, dy - dr, dr * 2.0, dr * 2.0), dr, col);
                    }
                }
                PopupSkin::Telemetry => {
                    draw_corner_brackets(
                        p,
                        Rect::new(cx - r - 3.5, cy - r - 3.5, (r + 3.5) * 2.0, (r + 3.5) * 2.0),
                        4.5,
                        1.0,
                        palette.chrome.alpha(0.75),
                    );
                    p.circle((cx, cy), r, 2.4, palette.track);
                    stroke_gradient_arc(
                        p,
                        (cx, cy),
                        r,
                        -FRAC_PI_2,
                        TAU * frac,
                        2.4,
                        c_start,
                        c_end,
                    );
                }
                PopupSkin::Soft => {
                    let hr = r + 2.5;
                    p.rounded(
                        Rect::new(cx - hr, cy - hr, hr * 2.0, hr * 2.0),
                        hr,
                        c_start.alpha(0.14),
                    );
                    p.circle((cx, cy), r, 3.2, palette.track);
                    stroke_gradient_arc(
                        p,
                        (cx, cy),
                        r,
                        -FRAC_PI_2,
                        TAU * frac,
                        3.2,
                        c_start,
                        c_end,
                    );
                }
            }

            // Placeholder text lines representing percentage + device label.
            let tx = card_rect.x + card_rect.w * 0.54;
            let tw = (card_rect.right() - tx - 7.0).max(10.0);
            p.rounded(Rect::new(tx, cy - 6.0, tw * 0.72, 4.5), 2.0, palette.fg);
            p.rounded(
                Rect::new(tx, cy + 2.0, tw, 3.2),
                1.6,
                palette.muted_fg.alpha(0.65),
            );
        }
        PopupLayout::Bar => {
            let lx = card_rect.x + 8.0;
            let lw = (card_rect.w - 16.0).max(12.0);
            let label_y = card_rect.y + 8.5;
            p.rounded(Rect::new(lx, label_y, lw * 0.42, 4.0), 2.0, palette.fg);
            p.rounded(
                Rect::new(lx + lw * 0.76, label_y, lw * 0.24, 4.0),
                2.0,
                palette.muted_fg.alpha(0.75),
            );

            let bar_y = card_rect.y + card_rect.h * 0.56;
            let bar_h = 7.0;
            match skin {
                PopupSkin::Classic => {
                    p.rounded(Rect::new(lx, bar_y, lw, bar_h), 3.5, palette.track);
                    p.rounded(Rect::new(lx, bar_y, lw * frac, bar_h), 3.5, c_start);
                }
                PopupSkin::Gauge => {
                    p.rounded(Rect::new(lx, bar_y, lw, 5.0), 2.0, palette.track);
                    let stops = [ColorStop::new(c_start, 0.0), ColorStop::new(c_end, 1.0)];
                    p.fill_gradient(
                        Rect::new(lx, bar_y, lw * frac, 5.0),
                        2.0,
                        GradientShape::Linear(90.0),
                        &stops,
                    );
                    for i in 0..=4 {
                        let tx = lx + lw * (i as f32 / 4.0);
                        p.line(
                            (tx, bar_y + 6.0),
                            (tx, bar_y + 8.5),
                            0.9,
                            palette.muted_fg.alpha(0.55),
                        );
                    }
                }
                PopupSkin::Matrix => {
                    let cells = 8usize;
                    let gap = 2.0;
                    let cw = ((lw - gap * (cells - 1) as f32) / cells as f32).max(2.0);
                    for i in 0..cells {
                        let col = if i < 6 { c_start } else { palette.track };
                        p.rounded(
                            Rect::new(lx + i as f32 * (cw + gap), bar_y, cw, bar_h),
                            1.5,
                            col,
                        );
                    }
                }
                PopupSkin::Telemetry => {
                    let cells = 6usize;
                    let gap = 2.0;
                    let cw = ((lw - gap * (cells - 1) as f32) / cells as f32).max(2.0);
                    for i in 0..cells {
                        let col = if i < 5 {
                            c_start.mix(c_end, i as f32 / (cells - 1) as f32)
                        } else {
                            palette.track
                        };
                        p.rounded(
                            Rect::new(lx + i as f32 * (cw + gap), bar_y, cw, bar_h - 1.0),
                            1.0,
                            col,
                        );
                    }
                }
                PopupSkin::Soft => {
                    p.rounded(Rect::new(lx, bar_y, lw, bar_h), 3.5, palette.track);
                    let stops = [ColorStop::new(c_start, 0.0), ColorStop::new(c_end, 1.0)];
                    p.fill_gradient(
                        Rect::new(lx, bar_y, lw * frac, bar_h),
                        3.5,
                        GradientShape::Linear(90.0),
                        &stops,
                    );
                }
            }
        }
    }
}

fn draw_centered_text(
    p: &mut Painter<'_>,
    center: (f32, f32),
    y_offset: f32,
    font: Font,
    text: &str,
    color: Color,
) {
    let tw = p.measure(font, text);
    p.text(
        font,
        (center.0 - tw * 0.5, center.1 - font.size * 0.58 + y_offset),
        text,
        color,
    );
}

fn draw_corner_brackets(p: &mut Painter<'_>, rect: Rect, len: f32, thickness: f32, color: Color) {
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.right();
    let y1 = rect.bottom();
    let l = len.min(rect.w * 0.4).min(rect.h * 0.4);
    // Top-left
    p.line((x0, y0), (x0 + l, y0), thickness, color);
    p.line((x0, y0), (x0, y0 + l), thickness, color);
    // Top-right
    p.line((x1, y0), (x1 - l, y0), thickness, color);
    p.line((x1, y0), (x1, y0 + l), thickness, color);
    // Bottom-left
    p.line((x0, y1), (x0 + l, y1), thickness, color);
    p.line((x0, y1), (x0, y1 - l), thickness, color);
    // Bottom-right
    p.line((x1, y1), (x1 - l, y1), thickness, color);
    p.line((x1, y1), (x1, y1 - l), thickness, color);
}

#[allow(clippy::too_many_arguments)]
fn stroke_gradient_arc(
    p: &mut Painter<'_>,
    center: (f32, f32),
    radius: f32,
    start: f32,
    sweep: f32,
    width: f32,
    c_start: Color,
    c_end: Color,
) {
    let style = StrokeStyle::new(width).cap(LineCap::Round);
    if c_start == c_end || sweep < 0.15 {
        let mut arc = Path::new();
        arc.arc(center, radius, start, start + sweep);
        p.stroke_path(&arc, style, c_start);
        return;
    }
    let segments = 8usize;
    let seg_sweep = sweep / segments as f32;
    for i in 0..segments {
        let t = if segments > 1 {
            i as f32 / (segments - 1) as f32
        } else {
            0.0
        };
        let a0 = start + i as f32 * seg_sweep;
        let a1 = a0 + seg_sweep;
        let mut arc = Path::new();
        arc.arc(center, radius, a0, a1);
        p.stroke_path(&arc, style, c_start.mix(c_end, t));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel_lum(c: Color) -> f32 {
        fn chan(v: f32) -> f32 {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * chan(c.r) + 0.7152 * chan(c.g) + 0.0722 * chan(c.b)
    }

    fn contrast(a: Color, b: Color) -> f32 {
        let (l1, l2) = if rel_lum(a) >= rel_lum(b) {
            (rel_lum(a), rel_lum(b))
        } else {
            (rel_lum(b), rel_lum(a))
        };
        (l1 + 0.05) / (l2 + 0.05)
    }

    #[test]
    fn all_skins_meet_wcag_aa_contrast() {
        for skin in PopupSkin::ALL {
            for dark in [false, true] {
                let p = skin_palette(skin, dark);
                assert!(
                    contrast(p.fg, p.card_bg) >= 4.5,
                    "{skin:?} dark={dark} fg/card_bg={:.2}",
                    contrast(p.fg, p.card_bg)
                );
                assert!(
                    contrast(p.muted_fg, p.card_bg) >= 4.5,
                    "{skin:?} dark={dark} muted_fg/card_bg={:.2}",
                    contrast(p.muted_fg, p.card_bg)
                );
                assert!(
                    contrast(p.fg, p.card_bg_end) >= 4.5,
                    "{skin:?} dark={dark} fg/card_bg_end={:.2}",
                    contrast(p.fg, p.card_bg_end)
                );
                assert!(
                    contrast(p.muted_fg, p.card_bg_end) >= 4.5,
                    "{skin:?} dark={dark} muted_fg/card_bg_end={:.2}",
                    contrast(p.muted_fg, p.card_bg_end)
                );
                assert!(
                    contrast(p.fg, p.panel_bg) >= 4.5,
                    "{skin:?} dark={dark} fg/panel_bg={:.2}",
                    contrast(p.fg, p.panel_bg)
                );
                assert!(
                    contrast(p.muted_fg, p.panel_bg) >= 4.5,
                    "{skin:?} dark={dark} muted_fg/panel_bg={:.2}",
                    contrast(p.muted_fg, p.panel_bg)
                );
            }
        }
    }

    #[test]
    fn settle_color_always_shifts_alpha() {
        let opaque = Color::hex(0x334455);
        assert_eq!(settle_color(opaque, true), opaque);
        assert_ne!(settle_color(opaque, false).a, opaque.a);

        let translucent = Color::hex(0x334455).alpha(0.3);
        assert_ne!(settle_color(translucent, false).a, translucent.a);
    }

    #[test]
    fn ring_device_glyphs_differentiate_all_kinds_across_skins() {
        struct RingApp {
            skin: PopupSkin,
            palette: SkinPalette,
            kind: DeviceKind,
        }
        impl cpui::App for RingApp {
            fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
                let size = if self.skin == PopupSkin::Classic {
                    76
                } else {
                    84
                };
                let skin = self.skin;
                let palette = self.palette;
                let kind = self.kind;
                ui.column().fill().bg(palette.card_bg).children(|ui| {
                    ui.canvas(size, size).paint(move |p| {
                        paint_ring_indicator(
                            p,
                            skin,
                            &palette,
                            kind,
                            Some(84),
                            ChargeState::Discharging,
                            false,
                            20,
                            true,
                        );
                    });
                });
            }
        }

        let kinds = [
            DeviceKind::Mouse,
            DeviceKind::Keyboard,
            DeviceKind::Headset,
            DeviceKind::Gamepad,
            DeviceKind::Other,
        ];
        for skin in PopupSkin::ALL {
            for dark in [false, true] {
                let palette = skin_palette(skin, dark);
                let mut frames = Vec::new();
                for kind in kinds {
                    let mut target = cpui::Offscreen::new_transparent(84.0, 84.0, 1.0).unwrap();
                    let mut ctx = cpui::Context::new(if dark {
                        cpui::Theme::dark()
                    } else {
                        cpui::Theme::light()
                    });
                    let mut app = RingApp {
                        skin,
                        palette,
                        kind,
                    };
                    let out = ctx.frame(&mut target, &mut app);
                    assert!(out.drawn && out.damaged > 0.0);
                    frames.push((kind, target.snapshot().pixels.clone()));
                }
                for i in 0..frames.len() {
                    for j in (i + 1)..frames.len() {
                        assert_ne!(
                            frames[i].1, frames[j].1,
                            "skin={skin:?} dark={dark} glyphs {:?} and {:?} rendered identically",
                            frames[i].0, frames[j].0
                        );
                    }
                }
            }
        }
    }
}
