//! Pure RGBA/BGRA tray icon renderer and thin Win32 `HICON` conversion.

use crate::WinShellError;
use core_model::{ChargeState, DeviceKind, TrayIconSpec, TrayIconStyle};
use std::mem::size_of;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

/// Offscreen premultiplied BGRA bitmap ready for conversion to a Win32 `HICON`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayIconRgba {
    pub width: u32,
    pub height: u32,
    /// Top-down premultiplied BGRA pixels (`width * height * 4` bytes).
    pub bgra: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Rgba {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

impl Rgba {
    const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

const BADGE_BG: Rgba = Rgba::new(0x33, 0x41, 0x55, 0xFF);
const BADGE_BORDER: Rgba = Rgba::new(0xCB, 0xD5, 0xE1, 0xDD);
const MOUSE_BG: Rgba = Rgba::new(0x03, 0x69, 0xA1, 0xFF);
const MOUSE_BORDER: Rgba = Rgba::new(0x7D, 0xD3, 0xFC, 0xEE);
const KEYBOARD_BG: Rgba = Rgba::new(0x6D, 0x28, 0xD9, 0xFF);
const KEYBOARD_BORDER: Rgba = Rgba::new(0xDD, 0xD6, 0xFE, 0xEE);
const HEADSET_BG: Rgba = Rgba::new(0x0F, 0x76, 0x6E, 0xFF);
const HEADSET_BORDER: Rgba = Rgba::new(0x5E, 0xEA, 0xD4, 0xEE);
const GAMEPAD_BG: Rgba = Rgba::new(0xBE, 0x18, 0x5D, 0xFF);
const GAMEPAD_BORDER: Rgba = Rgba::new(0xF9, 0xA8, 0xD4, 0xEE);
const LOW_BG: Rgba = Rgba::new(0xB9, 0x1C, 0x1C, 0xFF);
const LOW_BORDER: Rgba = Rgba::new(0xFC, 0xA5, 0xA5, 0xFF);
const ASLEEP_SLATE: Rgba = Rgba::new(0x1E, 0x29, 0x3B, 0xFF);
const TEXT_WHITE: Rgba = Rgba::new(0xFF, 0xFF, 0xFF, 0xFF);
const ACCENT_CHARGING: Rgba = Rgba::new(0x4A, 0xDE, 0x80, 0xFF);
const ACCENT_BOLT: Rgba = Rgba::new(0xFA, 0xCC, 0x15, 0xFF);
const BOLT_HALO: Rgba = Rgba::new(0x0F, 0x17, 0x2A, 0xF0);
const ACCENT_LOW: Rgba = Rgba::new(0xEF, 0x44, 0x44, 0xFF);
const ACCENT_ASLEEP: Rgba = Rgba::new(0x94, 0xA3, 0xB8, 0xFF);

#[derive(Clone, Copy)]
struct BadgeRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
}

struct Canvas {
    size: u32,
    pixels: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(size: u32) -> Self {
        let len = (size as usize) * (size as usize);
        Self {
            size,
            pixels: vec![[0.0; 4]; len],
        }
    }

    fn blend(&mut self, x: i32, y: i32, color: Rgba) {
        if x < 0 || y < 0 || x >= self.size as i32 || y >= self.size as i32 {
            return;
        }
        let idx = (y as usize) * (self.size as usize) + (x as usize);
        let sa = color.a as f32 / 255.0;
        if sa <= 0.0 {
            return;
        }
        let sr = color.r as f32 / 255.0;
        let sg = color.g as f32 / 255.0;
        let sb = color.b as f32 / 255.0;

        let [dr, dg, db, da] = self.pixels[idx];
        let out_a = sa + da * (1.0 - sa);
        if out_a <= 0.0 {
            self.pixels[idx] = [0.0; 4];
            return;
        }
        let out_r = (sr * sa + dr * da * (1.0 - sa)) / out_a;
        let out_g = (sg * sa + dg * da * (1.0 - sa)) / out_a;
        let out_b = (sb * sa + db * da * (1.0 - sa)) / out_a;
        self.pixels[idx] = [out_r, out_g, out_b, out_a];
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgba) {
        for py in y..y + h {
            for px in x..x + w {
                self.blend(px, py, color);
            }
        }
    }

    fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, thickness: i32, color: Rgba) {
        if w <= 0 || h <= 0 || thickness <= 0 {
            return;
        }
        self.fill_rect(x, y, w, thickness, color);
        self.fill_rect(x, y + h - thickness, w, thickness, color);
        self.fill_rect(x, y + thickness, thickness, (h - thickness * 2).max(0), color);
        self.fill_rect(
            x + w - thickness,
            y + thickness,
            thickness,
            (h - thickness * 2).max(0),
            color,
        );
    }

    fn fill_rounded_badge(&mut self, rect: BadgeRect, border_width: f32, bg: Rgba, border: Rgba) {
        let half_w = rect.w * 0.5;
        let half_h = rect.h * 0.5;
        let center_x = rect.x + half_w;
        let center_y = rect.y + half_h;
        let r = rect.radius.clamp(1.0, half_w.min(half_h));
        let bw = border_width.max(1.0);
        for y in 0..self.size as i32 {
            for x in 0..self.size as i32 {
                let cx = x as f32 + 0.5;
                let cy = y as f32 + 0.5;
                let dx = (cx - center_x).abs() - (half_w - r);
                let dy = (cy - center_y).abs() - (half_h - r);
                let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
                if dist <= 0.0 {
                    self.blend(x, y, bg);
                    if dist >= -bw {
                        self.blend(x, y, border);
                    }
                } else if dist < 0.75 {
                    let aa = (1.0 - dist / 0.75).clamp(0.0, 1.0);
                    let mut edge = bg;
                    edge.a = (edge.a as f32 * aa).round() as u8;
                    self.blend(x, y, edge);
                }
            }
        }
    }

    fn draw_bitmap(&mut self, x: i32, y: i32, rows: &[u8], width: i32, scale: i32, color: Rgba) {
        for (ry, &mask) in rows.iter().enumerate() {
            for rx in 0..width {
                if (mask >> (width - 1 - rx)) & 1 == 1 {
                    self.fill_rect(
                        x + rx * scale,
                        y + ry as i32 * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
    }

    fn into_bgra(self) -> TrayIconRgba {
        let mut bgra = Vec::with_capacity(self.pixels.len() * 4);
        for [r, g, b, a] in self.pixels {
            let pa = a.clamp(0.0, 1.0);
            let pb = (b.clamp(0.0, 1.0) * pa * 255.0).round() as u8;
            let pg = (g.clamp(0.0, 1.0) * pa * 255.0).round() as u8;
            let pr = (r.clamp(0.0, 1.0) * pa * 255.0).round() as u8;
            let au = (pa * 255.0).round() as u8;
            bgra.push(pb);
            bgra.push(pg);
            bgra.push(pr);
            bgra.push(au);
        }
        TrayIconRgba {
            width: self.size,
            height: self.size,
            bgra,
        }
    }
}

/// Renders a crisp, taskbar-contrast-safe battery tray icon at `size x size`.
pub fn render_tray_icon_rgba(spec: &TrayIconSpec, style: TrayIconStyle, size: u32) -> TrayIconRgba {
    let size = size.clamp(16, 64);
    let mut canvas = Canvas::new(size);
    let badge = badge_rect(spec.kind, size);

    let (state_accent, fg, border, bg) = icon_colors(spec);
    let is_alert = !spec.asleep && (spec.charge_state == ChargeState::Charging || spec.low_battery);
    let border_w = if size <= 18 {
        1.0
    } else if is_alert {
        (size as f32 / 18.0).clamp(1.1, 1.85)
    } else {
        (size as f32 / 26.0).clamp(0.95, 1.35)
    };
    canvas.fill_rounded_badge(badge, border_w, bg, border);

    let bx = badge.x.round() as i32;
    let by = badge.y.round() as i32;
    let bw = badge.w.round() as i32;
    let bh = badge.h.round() as i32;
    let b_int = if size <= 18 {
        1
    } else {
        border_w.ceil() as i32
    };
    let pad_x = if matches!(spec.kind, Some(DeviceKind::Mouse)) {
        (b_int + 1).max(bw / 10)
    } else {
        (b_int + 1).max(bw / 16)
    };
    let inner_x = bx + pad_x;
    let inner_w = (bw - pad_x * 2).max(6);
    let inner_top = by + b_int + if size <= 18 { 0 } else { 1 };
    let inner_bottom = by + bh - b_int - if size <= 18 { 0 } else { 1 };
    let inner_h = (inner_bottom - inner_top).max(6);

    let label = format_label(spec);
    match style {
        TrayIconStyle::Number => {
            let show_cue = matches!(
                spec.kind,
                Some(
                    DeviceKind::Mouse
                        | DeviceKind::Keyboard
                        | DeviceKind::Headset
                        | DeviceKind::Gamepad
                )
            );
            let is_mouse = matches!(spec.kind, Some(DeviceKind::Mouse));
            if show_cue && is_mouse {
                // Mouse capsule: crisp vertical scroll-wheel pill near top + large centered digits.
                let wheel_h = (bh / 6).clamp(2, 5);
                let wheel_y = by + b_int + 1;
                draw_mini_device_cue(&mut canvas, spec.kind, badge, wheel_y, wheel_h, fg, bg);
                let text_top = wheel_y + wheel_h + 1;
                let text_h = (inner_bottom - text_top).max(5);
                let text_pad_x = if size >= 28 { b_int + 1 } else { pad_x };
                draw_fitted_text(
                    &mut canvas,
                    &label,
                    bx + text_pad_x,
                    text_top,
                    (bw - text_pad_x * 2).max(6),
                    text_h,
                    fg,
                );
            } else if show_cue {
                // Keyboard / Headset / Gamepad: bold bottom silhouette strip + digits above.
                let cue_h = if size <= 18 {
                    2
                } else if size >= 30 {
                    4
                } else {
                    (bh / 6).clamp(2, 4)
                };
                let cue_y = inner_bottom - cue_h;
                draw_mini_device_cue(&mut canvas, spec.kind, badge, cue_y, cue_h, fg, bg);
                let text_top = inner_top;
                let text_h = (cue_y - text_top - 1).max(5);
                let text_w = if !spec.asleep && spec.charge_state == ChargeState::Charging && size >= 28 {
                    inner_w - 2
                } else {
                    inner_w
                };
                draw_fitted_text(&mut canvas, &label, inner_x, text_top, text_w, text_h, fg);
            } else {
                draw_fitted_text(&mut canvas, &label, inner_x, inner_top, inner_w, inner_h, fg);
            }
            if !spec.asleep && spec.charge_state == ChargeState::Charging {
                draw_charging_bolt_badge(&mut canvas, badge);
            }
        }
        TrayIconStyle::IconAndNumber => {
            let glyph_h = if size <= 18 {
                5
            } else {
                (inner_h as f32 * 0.42).round().max(5.0) as i32
            };
            let glyph_y = inner_top;
            draw_device_glyph(&mut canvas, spec.kind, badge, glyph_y, glyph_h, fg, bg);
            let text_y = glyph_y + glyph_h + 1;
            let text_h = (inner_bottom - text_y).max(5);
            let text_pad_x = if matches!(spec.kind, Some(DeviceKind::Mouse)) && size >= 28 {
                b_int + 1
            } else {
                pad_x
            };
            draw_fitted_text(
                &mut canvas,
                &label,
                bx + text_pad_x,
                text_y,
                (bw - text_pad_x * 2).max(6),
                text_h,
                fg,
            );
            if !spec.asleep && spec.charge_state == ChargeState::Charging {
                draw_charging_bolt_badge(&mut canvas, badge);
            }
        }
        TrayIconStyle::IconOnly => {
            let has_device_glyph = matches!(
                spec.kind,
                Some(
                    DeviceKind::Mouse
                        | DeviceKind::Keyboard
                        | DeviceKind::Headset
                        | DeviceKind::Gamepad
                )
            );
            let bar_color = state_accent.unwrap_or(fg);
            draw_battery_icon(&mut canvas, spec, badge, b_int, bar_color, bg, has_device_glyph);
            if has_device_glyph {
                let bottom_h = (inner_h as f32 * 0.42).round().max(5.0) as i32;
                let top_y = inner_bottom - bottom_h;
                draw_device_glyph(&mut canvas, spec.kind, badge, top_y, bottom_h, fg, bg);
            }
        }
    }

    canvas.into_bgra()
}

/// Converts an offscreen premultiplied BGRA icon into a Win32 `HICON`.
///
/// The caller owns the returned `HICON` and must free it with `DestroyIcon`.
pub fn rgba_to_hicon(image: &TrayIconRgba) -> Result<HICON, WinShellError> {
    let expected_len = (image.width as usize)
        .checked_mul(image.height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| WinShellError::IconCreate("icon dimensions overflow".into()))?;
    if image.width == 0 || image.height == 0 || image.bgra.len() != expected_len {
        return Err(WinShellError::IconCreate(format!(
            "invalid BGRA buffer: {}x{}, len={}",
            image.width,
            image.height,
            image.bgra.len()
        )));
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: image.width as i32,
            // Negative height creates a top-down DIB so icons are never upside down.
            biHeight: -(image.height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
    let hbm_color = unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) }
        .map_err(|err| WinShellError::IconCreate(format!("CreateDIBSection failed: {err}")))?;
    if bits_ptr.is_null() {
        unsafe {
            let _ = DeleteObject(hbm_color.into());
        }
        return Err(WinShellError::IconCreate(
            "CreateDIBSection returned null pixel buffer".into(),
        ));
    }

    unsafe {
        std::ptr::copy_nonoverlapping(image.bgra.as_ptr(), bits_ptr as *mut u8, image.bgra.len());
    }

    // Zeroed 1bpp mask lets Windows honor the 32-bit alpha channel cleanly.
    let mask_stride = (image.width as usize).div_ceil(16) * 2;
    let mask_bits = vec![0u8; mask_stride * image.height as usize];
    let hbm_mask = unsafe {
        CreateBitmap(
            image.width as i32,
            image.height as i32,
            1,
            1,
            Some(mask_bits.as_ptr() as *const core::ffi::c_void),
        )
    };
    if hbm_mask.is_invalid() {
        unsafe {
            let _ = DeleteObject(hbm_color.into());
        }
        return Err(WinShellError::IconCreate("CreateBitmap mask failed".into()));
    }

    let icon_info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let result = unsafe { CreateIconIndirect(&icon_info) }
        .map_err(|err| WinShellError::IconCreate(format!("CreateIconIndirect failed: {err}")));

    unsafe {
        let _ = DeleteObject(hbm_color.into());
        let _ = DeleteObject(hbm_mask.into());
    }
    result
}

fn badge_rect(kind: Option<DeviceKind>, size: u32) -> BadgeRect {
    let s = size as f32;
    match kind {
        // Vertical capsule (tall & fully round) instantly reads as a mouse.
        Some(DeviceKind::Mouse) => {
            let w = (s * 0.86).round().max(12.0).min(s);
            let h = s;
            BadgeRect {
                x: (s - w) * 0.5,
                y: 0.0,
                w,
                h,
                radius: w * 0.5,
            }
        }
        // Wide, boxy rounded bar instantly reads as a keyboard.
        Some(DeviceKind::Keyboard) => {
            let w = s;
            let h = if size <= 18 {
                (s - 2.0).max(12.0)
            } else {
                (s * 0.78).round().max(12.0).min(s)
            };
            let r = (s * 0.14).round().max(2.0);
            BadgeRect {
                x: 0.0,
                y: (s - h) * 0.5,
                w,
                h,
                radius: r,
            }
        }
        Some(DeviceKind::Headset) => BadgeRect {
            x: 0.0,
            y: 0.0,
            w: s,
            h: s,
            radius: (s * 0.34).round().max(4.0),
        },
        Some(DeviceKind::Gamepad) => {
            let h = if size <= 18 {
                (s - 2.0).max(12.0)
            } else {
                (s * 0.82).round().max(12.0).min(s)
            };
            BadgeRect {
                x: 0.0,
                y: (s - h) * 0.5,
                w: s,
                h,
                radius: h * 0.44,
            }
        }
        Some(DeviceKind::Other) | None => BadgeRect {
            x: 0.0,
            y: 0.0,
            w: s,
            h: s,
            radius: (s * 0.22).round().max(3.0),
        },
    }
}

fn device_theme(kind: Option<DeviceKind>) -> (Rgba, Rgba) {
    match kind {
        Some(DeviceKind::Mouse) => (MOUSE_BG, MOUSE_BORDER),
        Some(DeviceKind::Keyboard) => (KEYBOARD_BG, KEYBOARD_BORDER),
        Some(DeviceKind::Headset) => (HEADSET_BG, HEADSET_BORDER),
        Some(DeviceKind::Gamepad) => (GAMEPAD_BG, GAMEPAD_BORDER),
        Some(DeviceKind::Other) | None => (BADGE_BG, BADGE_BORDER),
    }
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let k = t.clamp(0.0, 1.0);
    let inv = 1.0 - k;
    Rgba::new(
        (a.r as f32 * inv + b.r as f32 * k).round() as u8,
        (a.g as f32 * inv + b.g as f32 * k).round() as u8,
        (a.b as f32 * inv + b.b as f32 * k).round() as u8,
        255,
    )
}

fn icon_colors(spec: &TrayIconSpec) -> (Option<Rgba>, Rgba, Rgba, Rgba) {
    let (device_bg, device_border) = device_theme(spec.kind);

    if spec.asleep {
        (
            Some(ACCENT_ASLEEP),
            ACCENT_ASLEEP,
            Rgba::new(0x64, 0x74, 0x8B, 0xCC),
            mix(device_bg, ASLEEP_SLATE, 0.72),
        )
    } else if spec.charge_state == ChargeState::Charging {
        // Keep the vivid device background color so Mouse (blue) and Keyboard (purple)
        // stay unmistakable even while both devices are charging.
        (Some(ACCENT_CHARGING), TEXT_WHITE, ACCENT_CHARGING, device_bg)
    } else if spec.low_battery {
        (Some(ACCENT_LOW), TEXT_WHITE, LOW_BORDER, LOW_BG)
    } else if spec.charge_state == ChargeState::Full {
        (Some(ACCENT_CHARGING), TEXT_WHITE, ACCENT_CHARGING, device_bg)
    } else {
        (None, TEXT_WHITE, device_border, device_bg)
    }
}

fn format_label(spec: &TrayIconSpec) -> String {
    if spec.asleep {
        return "--".into();
    }
    match spec.percent {
        Some(pct) => pct.min(100).to_string(),
        None => "--".into(),
    }
}

fn draw_fitted_text(
    canvas: &mut Canvas,
    text: &str,
    box_x: i32,
    box_y: i32,
    box_w: i32,
    box_h: i32,
    color: Rgba,
) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return;
    }

    // Prefer crisp 5x7 glyphs for 1-2 characters when they fit; fall back to compact 3x5.
    let candidates: &[(i32, i32, bool)] = if chars.len() <= 2 {
        &[(5, 7, true), (3, 5, false)]
    } else {
        &[(3, 5, false)]
    };

    for &(gw, gh, use_large) in candidates {
        let max_scale = (box_h / gh).min(4);
        for scale in (1..=max_scale).rev() {
            let gaps: &[i32] = if scale >= 2 { &[2, 1] } else { &[1] };
            for &gap in gaps {
                let total_w = (chars.len() as i32) * (gw * scale) + (chars.len() as i32 - 1) * gap;
                let total_h = gh * scale;
                if total_w <= box_w && total_h <= box_h {
                    let start_x = box_x + (box_w - total_w) / 2;
                    let start_y = box_y + (box_h - total_h) / 2;
                    let mut cx = start_x;
                    for ch in chars {
                        if use_large {
                            let rows = glyph_5x7(ch);
                            canvas.draw_bitmap(cx, start_y, &rows, 5, scale, color);
                        } else {
                            let rows = glyph_3x5(ch);
                            canvas.draw_bitmap(cx, start_y, &rows, 3, scale, color);
                        }
                        cx += gw * scale + gap;
                    }
                    return;
                }
            }
        }
    }
}

fn draw_mini_device_cue(
    canvas: &mut Canvas,
    kind: Option<DeviceKind>,
    badge: BadgeRect,
    cue_y: i32,
    cue_h: i32,
    fg: Rgba,
    bg: Rgba,
) {
    let bx = badge.x.round() as i32;
    let bw = badge.w.round() as i32;
    let mid_x = bx + bw / 2;
    match kind {
        Some(DeviceKind::Mouse) => {
            // Crisp vertical scroll-wheel pill at the top center of the oval mouse badge.
            let wheel_w = if bw >= 24 { 4 } else { 2 };
            let wx = mid_x - wheel_w / 2;
            canvas.fill_rect(wx, cue_y, wheel_w, cue_h, fg);
            // Tiny flanking button seam extending left/right so it unmistakably reads as a mouse top.
            if bw >= 20 {
                let seam_y = cue_y + cue_h / 2;
                let side_w = (bw / 7).clamp(2, 4);
                canvas.fill_rect(wx - side_w - 1, seam_y, side_w, 1, with_alpha(fg, 0xAA));
                canvas.fill_rect(wx + wheel_w + 1, seam_y, side_w, 1, with_alpha(fg, 0xAA));
            }
        }
        Some(DeviceKind::Keyboard) => {
            // Bold white keycap bar spanning the wide rectangular keyboard badge.
            let margin = (bw / 8).max(2);
            let total_w = (bw - margin * 2).max(10);
            let key_count = if total_w >= 24 {
                5
            } else if total_w >= 16 {
                4
            } else {
                3
            };
            let gap = if total_w >= 22 { 2 } else { 1 };
            let key_w = ((total_w - gap * (key_count - 1)) / key_count).max(2);
            let used_w = key_count * key_w + (key_count - 1) * gap;
            let mut x = mid_x - used_w / 2;
            if cue_h >= 4 {
                // Two crisp mini rows: discrete keys on top, long spacebar centered below.
                let row1_h = (cue_h - 1) / 2;
                let row2_y = cue_y + row1_h + 1;
                let row2_h = (cue_h - row1_h - 1).max(1);
                for _ in 0..key_count {
                    canvas.fill_rect(x, cue_y, key_w, row1_h.max(1), fg);
                    x += key_w + gap;
                }
                let start_x = mid_x - used_w / 2;
                let side_w = key_w.max(2);
                let space_w = (used_w - side_w * 2 - gap * 2).max(4);
                canvas.fill_rect(start_x, row2_y, side_w, row2_h, fg);
                canvas.fill_rect(mid_x - space_w / 2, row2_y, space_w, row2_h, fg);
                canvas.fill_rect(start_x + used_w - side_w, row2_y, side_w, row2_h, fg);
            } else {
                for _ in 0..key_count {
                    canvas.fill_rect(x, cue_y, key_w, cue_h, fg);
                    x += key_w + gap;
                }
            }
            let _ = bg;
        }
        Some(DeviceKind::Headset) => {
            let margin = (bw / 5).max(3);
            let cup_w = (bw / 6).clamp(2, 5);
            canvas.fill_rect(bx + margin, cue_y, cup_w, cue_h, fg);
            canvas.fill_rect(bx + bw - margin - cup_w, cue_y, cup_w, cue_h, fg);
            canvas.fill_rect(bx + margin, cue_y + cue_h - 1, bw - margin * 2, 1, fg);
        }
        Some(DeviceKind::Gamepad) => {
            let w = (bw * 5 / 8).clamp(8, 22);
            let x = mid_x - w / 2;
            canvas.fill_rect(x, cue_y, w, (cue_h - 1).max(1), fg);
            canvas.fill_rect(x, cue_y, 2, cue_h, fg);
            canvas.fill_rect(x + w - 2, cue_y, 2, cue_h, fg);
            canvas.fill_rect(mid_x - 1, cue_y + 1, 2, 1, bg);
        }
        Some(DeviceKind::Other) | None => {}
    }
}

fn with_alpha(mut color: Rgba, alpha: u8) -> Rgba {
    color.a = alpha;
    color
}

fn draw_device_glyph(
    canvas: &mut Canvas,
    kind: Option<DeviceKind>,
    badge: BadgeRect,
    top_y: i32,
    area_h: i32,
    fg: Rgba,
    bg: Rgba,
) {
    let bx = badge.x.round() as i32;
    let bw = badge.w.round() as i32;
    let mid_x = bx + bw / 2;
    let cy = top_y + area_h / 2;
    match kind {
        Some(DeviceKind::Mouse) => {
            // Solid filled rounded mouse silhouette with crisp bg-colored button divider + wheel.
            let h = (area_h - 1).clamp(5, 22);
            let w = (h * 4 / 5).clamp(5, (bw / 2).max(6));
            let x = mid_x - w / 2;
            let y = cy - h / 2;
            canvas.fill_rect(x + 1, y, (w - 2).max(3), h, fg);
            canvas.fill_rect(x, y + 1, w, (h - 2).max(3), fg);
            // Cut out the classic left/right button seam & scroll wheel slot.
            let seam_w = if w >= 12 { 2 } else { 1 };
            let split_y = y + (h * 4 / 10).max(2);
            if h >= 7 {
                canvas.fill_rect(mid_x - seam_w / 2, y + 1, seam_w, (split_y - y).max(2), bg);
                canvas.fill_rect(x + 1, split_y, (w - 2).max(3), 1, bg);
            } else {
                // At 16px (5-6px tall), keep a crisp top vertical split so it never looks like an 'O'.
                canvas.fill_rect(mid_x, y, 1, 2, bg);
            }
        }
        Some(DeviceKind::Keyboard) => {
            // Large solid filled keyboard slab with bg-colored keycap cutouts and spacebar.
            let w = (bw * 3 / 4).clamp(10, 44);
            let h = (area_h - 1).clamp(5, 16);
            let x = mid_x - w / 2;
            let y = cy - h / 2;
            canvas.fill_rect(x, y, w, h, fg);
            if h >= 7 {
                let key_h = if h >= 10 { 2 } else { 1 };
                let row1_y = y + (h / 4).max(1);
                let row2_y = y + h - key_h - (h / 5).max(1);
                let gap = 1;
                let cols = if w >= 22 { 5 } else { 4 };
                let inner = w - 2;
                let kw = ((inner - gap * (cols - 1)) / cols).max(1);
                let mut kx = x + (w - (cols * kw + (cols - 1) * gap)) / 2;
                for _ in 0..cols {
                    canvas.fill_rect(kx, row1_y, kw, key_h, bg);
                    kx += kw + gap;
                }
                let space_w = (w / 2).max(4);
                canvas.fill_rect(mid_x - space_w / 2, row2_y, space_w, key_h, bg);
                if w >= 14 {
                    let side_w = if w >= 20 { 2 } else { 1 };
                    canvas.fill_rect(x + 2, row2_y, side_w, key_h, bg);
                    canvas.fill_rect(x + w - 2 - side_w, row2_y, side_w, key_h, bg);
                }
            } else {
                let row_y = y + h / 2;
                let mut kx = x + 2;
                while kx + 1 < x + w - 1 {
                    canvas.fill_rect(kx, row_y, 2, 1, bg);
                    kx += 3;
                }
            }
        }
        Some(DeviceKind::Headset) => {
            let w = (bw * 9 / 16).clamp(8, 28);
            let h = (area_h - 2).clamp(5, 14);
            let x = mid_x - w / 2;
            let y = cy - h / 2;
            let band_h = (h / 5).clamp(1, 2);
            let cup_w = (w / 4).clamp(2, 5);
            let cup_h = (h * 6 / 10).max(3);
            let cup_y = y + h - cup_h;
            canvas.fill_rect(x + 2, y, (w - 4).max(4), band_h, fg);
            canvas.fill_rect(x + 1, y + band_h, 1, (cup_y - y - band_h + 1).max(1), fg);
            canvas.fill_rect(x + w - 2, y + band_h, 1, (cup_y - y - band_h + 1).max(1), fg);
            canvas.fill_rect(x, cup_y, cup_w, cup_h, fg);
            canvas.fill_rect(x + w - cup_w, cup_y, cup_w, cup_h, fg);
        }
        Some(DeviceKind::Gamepad) => {
            let w = (bw * 5 / 8).clamp(10, 32);
            let h = (area_h - 1).clamp(5, 16);
            let x = mid_x - w / 2;
            let y = cy - h / 2;
            canvas.fill_rect(x, y + 1, w, (h - 2).max(3), fg);
            canvas.fill_rect(x + 2, y, (w - 4).max(4), h, fg);
            if h >= 6 {
                // D-pad cutout on left, button dot on right.
                canvas.fill_rect(x + 2, cy, 3, 1, bg);
                canvas.fill_rect(x + 3, cy - 1, 1, 3, bg);
                canvas.fill_rect(x + w - 4, cy - 1, 2, 2, bg);
            }
        }
        Some(DeviceKind::Other) | None => {
            let dot = (bw / 7).clamp(2, 6);
            canvas.fill_rect(mid_x - dot / 2, cy - dot / 2, dot, dot, fg);
        }
    }
}

fn draw_charging_bolt_badge(canvas: &mut Canvas, badge: BadgeRect) {
    let s = canvas.size as i32;
    let bolt_small: [u8; 5] = [0b0010, 0b0110, 0b1111, 0b0110, 0b1100];
    let bolt_std: [u8; 7] = [
        0b00110, 0b01100, 0b11111, 0b00110, 0b01100, 0b11000, 0b10000,
    ];
    let (rows, w, scale): (&[u8], i32, i32) = if s < 22 {
        (&bolt_small, 4, 1)
    } else if s < 44 {
        (&bolt_std, 5, 1)
    } else {
        (&bolt_std, 5, 2)
    };
    let badge_right = (badge.x + badge.w).round() as i32;
    let bx = (badge_right - w * scale).clamp(0, s - w * scale);
    let by = (badge.y.round() as i32 - 1).max(0);
    for (dy, dx) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
        canvas.draw_bitmap(bx + dx, by + dy, rows, w, scale, BOLT_HALO);
    }
    canvas.draw_bitmap(bx, by, rows, w, scale, ACCENT_BOLT);
}

fn draw_battery_icon(
    canvas: &mut Canvas,
    spec: &TrayIconSpec,
    badge: BadgeRect,
    border_px: i32,
    fill_color: Rgba,
    bg: Rgba,
    shift_up_for_glyph: bool,
) {
    let bx = badge.x.round() as i32;
    let by = badge.y.round() as i32;
    let bw = badge.w.round() as i32;
    let bh = badge.h.round() as i32;
    let pad_x = (border_px + 2).max(bw / 6);
    let cap_w = (bw / 12).clamp(1, 3);
    let body_w = (bw - pad_x * 2 - cap_w - 1).max(7);
    let body_h = if shift_up_for_glyph {
        (bh * 36 / 100).clamp(5, 18)
    } else {
        (bh * 48 / 100).clamp(8, 26)
    };
    let body_x = bx + pad_x;
    let body_y = if shift_up_for_glyph {
        by + border_px + if bh >= 24 { 2 } else { 1 }
    } else {
        by + (bh - body_h) / 2
    };
    let stroke = if body_h <= 8 { 1 } else { (bw / 22).clamp(1, 2) };

    let frame_color = if spec.asleep { ACCENT_ASLEEP } else { TEXT_WHITE };
    canvas.stroke_rect(body_x, body_y, body_w, body_h, stroke, frame_color);
    let cap_h = (body_h / 2).max(3);
    canvas.fill_rect(
        body_x + body_w,
        body_y + (body_h - cap_h) / 2,
        cap_w,
        cap_h,
        frame_color,
    );

    if spec.asleep {
        let dash_w = (body_w / 2).max(4);
        canvas.fill_rect(
            body_x + (body_w - dash_w) / 2,
            body_y + body_h / 2 - 1,
            dash_w,
            stroke.max(2),
            ACCENT_ASLEEP,
        );
        return;
    }

    let pct = spec.percent.unwrap_or(0).min(100) as i32;
    let inner_pad = if body_h <= 8 { stroke } else { stroke + 1 };
    let inner_w = (body_w - inner_pad * 2).max(2);
    let inner_h = (body_h - inner_pad * 2).max(2);
    let fill_w = (inner_w * pct + 50) / 100;
    if fill_w > 0 {
        canvas.fill_rect(
            body_x + inner_pad,
            body_y + inner_pad,
            fill_w.min(inner_w),
            inner_h,
            fill_color,
        );
    }

    if spec.charge_state == ChargeState::Charging {
        let bolt: [u8; 5] = [0b0010, 0b0110, 0b1111, 0b0110, 0b1100];
        let scale = (body_h / 8).clamp(1, 2);
        let lx = body_x + (body_w - 4 * scale) / 2;
        let ly = body_y + (body_h - 5 * scale) / 2;
        for (dy, dx) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            canvas.draw_bitmap(lx + dx, ly + dy, &bolt, 4, scale, bg);
        }
        canvas.draw_bitmap(lx, ly, &bolt, 4, scale, ACCENT_BOLT);
    }
}

