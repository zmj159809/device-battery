//! Thin facade isolating DEEIX-AI/cpui UI surfaces (main battery popup + lean settings window).

use core_model::{AppConfig, BatteryReading, ChargeState, DeviceKind, PopupLayout, ThemeMode, TrayIconStyle};
use cpui::{
    App, AppControl, Appearance, Color, IconName, Key, LineCap, Options, Path, Rect, StrokeStyle,
    Ui, Window,
};
use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::{Duration, Instant};

const APPEARANCE_OPTIONS: [(ThemeMode, &str); 3] = [
    (ThemeMode::System, "跟随系统"),
    (ThemeMode::Light, "浅色"),
    (ThemeMode::Dark, "深色"),
];

const LAYOUT_OPTIONS: [(PopupLayout, &str); 2] = [
    (PopupLayout::Ring, "环形"),
    (PopupLayout::Bar, "电量条"),
];

const TRAY_STYLE_OPTIONS: [(TrayIconStyle, &str); 3] = [
    (TrayIconStyle::Number, "纯数字"),
    (TrayIconStyle::IconAndNumber, "图标 + 数字"),
    (TrayIconStyle::IconOnly, "仅图标"),
];

/// Main CPUI application state holding live/preview battery readings and user preferences.
pub struct BatteryUiApp {
    pub readings: Vec<BatteryReading>,
    pub config: AppConfig,
    pub sample_alias: String,
    last_applied_theme: Option<ThemeMode>,
    /// One-shot post-show settle deadline to guard against Windows `SWP_ASYNCWINDOWPOS` +
    /// `UpdateLayeredWindow` first-frame size mismatch races in transparent layered windows.
    layered_settle_at: Option<Instant>,
    layered_settled: bool,
    initial_focus_pending: bool,
    opaque_window: bool,
}

impl BatteryUiApp {
    pub fn new(readings: Vec<BatteryReading>, config: AppConfig) -> Self {
        let initial_theme = config.theme;
        Self {
            readings,
            config,
            sample_alias: String::new(),
            last_applied_theme: Some(initial_theme),
            layered_settle_at: None,
            layered_settled: true,
            initial_focus_pending: false,
            opaque_window: false,
        }
    }

    pub fn new_live(readings: Vec<BatteryReading>, config: AppConfig, opaque: bool) -> Self {
        let mut app = Self::new(readings, config);
        app.opaque_window = opaque;
        app.initial_focus_pending = true;
        if !opaque {
            app.layered_settle_at = Some(Instant::now() + Duration::from_millis(120));
            app.layered_settled = false;
        }
        app
    }

    pub fn settings_window() -> Window {
        Window::named("settings")
    }

    fn to_appearance(mode: ThemeMode) -> Appearance {
        match mode {
            ThemeMode::System => Appearance::System,
            ThemeMode::Light => Appearance::Light,
            ThemeMode::Dark => Appearance::Dark,
        }
    }

    fn battery_color(percent: Option<u8>, charge: ChargeState, accent: Color) -> Color {
        if matches!(charge, ChargeState::Charging | ChargeState::Full) {
            return Color::hex(0x22c55e);
        }
        match percent {
            Some(p) if p >= 50 => Color::hex(0x22c55e),
            Some(p) if p >= 20 => Color::hex(0xf59e0b),
            Some(_) => Color::hex(0xef4444),
            None => accent.alpha(0.45),
        }
    }

