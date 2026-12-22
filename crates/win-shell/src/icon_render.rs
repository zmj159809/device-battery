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

const BADGE_BG: Rgba = Rgba::new(0x1E, 0x29, 0x3B, 0xFF);
const BADGE_BORDER: Rgba = Rgba::new(0xFF, 0xFF, 0xFF, 0x33);
const MOUSE_BG: Rgba = Rgba::new(0x13, 0x28, 0x3F, 0xFF);
const MOUSE_ACCENT: Rgba = Rgba::new(0x38, 0xBD, 0xF8, 0xFF);
const KEYBOARD_BG: Rgba = Rgba::new(0x28, 0x1B, 0x42, 0xFF);
const KEYBOARD_ACCENT: Rgba = Rgba::new(0xC0, 0x84, 0xFC, 0xFF);
const HEADSET_BG: Rgba = Rgba::new(0x12, 0x2D, 0x2C, 0xFF);
const HEADSET_ACCENT: Rgba = Rgba::new(0x2D, 0xD4, 0xBF, 0xFF);
const GAMEPAD_BG: Rgba = Rgba::new(0x36, 0x1A, 0x29, 0xFF);
const GAMEPAD_ACCENT: Rgba = Rgba::new(0xFB, 0x71, 0x85, 0xFF);
const OTHER_ACCENT: Rgba = Rgba::new(0xCB, 0xD5, 0xE1, 0xFF);
const TEXT_WHITE: Rgba = Rgba::new(0xFF, 0xFF, 0xFF, 0xFF);
const ACCENT_CHARGING: Rgba = Rgba::new(0x22, 0xC5, 0x5E, 0xFF);
const ACCENT_BOLT: Rgba = Rgba::new(0xFA, 0xCC, 0x15, 0xFF);
const BOLT_HALO: Rgba = Rgba::new(0x0F, 0x17, 0x2A, 0xEE);
const ACCENT_LOW: Rgba = Rgba::new(0xEF, 0x44, 0x44, 0xFF);
const ACCENT_ASLEEP: Rgba = Rgba::new(0x94, 0xA3, 0xB8, 0xFF);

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

    fn fill_rounded_badge(&mut self, radius: f32, bg: Rgba, border: Rgba) {
        let s = self.size as f32;
        let r = radius.max(1.0);
        for y in 0..self.size as i32 {
            for x in 0..self.size as i32 {
                let cx = x as f32 + 0.5;
                let cy = y as f32 + 0.5;
                let dx = (cx - s * 0.5).abs() - (s * 0.5 - r);
                let dy = (cy - s * 0.5).abs() - (s * 0.5 - r);
                let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
                if dist <= 0.0 {
                    self.blend(x, y, bg);
                    if dist >= -1.2 {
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
    let radius = (size as f32 * 0.22).round().max(3.0);

    let (state_accent, fg, border, bg) = icon_colors(spec);
    let (_, device_accent) = device_theme(spec.kind);
    let strip_color = state_accent.unwrap_or(device_accent);
    canvas.fill_rounded_badge(radius, bg, border);

    let label = format_label(spec);
    match style {
        TrayIconStyle::Number => {
            let show_strip = matches!(
                spec.kind,
                Some(DeviceKind::Mouse | DeviceKind::Keyboard | DeviceKind::Headset | DeviceKind::Gamepad)
            ) || state_accent.is_some();
            let bar_h = (size / 9).clamp(2, 5) as i32;
            let bar_y = size as i32 - bar_h - (size / 14).max(1) as i32;
            if show_strip {
                draw_mini_device_strip(&mut canvas, spec.kind, bar_y, bar_h, strip_color, bg);
            }
            let text_bottom = if show_strip {
                bar_y - 1
            } else {
                size as i32 - 2
            };
            draw_fitted_text(
                &mut canvas,
                &label,
                2,
                2,
                size as i32 - 4,
                (text_bottom - 2).max(5),
                fg,
            );
            if !spec.asleep && spec.charge_state == ChargeState::Charging {
                draw_charging_bolt_badge(&mut canvas);
            }
        }
        TrayIconStyle::IconAndNumber => {
            let top_h = (size as f32 * 0.34).round().max(5.0) as i32;
            draw_device_glyph(&mut canvas, spec.kind, size as i32, 2, top_h, strip_color);
            draw_fitted_text(
                &mut canvas,
                &label,
                2,
                top_h + 1,
                size as i32 - 4,
                (size as i32 - top_h - 3).max(5),
                fg,
            );
            if !spec.asleep && spec.charge_state == ChargeState::Charging {
                draw_charging_bolt_badge(&mut canvas);
            }
        }
        TrayIconStyle::IconOnly => {
            let has_device_glyph = matches!(
                spec.kind,
                Some(DeviceKind::Mouse | DeviceKind::Keyboard | DeviceKind::Headset | DeviceKind::Gamepad)
            );
            draw_battery_icon(&mut canvas, spec, strip_color, has_device_glyph);
            if has_device_glyph {
                let bottom_h = (size as f32 * 0.30).round().max(5.0) as i32;
                let top_y = size as i32 - bottom_h - 1;
                draw_device_glyph(&mut canvas, spec.kind, size as i32, top_y, bottom_h, strip_color);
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

fn device_theme(kind: Option<DeviceKind>) -> (Rgba, Rgba) {
    match kind {
        Some(DeviceKind::Mouse) => (MOUSE_BG, MOUSE_ACCENT),
        Some(DeviceKind::Keyboard) => (KEYBOARD_BG, KEYBOARD_ACCENT),
        Some(DeviceKind::Headset) => (HEADSET_BG, HEADSET_ACCENT),
        Some(DeviceKind::Gamepad) => (GAMEPAD_BG, GAMEPAD_ACCENT),
        Some(DeviceKind::Other) | None => (BADGE_BG, OTHER_ACCENT),
    }
}

fn with_alpha(mut color: Rgba, alpha: u8) -> Rgba {
    color.a = alpha;
    color
}

fn icon_colors(spec: &TrayIconSpec) -> (Option<Rgba>, Rgba, Rgba, Rgba) {
    let (bg, device_accent) = device_theme(spec.kind);
    let device_border = match spec.kind {
        Some(DeviceKind::Mouse | DeviceKind::Keyboard | DeviceKind::Headset | DeviceKind::Gamepad) => {
            with_alpha(device_accent, 0xB8)
        }
        Some(DeviceKind::Other) | None => BADGE_BORDER,
    };

    if spec.asleep {
        (
            Some(ACCENT_ASLEEP),
            ACCENT_ASLEEP,
            Rgba::new(0x94, 0xA3, 0xB8, 0x88),
            bg,
        )
    } else if spec.charge_state == ChargeState::Charging {
        (
            Some(ACCENT_CHARGING),
            TEXT_WHITE,
            Rgba::new(0x22, 0xC5, 0x5E, 0xCC),
            bg,
        )
    } else if spec.low_battery {
        (
            Some(ACCENT_LOW),
            TEXT_WHITE,
            Rgba::new(0xEF, 0x44, 0x44, 0xCC),
            bg,
        )
    } else if spec.charge_state == ChargeState::Full {
        (Some(ACCENT_CHARGING), TEXT_WHITE, device_border, bg)
    } else {
        (None, TEXT_WHITE, device_border, bg)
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
            let gap = if scale >= 2 { 2 } else { 1 };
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

fn draw_mini_device_strip(
    canvas: &mut Canvas,
    kind: Option<DeviceKind>,
    bar_y: i32,
    bar_h: i32,
    color: Rgba,
    bg: Rgba,
) {
    let s = canvas.size as i32;
    let mid_x = s / 2;
    match kind {
        Some(DeviceKind::Mouse) => {
            // Compact centered mouse capsule with a scroll-wheel notch.
            let w = (s * 3 / 8).clamp(6, 20);
            let x = mid_x - w / 2;
            canvas.fill_rect(x, bar_y, w, bar_h, color);
            let notch_h = (bar_h - 1).max(1);
            let notch_w = if w >= 12 { 2 } else { 1 };
            canvas.fill_rect(mid_x - notch_w / 2, bar_y, notch_w, notch_h, bg);
        }
        Some(DeviceKind::Keyboard) => {
            // Wide segmented keycap bar spanning most of the badge width.
            let margin = (s / 8).max(2);
            let total_w = (s - margin * 2).max(8);
            let seg_count = if total_w >= 20 {
                5
            } else if total_w >= 14 {
                4
            } else {
                3
            };
            let gap = if total_w >= 22 { 2 } else { 1 };
            let seg_w = ((total_w - gap * (seg_count - 1)) / seg_count).max(2);
            let used_w = seg_count * seg_w + (seg_count - 1) * gap;
            let mut x = mid_x - used_w / 2;
            for _ in 0..seg_count {
                canvas.fill_rect(x, bar_y, seg_w, bar_h, color);
                x += seg_w + gap;
            }
        }
        Some(DeviceKind::Headset) => {
            let margin = (s / 5).max(3);
            let cup_w = (s / 7).clamp(2, 5);
            canvas.fill_rect(margin, bar_y, cup_w, bar_h, color);
            canvas.fill_rect(s - margin - cup_w, bar_y, cup_w, bar_h, color);
            canvas.fill_rect(margin, bar_y + bar_h - 1, s - margin * 2, 1, color);
        }
        Some(DeviceKind::Gamepad) => {
            let w = (s / 2).clamp(8, 22);
            let x = mid_x - w / 2;
            canvas.fill_rect(x, bar_y, w, (bar_h - 1).max(1), color);
            canvas.fill_rect(x, bar_y, 2, bar_h, color);
            canvas.fill_rect(x + w - 2, bar_y, 2, bar_h, color);
        }
        Some(DeviceKind::Other) | None => {
            let margin = (s / 6).max(2);
            let w = (s - margin * 2).max(4);
            canvas.fill_rect(margin, bar_y, w, bar_h, color);
        }
    }
}

fn draw_device_glyph(
    canvas: &mut Canvas,
    kind: Option<DeviceKind>,
    size: i32,
    top_y: i32,
    area_h: i32,
    color: Rgba,
) {
    let mid_x = size / 2;
    let cy = top_y + area_h / 2;
    match kind {
        Some(DeviceKind::Mouse) => {
            let w = (size / 4).clamp(5, 11);
            let h = (area_h - 1).clamp(5, 11);
            let x = mid_x - w / 2;
            let y = cy - h / 2;
            canvas.stroke_rect(x + 1, y, (w - 2).max(3), h, 1, color);
            canvas.fill_rect(x, y + 1, 1, (h - 2).max(3), color);
            canvas.fill_rect(x + w - 1, y + 1, 1, (h - 2).max(3), color);
            canvas.fill_rect(mid_x, y + 1, 1, (h / 3).max(2), color);
        }
        Some(DeviceKind::Keyboard) => {
            let w = (size * 5 / 8).clamp(8, 28);
            let h = (area_h - 1).clamp(4, 9);
            let x = mid_x - w / 2;
            let y = cy - h / 2;
            canvas.stroke_rect(x, y, w, h, 1, color);
            if h >= 7 {
                let row1_y = y + 2;
                let row2_y = y + h - 3;
                let mut dx = x + 2;
                while dx < x + w - 2 {
                    canvas.fill_rect(dx, row1_y, 2, 1, color);
                    dx += 3;
                }
                let space_w = (w / 2).max(4);
                canvas.fill_rect(mid_x - space_w / 2, row2_y, space_w, 1, color);
            } else {
                let dot_y = y + h / 2;
                let mut dx = x + 2;
                while dx < x + w - 2 {
                    canvas.fill_rect(dx, dot_y, 2, 1, color);
                    dx += 3;
                }
            }
        }
        Some(DeviceKind::Headset) => {
            let w = (size * 3 / 8).clamp(7, 16);
            let h = (area_h - 2).clamp(5, 9);
            let x = mid_x - w / 2;
            let y = cy - h / 2;
            canvas.fill_rect(x, y, w, 1, color);
            canvas.fill_rect(x, y + 1, 2, h - 1, color);
            canvas.fill_rect(x + w - 2, y + 1, 2, h - 1, color);
        }
        Some(DeviceKind::Gamepad) => {
            let w = (size / 2).clamp(8, 20);
            let h = (area_h - 2).clamp(5, 9);
            let x = mid_x - w / 2;
            let y = cy - h / 2;
            canvas.fill_rect(x, y + 1, w, h - 2, color);
            canvas.fill_rect(x + 2, y, w - 4, h, color);
        }
        Some(DeviceKind::Other) | None => {
            let dot = (size / 8).clamp(2, 5);
            canvas.fill_rect(mid_x - dot / 2, cy - dot / 2, dot, dot, color);
        }
    }
}

fn draw_charging_bolt_badge(canvas: &mut Canvas) {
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
    let bx = (s - w * scale).max(0);
    let by = 0;
    for (dy, dx) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
        canvas.draw_bitmap(bx + dx, by + dy, rows, w, scale, BOLT_HALO);
    }
    canvas.draw_bitmap(bx, by, rows, w, scale, ACCENT_BOLT);
}

fn draw_battery_icon(
    canvas: &mut Canvas,
    spec: &TrayIconSpec,
    color: Rgba,
    shift_up_for_glyph: bool,
) {
    let s = canvas.size as i32;
    let pad_x = (s / 8).max(2);
    let cap_w = (s / 12).clamp(2, 4);
    let body_w = (s - pad_x * 2 - cap_w - 1).max(8);
    let body_h = if shift_up_for_glyph {
        (s * 38 / 100).clamp(6, 22)
    } else {
        (s * 46 / 100).clamp(8, 26)
    };
    let body_x = pad_x;
    let body_y = if shift_up_for_glyph {
        (s * 16 / 100).max(2)
    } else {
        (s - body_h) / 2
    };
    let stroke = (s / 18).clamp(1, 2);

    canvas.stroke_rect(body_x, body_y, body_w, body_h, stroke, color);
    let cap_h = (body_h / 2).max(4);
    canvas.fill_rect(
        body_x + body_w,
        body_y + (body_h - cap_h) / 2,
        cap_w,
        cap_h,
        color,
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
    let inner_pad = stroke + 1;
    let inner_w = (body_w - inner_pad * 2).max(2);
    let inner_h = (body_h - inner_pad * 2).max(2);
    let fill_w = (inner_w * pct + 50) / 100;
    if fill_w > 0 {
        canvas.fill_rect(
            body_x + inner_pad,
            body_y + inner_pad,
            fill_w.min(inner_w),
            inner_h,
            color,
        );
    }

    if spec.charge_state == ChargeState::Charging {
        let bolt: [u8; 7] = [
            0b00110,
            0b01100,
            0b11111,
            0b00110,
            0b01100,
            0b11000,
            0b10000,
        ];
        let scale = (s / 18).clamp(1, 2);
        let bx = body_x + (body_w - 5 * scale) / 2;
        let by = body_y + (body_h - 7 * scale) / 2;
        canvas.draw_bitmap(bx, by, &bolt, 5, scale, BADGE_BG);
        canvas.draw_bitmap(bx + 1, by, &bolt, 5, scale, TEXT_WHITE);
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