fn glyph_3x5(ch: char) -> [u8; 5] {
    match ch {
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b010, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        '-' => [0b000, 0b000, 0b111, 0b000, 0b000],
        '%' => [0b101, 0b001, 0b010, 0b100, 0b101],
        '?' => [0b111, 0b001, 0b011, 0b000, 0b010],
        _ => [0b000, 0b000, 0b000, 0b000, 0b000],
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        '?' => [0b01110, 0b10001, 0b00010, 0b00100, 0b00100, 0b00000, 0b00100],
        _ => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
    }
}

#[cfg(test)]
mod tests {
    use super::render_tray_icon_rgba;
    use core_model::{ChargeState, DeviceKind, TrayIconSpec, TrayIconStyle, TraySlot};

    fn sample_spec(
        percent: Option<u8>,
        charge_state: ChargeState,
        asleep: bool,
        low_battery: bool,
    ) -> TrayIconSpec {
        TrayIconSpec {
            slot: TraySlot::Mouse,
            kind: Some(DeviceKind::Mouse),
            percent,
            charge_state,
            asleep,
            low_battery,
            tooltip: "Test".into(),
        }
    }

    #[test]
    fn renders_expected_dimensions_and_non_empty_alpha() {
        for size in [16u32, 24, 32, 48, 64] {
            let img = render_tray_icon_rgba(
                &sample_spec(Some(84), ChargeState::Discharging, false, false),
                TrayIconStyle::Number,
                size,
            );
            assert_eq!(img.width, size);
            assert_eq!(img.height, size);
            assert_eq!(img.bgra.len(), (size * size * 4) as usize);
            assert!(img.bgra.chunks_exact(4).any(|px| px[3] == 255));
            assert_eq!(img.bgra[3], 0, "rounded top-left corner should stay transparent");
        }
    }