    fn kind_label(kind: DeviceKind) -> &'static str {
        match kind {
            DeviceKind::Mouse => "鼠标",
            DeviceKind::Keyboard => "键盘",
            DeviceKind::Headset => "耳机",
            DeviceKind::Gamepad => "手柄",
            DeviceKind::Other => "外设",
        }
    }

    fn render_popup(&mut self, ui: &mut Ui<'_>) {
        if ui.key_pressed(Key::Escape) {
            ui.close_window();
            return;
        }

        if let Some(deadline) = self.layered_settle_at {
            let now = Instant::now();
            if now >= deadline {
                self.layered_settle_at = None;
                self.layered_settled = true;
            } else {
                ui.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }

        if self.last_applied_theme != Some(self.config.theme) {
            ui.set_appearance(Self::to_appearance(self.config.theme));
            self.last_applied_theme = Some(self.config.theme);
        }

        let mut root = ui.column().fill().p(16).gap(12).bg_surface();
        if !self.opaque_window {
            root = root.rounded_lg().bordered();
        }
        root.children(|ui| {
                // Header bar (draggable when floating)
                ui.row()
                    .w_fill()
                    .gap(8)
                    .items_center()
                    .drag_window()
                    .children(|ui| {
                        ui.heading("设备电量");
                        ui.spacer();
                        let next_layout_label = match self.config.layout {
                            PopupLayout::Ring => "条形",
                            PopupLayout::Bar => "环形",
                        };
                        if ui.button(next_layout_label).small().ghost().clicked() {
                            self.config.layout = match self.config.layout {
                                PopupLayout::Ring => PopupLayout::Bar,
                                PopupLayout::Bar => PopupLayout::Ring,
                            };
                        }
                        if ui
                            .button("设置")
                            .icon(IconName::Settings)
                            .icon_only()
                            .tooltip("打开设置")
                            .small()
                            .ghost()
                            .clicked()
                        {
                            let opts = Options::new("设备电量 - 设置")
                                .size(460, 380)
                                .resizable(false);
                            ui.open_window(Self::settings_window(), opts);
                        }
                        if ui
                            .button("关闭")
                            .icon(IconName::Close)
                            .icon_only()
                            .tooltip("关闭面板")
                            .small()
                            .ghost()
                            .clicked()
                        {
                            ui.close_window();
                        }
                    });

                // Device cards
                if self.readings.is_empty() {
                    ui.card().w_fill().children(|ui| {
                        ui.text("未检测到无线外设，请插入接收器或连接蓝牙").muted();
                    });
                } else {
                    match self.config.layout {
                        PopupLayout::Ring => self.render_ring_cards(ui),
                        PopupLayout::Bar => self.render_bar_cards(ui),
                    }
                }
            });
    }

    fn render_ring_cards(&self, ui: &mut Ui<'_>) {
        ui.row().w_fill().gap(10).children(|ui| {
            for dev in &self.readings {
                ui.key(&dev.device_id, |ui| {
                    ui.card().w_fill().children(|ui| {
                        ui.column().w_fill().gap(6).items_center().children(|ui| {
                            let pct = dev.percent;
                            let charge = dev.charge_state;
                            let settled = self.layered_settled;
                            ui.canvas(76, 76).paint(move |p| {
                                let (w, h) = p.size();
                                let center = (w * 0.5, h * 0.5);
                                let radius = w.min(h) * 0.5 - 7.0;
                                // Tiny 1-bit alpha delta on the pre-settle frame guarantees one
                                // post-show layered commit after Win32 `SWP_ASYNCWINDOWPOS` settles.
                                let track = if settled {
                                    p.theme().border
                                } else {
                                    p.theme().border.alpha(0.99)
                                };
                                p.circle(center, radius, 6.0, track);

                                if let Some(val) = pct {
                                    let frac = (f32::from(val.min(100))) / 100.0;
                                    if frac > 0.0 {
                                        let start = -FRAC_PI_2;
                                        let end = start + TAU * frac.min(0.999);
                                        let mut arc = Path::new();
                                        arc.arc(center, radius, start, end);
                                        let color =
                                            Self::battery_color(pct, charge, p.theme().accent);
                                        p.stroke_path(
                                            &arc,
                                            StrokeStyle::new(6.0).cap(LineCap::Round),
                                            color,
                                        );
                                    }
                                }
                            });

                            let pct_text = match dev.percent {
                                Some(v) if dev.charge_state == ChargeState::Charging => {
                                    format!("{v}% 充电中")
                                }
                                Some(v) => format!("{v}%"),
                                None => "--".to_string(),
                            };
                            ui.heading(pct_text);
                            ui.text(&dev.display_name).truncate();
                            ui.text(Self::kind_label(dev.kind)).muted();
                        });
                    });
                });
            }
        });
    }

    fn render_bar_cards(&self, ui: &mut Ui<'_>) {
        ui.column().w_fill().gap(8).children(|ui| {
            for dev in &self.readings {
                ui.key(&dev.device_id, |ui| {
                    ui.card().w_fill().children(|ui| {
                        ui.column().w_fill().gap(6).children(|ui| {
                            ui.row().w_fill().items_center().children(|ui| {
                                ui.heading(&dev.display_name);
                                ui.spacer();
                                let pct_text = match dev.percent {
                                    Some(v) if dev.charge_state == ChargeState::Charging => {
                                        format!("{v}% 充电中")
                                    }
                                    Some(v) => format!("{v}%"),
                                    None => "--".to_string(),
                                };
                                ui.text(pct_text).mono();
                            });

                            let pct = dev.percent;
                            let charge = dev.charge_state;
                            let settled = self.layered_settled;
                            ui.canvas(316, 10).paint(move |p| {
                                let (w, h) = p.size();
                                let track = if settled {
                                    p.theme().border
                                } else {
                                    p.theme().border.alpha(0.99)
                                };
                                p.rounded(Rect::new(0.0, 0.0, w, h), h * 0.5, track);
                                if let Some(val) = pct {
                                    let fill_w = (w * (f32::from(val.min(100)) / 100.0)).max(h);
                                    let color = Self::battery_color(pct, charge, p.theme().accent);
                                    p.rounded(Rect::new(0.0, 0.0, fill_w, h), h * 0.5, color);
                                }
                            });
                        });
                    });
                });
            }
        });
    }

    fn render_settings(&mut self, ui: &mut Ui<'_>) {
        ui.column().fill().p(20).gap(14).children(|ui| {
            ui.title("设置");
            ui.form().children(|ui| {
                ui.field("外观主题").children(|ui| {
                    if ui
                        .select(&mut self.config.theme, &APPEARANCE_OPTIONS)
                        .changed()
                    {
                        ui.set_appearance(Self::to_appearance(self.config.theme));
                        self.last_applied_theme = Some(self.config.theme);
                    }
                });
                ui.field("主面板布局").children(|ui| {
                    ui.select(&mut self.config.layout, &LAYOUT_OPTIONS);
                });
                ui.field("托盘图标样式").children(|ui| {
                    ui.select(&mut self.config.tray_style, &TRAY_STYLE_OPTIONS);
                });
                ui.field("低电提醒阈值 (%)").children(|ui| {
                    let mut val = u32::from(self.config.low_battery_threshold);
                    if ui.slider(&mut val, 5..=40).changed() {
                        self.config.low_battery_threshold = val as u8;
                    }
                });
                ui.field("设备别名测试（中文 IME）").children(|ui| {
                    ui.text_input(&mut self.sample_alias)
                        .placeholder("输入自定义设备名称...");
                });
                ui.switch(&mut self.config.split_tray_icons, "鼠标/键盘独立托盘图标");
                ui.switch(&mut self.config.launch_at_startup, "开机自动启动");
            });

            ui.spacer();
            ui.row().w_fill().justify_end().children(|ui| {
                if ui.button("完成").primary().clicked() {
                    ui.close_window();
                }
            });
        });
    }
}