    #[test]
    fn state_colors_and_styles_produce_distinct_images() {
        let normal = render_tray_icon_rgba(
            &sample_spec(Some(84), ChargeState::Discharging, false, false),
            TrayIconStyle::Number,
            32,
        );
        let charging = render_tray_icon_rgba(
            &sample_spec(Some(84), ChargeState::Charging, false, false),
            TrayIconStyle::Number,
            32,
        );
        let low = render_tray_icon_rgba(
            &sample_spec(Some(12), ChargeState::Discharging, false, true),
            TrayIconStyle::Number,
            32,
        );
        let asleep = render_tray_icon_rgba(
            &sample_spec(None, ChargeState::Unknown, true, false),
            TrayIconStyle::Number,
            32,
        );
        assert_ne!(normal.bgra, charging.bgra);
        assert_ne!(normal.bgra, low.bgra);
        assert_ne!(charging.bgra, low.bgra);
        assert_ne!(normal.bgra, asleep.bgra);

        let icon_and_num = render_tray_icon_rgba(
            &sample_spec(Some(84), ChargeState::Discharging, false, false),
            TrayIconStyle::IconAndNumber,
            32,
        );
        let icon_only = render_tray_icon_rgba(
            &sample_spec(Some(84), ChargeState::Discharging, false, false),
            TrayIconStyle::IconOnly,
            32,
        );
        assert_ne!(normal.bgra, icon_and_num.bgra);
        assert_ne!(normal.bgra, icon_only.bgra);
        assert_ne!(icon_and_num.bgra, icon_only.bgra);
    }