impl App for BatteryUiApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if ui.window() == Self::settings_window() {
            self.render_settings(ui);
        } else {
            self.render_popup(ui);
        }
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if app.windows().is_empty() {
            app.quit();
            return;
        }
        if std::mem::take(&mut self.initial_focus_pending)
            && app.windows().contains(&Window::MAIN)
        {
            app.focus_window(Window::MAIN);
        }
    }
}

/// Launch the interactive P0 CPUI popup + settings demo window.
pub fn run_demo(
    readings: Vec<BatteryReading>,
    config: AppConfig,
    opaque: bool,
) -> Result<(), cpui::Error> {
    let mut options = Options::new("设备电量")
        .size(380, 276)
        .resizable(false)
        .centered()
        .focused(true);
    if opaque {
        options = options.decorations(true).transparent(false);
    } else {
        options = options
            .decorations(false)
            .transparent(true)
            .always_on_top(true);
    }
    cpui::run(options, BatteryUiApp::new_live(readings, config, opaque))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::ConnectionKind;
    use cpui::{Context, Offscreen, Theme};

    fn sample_readings() -> Vec<BatteryReading> {
        vec![
            BatteryReading {
                device_id: "logi-046d-c547-slot1".into(),
                display_name: "罗技无线鼠标 (046D:C547)".into(),
                kind: DeviceKind::Mouse,
                connection: ConnectionKind::Receiver24G,
                percent: Some(84),
                charge_state: ChargeState::Discharging,
                voltage_mv: None,
                asleep: false,
                vendor_id: Some(0x046D),
                product_id: Some(0xC547),
                provider: "logitech_hidpp".into(),
                confirmed_at_unix: 1_766_300_000,
            },
            BatteryReading {
                device_id: "aula-3554-fa09".into(),
                display_name: "狼蛛无线键盘 (3554:FA09)".into(),
                kind: DeviceKind::Keyboard,
                connection: ConnectionKind::Receiver24G,
                percent: Some(62),
                charge_state: ChargeState::Charging,
                voltage_mv: None,
                asleep: false,
                vendor_id: Some(0x3554),
                product_id: Some(0xFA09),
                provider: "aula_by_fa09".into(),
                confirmed_at_unix: 1_766_300_000,
            },
        ]
    }

    #[test]
    fn p0_offscreen_transparent_hidpi_chinese_ring_and_idle_zero_redraw() {
        let mut target = Offscreen::new_transparent(360.0, 260.0, 2.0)
            .expect("transparent 200% DPI offscreen target should initialize");
        let mut ctx = Context::new(Theme::dark());
        let mut app = BatteryUiApp::new(sample_readings(), AppConfig::default());

        // Frame 1: Ring layout renders at 200% DPI (720x520) with transparent rounded corners
        let out1 = ctx.frame(&mut target, &mut app);
        assert!(out1.drawn, "first frame must draw");
        let snap = target.snapshot();
        assert_eq!((snap.width, snap.height), (720, 520));

        // Top-left pixel (0,0) lies outside rounded card -> alpha must be 0
        let corner_alpha = (snap.pixels[0] >> 24) & 0xFF;
        assert_eq!(corner_alpha, 0, "rounded transparent corner should preserve alpha=0");

        // Center pixel lies inside opaque surface -> alpha must be 255
        let center_idx = (snap.height as usize / 2) * (snap.width as usize) + (snap.width as usize / 2);
        let center_alpha = (snap.pixels[center_idx] >> 24) & 0xFF;
        assert_eq!(center_alpha, 255, "interior card pixel should be opaque");

        // Frame 2: Idle frame with unchanged state must have zero damaged area & no repaint request
        let out2 = ctx.frame(&mut target, &mut app);
        assert!(out2.drawn);
        assert_eq!(out2.damaged, 0.0, "unchanged idle frame must have 0 damaged pixels");
        assert!(!out2.repaint, "unchanged idle frame must not request continuous repaint");

        // Frame 3: Switching layout to Bar produces non-zero damaged area
        app.config.layout = PopupLayout::Bar;
        let out3 = ctx.frame(&mut target, &mut app);
        assert!(out3.drawn && out3.damaged > 0.0, "layout change must mark damaged region");
    }

    #[test]
    fn live_transparent_settle_commits_once_then_returns_to_idle() {
        let mut target = Offscreen::new_transparent(380.0, 276.0, 1.0)
            .expect("transparent offscreen target should initialize");
        let mut ctx = Context::new(Theme::dark());
        let mut app = BatteryUiApp::new_live(sample_readings(), AppConfig::default(), false);

        // Frame 1: pre-settle frame (timer pending)
        let out1 = ctx.frame(&mut target, &mut app);
        assert!(out1.drawn && out1.damaged > 0.0);
        assert!(!app.layered_settled);

        // Frame 2: settle deadline expires -> forces one non-zero damage commit for UpdateLayeredWindow
        app.layered_settle_at = Some(Instant::now() - Duration::from_millis(1));
        let out2 = ctx.frame(&mut target, &mut app);
        assert!(out2.drawn && out2.damaged > 0.0, "settle transition must commit a fresh layered frame");
        assert!(app.layered_settled);
        assert!(app.layered_settle_at.is_none());

        // Frame 3: idle frame back to zero damage and no repaint
        let out3 = ctx.frame(&mut target, &mut app);
        assert_eq!(out3.damaged, 0.0, "post-settle idle frame must have 0 damaged pixels");
        assert!(!out3.repaint, "post-settle idle frame must not keep repainting");
    }
}