    #[test]
    fn handles_boundary_percentages_and_all_device_kinds() {
        for pct in [None, Some(0), Some(9), Some(84), Some(100)] {
            for style in [
                TrayIconStyle::Number,
                TrayIconStyle::IconAndNumber,
                TrayIconStyle::IconOnly,
            ] {
                let img = render_tray_icon_rgba(
                    &sample_spec(pct, ChargeState::Discharging, false, false),
                    style,
                    32,
                );
                assert_eq!(img.bgra.len(), 32 * 32 * 4);
            }
        }
        for kind in [
            DeviceKind::Mouse,
            DeviceKind::Keyboard,
            DeviceKind::Headset,
            DeviceKind::Gamepad,
            DeviceKind::Other,
        ] {
            let mut spec = sample_spec(Some(50), ChargeState::Discharging, false, false);
            spec.kind = Some(kind);
            let img = render_tray_icon_rgba(&spec, TrayIconStyle::IconAndNumber, 32);
            assert_eq!(img.bgra.len(), 32 * 32 * 4);
        }
    }

    #[test]
    fn charging_badge_differs_from_full_and_discharging_across_styles() {
        for size in [16u32, 24, 32] {
            for style in [
                TrayIconStyle::Number,
                TrayIconStyle::IconAndNumber,
                TrayIconStyle::IconOnly,
            ] {
                let discharging = render_tray_icon_rgba(
                    &sample_spec(Some(65), ChargeState::Discharging, false, false),
                    style,
                    size,
                );
                let charging = render_tray_icon_rgba(
                    &sample_spec(Some(65), ChargeState::Charging, false, false),
                    style,
                    size,
                );
                let full = render_tray_icon_rgba(
                    &sample_spec(Some(100), ChargeState::Full, false, false),
                    style,
                    size,
                );
                assert_ne!(discharging.bgra, charging.bgra, "size={size} style={style:?}");
                assert_ne!(full.bgra, charging.bgra, "size={size} style={style:?}");
            }
        }
    }

    #[test]
    fn mouse_and_keyboard_icons_are_distinct_across_all_styles_and_states() {
        let states = [
            (Some(72), ChargeState::Discharging, false, false),
            (Some(72), ChargeState::Charging, false, false),
            (Some(14), ChargeState::Discharging, false, true),
            (Some(100), ChargeState::Full, false, false),
            (None, ChargeState::Unknown, true, false),
        ];
        for size in [16u32, 24, 32] {
            for style in [
                TrayIconStyle::Number,
                TrayIconStyle::IconAndNumber,
                TrayIconStyle::IconOnly,
            ] {
                for (pct, charge, asleep, low) in states {
                    let mut mouse = sample_spec(pct, charge, asleep, low);
                    mouse.slot = TraySlot::Mouse;
                    mouse.kind = Some(DeviceKind::Mouse);

                    let mut kb = sample_spec(pct, charge, asleep, low);
                    kb.slot = TraySlot::Keyboard;
                    kb.kind = Some(DeviceKind::Keyboard);

                    let mouse_img = render_tray_icon_rgba(&mouse, style, size);
                    let kb_img = render_tray_icon_rgba(&kb, style, size);
                    assert_ne!(
                        mouse_img.bgra, kb_img.bgra,
                        "mouse and keyboard must differ for size={size} style={style:?} charge={charge:?} asleep={asleep} low={low}"
                    );
                }
            }
        }
    }
}
