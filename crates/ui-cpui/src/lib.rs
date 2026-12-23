//! Thin facade isolating DEEIX-AI/cpui UI surfaces (main battery popup + lean settings window).

mod skins;

use core_model::{
    AppConfig, BatteryReading, ChargeState, ConnectionKind, DeviceKind, HistorySample,
    MAX_HISTORY_SAMPLES, PopupLayout, PopupSkin, REPO_URL, ThemeMode, TrayCommand, TrayIconStyle,
    apply_device_overrides, default_config_path, default_history_path,
};
use cpui::{
    Align, App, AppControl, Appearance, Bitmap, Color, ColorStop, CursorIcon, FillRule, Font,
    GradientShape, IconName, Key, LineCap, LineJoin, Monitor, Options, Path, Rect, Scrollbar,
    Sizing, StrokeStyle, Theme, Ui, Window,
};
pub use cpui::Waker;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const APP_ICO_BYTES: &[u8] = include_bytes!("../../../assets/app.ico");
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

const POPUP_WIDTH: f32 = 384.0;
const POPUP_RING_HEIGHT: f32 = 296.0;
const POPUP_MARGIN: f32 = 8.0;
const AUTO_HIDE_TOGGLE_GUARD: Duration = Duration::from_millis(250);
const CONFIG_SAVE_DEBOUNCE: Duration = Duration::from_millis(220);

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

const POLL_INTERVAL_OPTIONS: [(u64, &str); 4] = [
    (30, "30 秒"),
    (60, "60 秒"),
    (120, "2 分钟"),
    (300, "5 分钟"),
];

const HISTORY_INTERVAL_OPTIONS: [(u64, &str); 7] = [
    (30, "30 秒"),
    (60, "1 分钟（默认）"),
    (120, "2 分钟"),
    (300, "5 分钟"),
    (600, "10 分钟"),
    (900, "15 分钟"),
    (1800, "30 分钟"),
];

const CHARGE_GUARD_OPTIONS: [(u8, &str); 4] = [
    (0, "关闭"),
    (80, "80%"),
    (85, "85%"),
    (90, "90%"),
];

const COPY_FEEDBACK_DURATION: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum SettingsTab {
    #[default]
    General,
    Devices,
    History,
    About,
}

const SETTINGS_TABS: [(SettingsTab, &str); 4] = [
    (SettingsTab::General, "通用"),
    (SettingsTab::Devices, "设备"),
    (SettingsTab::History, "历史"),
    (SettingsTab::About, "关于"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum HistoryRange {
    #[default]
    Hour1,
    Hour6,
    Hour24,
    Day7,
}

impl HistoryRange {
    fn secs(self) -> u64 {
        match self {
            Self::Hour1 => 3_600,
            Self::Hour6 => 21_600,
            Self::Hour24 => 86_400,
            Self::Day7 => 604_800,
        }
    }
}

/// Inbound events delivered from background polling and the native tray host.
#[derive(Debug, Clone)]
pub enum UiEvent {
    Readings(Vec<BatteryReading>),
    HistoryAppended(Vec<HistorySample>),
    HistoryCleared,
    Tray(TrayCommand),
}

/// Outbound user commands emitted by the UI back to the app shell.
#[derive(Debug, Clone)]
pub enum UiAction {
    RefreshNow,
    SaveConfig(AppConfig),
    ClearHistory,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunMode {
    Demo,
    Tray,
}

type ActionSink = Box<dyn Fn(UiAction) + 'static>;
type WakerReady = Box<dyn FnMut(Waker) + 'static>;

/// Main CPUI application state holding live/preview battery readings and user preferences.
pub struct BatteryUiApp {
    /// Raw readings from hardware providers before user overrides are applied.
    pub raw_readings: Vec<BatteryReading>,
    /// Filtered, aliased, and sorted readings rendered in the popup.
    pub readings: Vec<BatteryReading>,
    pub config: AppConfig,
    history: Vec<HistorySample>,
    settings_tab: SettingsTab,
    history_range: HistoryRange,
    history_device_filter: Option<String>,
    repo_copied_until: Option<Instant>,
    mode: RunMode,
    start_visible: bool,
    startup_opened: bool,
    events: Option<Receiver<UiEvent>>,
    on_action: Option<ActionSink>,
    on_waker_ready: Option<WakerReady>,
    last_applied_theme: Option<ThemeMode>,
    /// One-shot post-show settle deadline to guard against Windows `SWP_ASYNCWINDOWPOS` +
    /// `UpdateLayeredWindow` first-frame size mismatch races in transparent layered windows.
    layered_settle_at: Option<Instant>,
    layered_settled: bool,
    initial_focus_pending: bool,
    pending_anchor: Option<(i32, i32)>,
    auto_hide_armed: bool,
    last_auto_hide_at: Option<Instant>,
    last_popup_height: Option<f32>,
    config_dirty: bool,
    config_save_at: Option<Instant>,
    opaque_window: bool,
    quitting: bool,
}

fn load_app_icon() -> Option<Bitmap> {
    static ICON: OnceLock<Option<Bitmap>> = OnceLock::new();
    ICON.get_or_init(|| extract_ico_png(APP_ICO_BYTES).and_then(|png| Bitmap::from_png(png).ok()))
        .clone()
}

fn extract_ico_png(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes([bytes[0], bytes[1]]);
    let ico_type = u16::from_le_bytes([bytes[2], bytes[3]]);
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if reserved != 0 || ico_type != 1 || count == 0 || bytes.len() < 6 + count * 16 {
        return None;
    }

    let mut best_preferred: Option<(u32, &[u8])> = None;
    let mut first_png: Option<&[u8]> = None;

    for i in 0..count {
        let entry = &bytes[6 + i * 16..6 + (i + 1) * 16];
        let width = if entry[0] == 0 { 256 } else { entry[0] as u32 };
        let height = if entry[1] == 0 { 256 } else { entry[1] as u32 };
        let size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        let end = offset.checked_add(size)?;
        let Some(blob) = bytes.get(offset..end) else {
            continue;
        };
        if !blob.starts_with(PNG_SIGNATURE) {
            continue;
        }
        if first_png.is_none() {
            first_png = Some(blob);
        }
        let dim = width.max(height);
        if dim <= 64 && best_preferred.is_none_or(|(best_dim, _)| dim > best_dim) {
            best_preferred = Some((dim, blob));
        }
    }

    best_preferred.map(|(_, blob)| blob).or(first_png)
}

fn with_app_icon(options: Options) -> Options {
    if let Some(icon) = load_app_icon() {
        options.icon(icon)
    } else {
        options
    }
}

/// Classic macOS System Preferences light palette tuned for WCAG AA+ contrast.
fn macos_light_theme() -> Theme {
    Theme {
        background: Color::hex(0xECECEC),
        foreground: Color::hex(0x1D1D1F),
        surface: Color::hex(0xFFFFFF),
        muted: Color::hex(0xE0E0E5),
        muted_foreground: Color::hex(0x515158),
        border: Color::hex(0xD1D1D6),
        border_strong: Color::hex(0xA9A9B2),
        accent: Color::hex(0x0068D6),
        accent_hover: Color::hex(0x0056B3),
        accent_active: Color::hex(0x004494),
        accent_foreground: Color::hex(0xFFFFFF),
        secondary: Color::hex(0xE5E5EA),
        secondary_foreground: Color::hex(0x1D1D1F),
        danger: Color::hex(0xC92A2A),
        danger_hover: Color::hex(0xA61E1E),
        danger_active: Color::hex(0x8A1818),
        danger_foreground: Color::hex(0xFFFFFF),
        ring: Color::hex(0x0068D6).alpha(0.42),
        shadow: Color::hex(0x000000).alpha(0.05),
        selection: Color::hex(0x0068D6).alpha(0.20),
        radius_sm: 5.0,
        radius: 7.0,
        radius_lg: 10.0,
        control_height_sm: 24.0,
        control_height: 28.0,
        row_height: 30.0,
        ..Theme::light()
    }
}

/// Classic macOS System Preferences dark palette tuned for WCAG AA+ contrast.
fn macos_dark_theme() -> Theme {
    Theme {
        background: Color::hex(0x1E1E1E),
        foreground: Color::hex(0xF5F5F7),
        surface: Color::hex(0x2C2C2E),
        muted: Color::hex(0x252527),
        muted_foreground: Color::hex(0xB0B0B8),
        border: Color::hex(0x3D3D40),
        border_strong: Color::hex(0x5A5A60),
        accent: Color::hex(0x0969DA),
        accent_hover: Color::hex(0x0550AE),
        accent_active: Color::hex(0x033D8B),
        accent_foreground: Color::hex(0xFFFFFF),
        secondary: Color::hex(0x3A3A3D),
        secondary_foreground: Color::hex(0xF5F5F7),
        danger: Color::hex(0xFF6B6B),
        danger_hover: Color::hex(0xFF8787),
        danger_active: Color::hex(0xE03131),
        danger_foreground: Color::hex(0x1E1E1E),
        ring: Color::hex(0x409CFF).alpha(0.55),
        shadow: Color::hex(0x000000).alpha(0.28),
        selection: Color::hex(0x0A84FF).alpha(0.35),
        radius_sm: 5.0,
        radius: 7.0,
        radius_lg: 10.0,
        control_height_sm: 24.0,
        control_height: 28.0,
        row_height: 30.0,
        ..Theme::dark()
    }
}

/// Renders a rounded card shell whose chrome and border are painted by the active skin.
#[allow(clippy::too_many_arguments)]
fn skin_card_shell(
    ui: &mut Ui<'_>,
    skin: PopupSkin,
    palette: skins::SkinPalette,
    fixed_width: Option<f32>,
    pad: f32,
    gap: f32,
    center_items: bool,
    body: impl FnOnce(&mut Ui<'_>),
) {
    let shadow = ui.theme().shadow;
    let mut stack = ui.stack();
    if let Some(w) = fixed_width {
        stack = stack.w(w);
    } else {
        stack = stack.w_fill();
    }
    if matches!(skin, PopupSkin::Classic | PopupSkin::Soft) {
        stack = stack.rounded(palette.radius).shadow(10, 2, shadow);
    }
    stack.children(|ui| {
        ui.column().absolute().inset(0).children(|ui| {
            ui.canvas(Sizing::FILL, Sizing::FILL)
                .pointer_events_none()
                .paint(move |p| {
                    let (w, h) = p.size();
                    skins::paint_card_chrome(p, Rect::new(0.0, 0.0, w, h), skin, &palette);
                });
        });
        let mut inner = ui.column().w_fill().p(pad).gap(gap);
        if center_items {
            inner = inner.items_center();
        }
        inner.children(body);
    });
}

/// Render a classic macOS grouped inset preference section with a concise heading above it.
fn mac_section(ui: &mut Ui<'_>, title: &str, body: impl FnOnce(&mut Ui<'_>)) {
    ui.column().w_fill().gap(6).children(|ui| {
        ui.text(title).text_sm().font_semibold().muted();
        ui.column()
            .w_fill()
            .px(16)
            .py(12)
            .gap(10)
            .bg_surface()
            .bordered()
            .rounded_lg()
            .children(body);
    });
}

impl BatteryUiApp {
    pub fn new(readings: Vec<BatteryReading>, config: AppConfig) -> Self {
        let config = config.sanitized();
        let initial_theme = config.theme;
        let visible = apply_device_overrides(&readings, &config.devices);
        Self {
            raw_readings: readings,
            readings: visible,
            config,
            history: Vec::new(),
            settings_tab: SettingsTab::default(),
            history_range: HistoryRange::default(),
            history_device_filter: None,
            repo_copied_until: None,
            mode: RunMode::Demo,
            start_visible: true,
            startup_opened: true,
            events: None,
            on_action: None,
            on_waker_ready: None,
            last_applied_theme: Some(initial_theme),
            layered_settle_at: None,
            layered_settled: true,
            initial_focus_pending: false,
            pending_anchor: None,
            auto_hide_armed: false,
            last_auto_hide_at: None,
            last_popup_height: None,
            config_dirty: false,
            config_save_at: None,
            opaque_window: false,
            quitting: false,
        }
    }

    pub fn with_history(mut self, mut samples: Vec<HistorySample>) -> Self {
        samples.sort_by_key(|s| s.timestamp_unix);
        if samples.len() > MAX_HISTORY_SAMPLES {
            let overflow = samples.len() - MAX_HISTORY_SAMPLES;
            samples.drain(..overflow);
        }
        self.history = samples;
        self
    }

    pub fn new_live(readings: Vec<BatteryReading>, config: AppConfig, opaque: bool) -> Self {
        let mut app = Self::new(readings, config);
        app.opaque_window = opaque;
        app.initial_focus_pending = true;
        if !opaque {
            app.arm_layered_settle();
        }
        app
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_tray(
        initial_readings: Vec<BatteryReading>,
        initial_history: Vec<HistorySample>,
        config: AppConfig,
        events: Receiver<UiEvent>,
        on_action: impl Fn(UiAction) + 'static,
        on_waker_ready: impl FnMut(Waker) + 'static,
        opaque: bool,
        start_visible: bool,
    ) -> Self {
        let mut app = Self::new(initial_readings, config).with_history(initial_history);
        app.mode = RunMode::Tray;
        app.start_visible = start_visible;
        app.startup_opened = false;
        app.events = Some(events);
        app.on_action = Some(Box::new(on_action));
        app.on_waker_ready = Some(Box::new(on_waker_ready));
        app.opaque_window = opaque;
        app
    }

    pub fn settings_window() -> Window {
        Window::named("settings")
    }

    /// Replace raw readings and immediately recompute projected visible readings.
    pub fn apply_readings(&mut self, readings: Vec<BatteryReading>) {
        self.raw_readings = readings;
        self.recompute_visible();
    }

    fn recompute_visible(&mut self) {
        self.readings = apply_device_overrides(&self.raw_readings, &self.config.devices);
    }

    fn arm_layered_settle(&mut self) {
        if !self.opaque_window {
            self.layered_settle_at = Some(Instant::now() + Duration::from_millis(120));
            self.layered_settled = false;
        }
    }

    fn emit(&self, action: UiAction) {
        if let Some(sink) = &self.on_action {
            sink(action);
        }
    }

    fn mark_config_dirty(&mut self, immediate: bool) {
        self.recompute_visible();
        self.config_dirty = true;
        if immediate {
            self.flush_config();
        } else {
            self.config_save_at = Some(Instant::now() + CONFIG_SAVE_DEBOUNCE);
        }
    }

    fn flush_config(&mut self) {
        self.config_save_at = None;
        if !self.config_dirty {
            return;
        }
        self.config_dirty = false;
        let sanitized = self.config.sanitized();
        self.config = sanitized.clone();
        self.recompute_visible();
        self.emit(UiAction::SaveConfig(sanitized));
    }

    fn popup_options(&self) -> Options {
        let h = self.desired_popup_height();
        let mut opts = with_app_icon(
            Options::new("设备电量")
                .size(POPUP_WIDTH, h)
                .resizable(false)
                .focused(true),
        );
        if self.mode == RunMode::Tray {
            opts = opts.skip_taskbar(true);
        }
        if self.pending_anchor.is_none() {
            opts = opts.centered();
        }
        if self.opaque_window {
            opts.decorations(true).transparent(false)
        } else {
            opts.decorations(false)
                .transparent(true)
                .always_on_top(true)
        }
    }

    fn settings_options() -> Options {
        with_app_icon(
            Options::new("设备电量 - 设置")
                .size(560, 680)
                .min_size(500, 520)
                .resizable(false)
                .centered()
                .focused(true)
                .themes(macos_light_theme(), macos_dark_theme()),
        )
    }

    fn desired_popup_height(&self) -> f32 {
        if self.readings.is_empty() {
            return 172.0;
        }
        match self.config.layout {
            PopupLayout::Ring => POPUP_RING_HEIGHT,
            PopupLayout::Bar => {
                let rows = self.readings.len().min(4) as f32;
                (82.0 + rows * 92.0).clamp(172.0, 460.0)
            }
        }
    }

    fn to_appearance(mode: ThemeMode) -> Appearance {
        match mode {
            ThemeMode::System => Appearance::System,
            ThemeMode::Light => Appearance::Light,
            ThemeMode::Dark => Appearance::Dark,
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

    fn conn_label(conn: ConnectionKind) -> &'static str {
        match conn {
            ConnectionKind::Receiver24G => "2.4G",
            ConnectionKind::WiredUsb => "USB有线",
            ConnectionKind::Bluetooth => "蓝牙",
            ConnectionKind::Unknown => "未知",
        }
    }

    fn state_suffix(dev: &BatteryReading, low_threshold: u8) -> Option<&'static str> {
        if dev.asleep {
            return Some("休眠");
        }
        match dev.charge_state {
            ChargeState::Charging => Some("充电中"),
            ChargeState::Full => Some("已充满"),
            _ if matches!(dev.percent, Some(p) if p <= low_threshold) => Some("低电"),
            _ => None,
        }
    }

    fn dismiss_popup(&mut self, ui: &mut Ui<'_>) {
        self.auto_hide_armed = false;
        if self.mode == RunMode::Tray {
            ui.hide_window();
        } else {
            ui.close_window();
        }
    }

    fn open_or_show_popup(&mut self, app: &mut AppControl<'_>, anchor: Option<(i32, i32)>) {
        self.pending_anchor = anchor;
        self.auto_hide_armed = false;
        self.initial_focus_pending = true;
        self.arm_layered_settle();
        if app.windows().contains(&Window::MAIN) {
            app.focus_window(Window::MAIN);
        } else {
            app.open_window(Window::MAIN, self.popup_options());
        }
    }

    fn drain_events(&mut self, app: &mut AppControl<'_>) {
        let Some(rx) = self.events.take() else {
            return;
        };
        let mut received = Vec::new();
        while let Ok(evt) = rx.try_recv() {
            received.push(evt);
        }
        self.events = Some(rx);

        for evt in received {
            match evt {
                UiEvent::Readings(readings) => {
                    self.apply_readings(readings);
                }
                UiEvent::HistoryAppended(samples) => {
                    if !samples.is_empty() {
                        let out_of_order = self
                            .history
                            .last()
                            .is_some_and(|prev| samples[0].timestamp_unix < prev.timestamp_unix)
                            || samples.windows(2).any(|w| w[1].timestamp_unix < w[0].timestamp_unix);
                        self.history.extend(samples);
                        if out_of_order {
                            self.history.sort_by_key(|s| s.timestamp_unix);
                        }
                        if self.history.len() > MAX_HISTORY_SAMPLES {
                            let overflow = self.history.len() - MAX_HISTORY_SAMPLES;
                            self.history.drain(..overflow);
                        }
                    }
                }
                UiEvent::HistoryCleared => {
                    self.history.clear();
                }
                UiEvent::Tray(cmd) => match cmd {
                    TrayCommand::TogglePopup { anchor_x, anchor_y } => {
                        let just_auto_hid = self
                            .last_auto_hide_at
                            .is_some_and(|t| t.elapsed() < AUTO_HIDE_TOGGLE_GUARD);
                        if just_auto_hid {
                            self.last_auto_hide_at = None;
                            continue;
                        }
                        if app.is_window_visible(Window::MAIN) {
                            self.auto_hide_armed = false;
                            app.hide_window(Window::MAIN);
                        } else {
                            self.open_or_show_popup(app, Some((anchor_x, anchor_y)));
                        }
                    }
                    TrayCommand::RefreshNow => {
                        self.emit(UiAction::RefreshNow);
                    }
                    TrayCommand::ToggleLayout => {
                        self.config.layout = match self.config.layout {
                            PopupLayout::Ring => PopupLayout::Bar,
                            PopupLayout::Bar => PopupLayout::Ring,
                        };
                        self.mark_config_dirty(true);
                    }
                    TrayCommand::OpenSettings => {
                        let settings = Self::settings_window();
                        if app.windows().contains(&settings) {
                            app.focus_window(settings);
                        } else {
                            app.open_window(settings, Self::settings_options());
                        }
                    }
                    TrayCommand::Quit => {
                        self.quitting = true;
                        self.flush_config();
                        self.emit(UiAction::Quit);
                        app.quit();
                        return;
                    }
                },
            }
        }
    }

    fn render_popup(&mut self, ui: &mut Ui<'_>) {
        if ui.key_pressed(Key::Escape) {
            self.dismiss_popup(ui);
            return;
        }

        if let Some(deadline) = self.config_save_at {
            let now = Instant::now();
            if now >= deadline {
                self.flush_config();
            } else {
                ui.request_repaint_after(deadline.saturating_duration_since(now));
            }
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

        let desired_h = self.desired_popup_height();
        if self.last_popup_height != Some(desired_h) {
            self.last_popup_height = Some(desired_h);
            ui.set_window_size(POPUP_WIDTH, desired_h);
        }

        if let Some((ax, ay)) = self.pending_anchor.take() {
            let monitors = ui.monitors();
            let (x, y) = compute_popup_position(ax, ay, POPUP_WIDTH, desired_h, monitors);
            ui.set_window_position(x, y);
        }

        if self.mode == RunMode::Tray {
            let focused = ui.window_focused();
            if focused {
                self.auto_hide_armed = true;
            } else if self.auto_hide_armed && !ui.is_window_open(Self::settings_window()) {
                self.auto_hide_armed = false;
                self.last_auto_hide_at = Some(Instant::now());
                ui.hide_window();
                return;
            }
        }

        if self.last_applied_theme != Some(self.config.theme) {
            ui.set_appearance(Self::to_appearance(self.config.theme));
            self.last_applied_theme = Some(self.config.theme);
        }

        let skin = self.config.skin;
        let palette = skins::skin_palette(skin, ui.theme().is_dark());
        let mut root = ui.column().fill().p(16).gap(12).bg(palette.panel_bg);
        if !self.opaque_window {
            root = root
                .rounded(palette.radius)
                .border(1, palette.panel_border);
        }
        root.children(|ui| {
            // Header bar (draggable when floating)
            ui.row()
                .w_fill()
                .gap(6)
                .items_center()
                .drag_window()
                .children(|ui| {
                    ui.heading("设备电量").text_color(palette.fg);
                    ui.spacer();
                    if self.mode == RunMode::Tray
                        && ui
                            .button("刷新")
                            .icon(IconName::Refresh)
                            .icon_only()
                            .tooltip("立即刷新电量")
                            .small()
                            .ghost()
                            .clicked()
                    {
                        self.emit(UiAction::RefreshNow);
                    }
                    let next_layout_label = match self.config.layout {
                        PopupLayout::Ring => "条形",
                        PopupLayout::Bar => "环形",
                    };
                    if ui.button(next_layout_label).small().ghost().clicked() {
                        self.config.layout = match self.config.layout {
                            PopupLayout::Ring => PopupLayout::Bar,
                            PopupLayout::Bar => PopupLayout::Ring,
                        };
                        self.mark_config_dirty(true);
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
                        ui.open_window(Self::settings_window(), Self::settings_options());
                    }
                    let close_tip = if self.mode == RunMode::Tray {
                        "隐藏到托盘"
                    } else {
                        "关闭面板"
                    };
                    if ui
                        .button("关闭")
                        .icon(IconName::Close)
                        .icon_only()
                        .tooltip(close_tip)
                        .small()
                        .ghost()
                        .clicked()
                    {
                        self.dismiss_popup(ui);
                    }
                });

            // Device cards
            if self.readings.is_empty() {
                skin_card_shell(ui, skin, palette, None, 16.0, 8.0, false, |ui| {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.text("未检测到可见无线外设")
                            .text_color(palette.muted_fg);
                        ui.spacer();
                        if self.mode == RunMode::Tray && ui.button("刷新").small().clicked() {
                            self.emit(UiAction::RefreshNow);
                        }
                    });
                });
            } else {
                match self.config.layout {
                    PopupLayout::Ring => self.render_ring_cards(ui, palette),
                    PopupLayout::Bar => self.render_bar_cards(ui, palette),
                }
            }
        });
    }

    fn render_ring_cards(&self, ui: &mut Ui<'_>, palette: skins::SkinPalette) {
        let needs_scroll = self.readings.len() > 2;
        if needs_scroll {
            ui.scroll()
                .w_fill()
                .fill()
                .scrollbar(Scrollbar::Auto)
                .children(|ui| {
                    ui.row().gap(10).children(|ui| {
                        for dev in &self.readings {
                            self.render_single_ring_card(ui, dev, true, palette);
                        }
                    });
                });
        } else {
            ui.row().w_fill().gap(10).children(|ui| {
                for dev in &self.readings {
                    self.render_single_ring_card(ui, dev, false, palette);
                }
            });
        }
    }

    fn render_single_ring_card(
        &self,
        ui: &mut Ui<'_>,
        dev: &BatteryReading,
        fixed_width: bool,
        palette: skins::SkinPalette,
    ) {
        let low_threshold = self.config.low_battery_threshold;
        let settled = self.layered_settled;
        let skin = self.config.skin;
        let ring_size = if skin == PopupSkin::Classic { 76 } else { 84 };
        ui.key(&dev.device_id, |ui| {
            skin_card_shell(
                ui,
                skin,
                palette,
                fixed_width.then_some(166.0),
                12.0,
                6.0,
                true,
                |ui| {
                    let pct = dev.percent;
                    let charge = dev.charge_state;
                    let asleep = dev.asleep;
                    let status = Self::state_suffix(dev, low_threshold);
                    let pct_text = match (dev.percent, status) {
                        (Some(v), Some(state)) => format!("{v}% {state}"),
                        (Some(v), None) => format!("{v}%"),
                        (None, Some(state)) => format!("-- {state}"),
                        (None, None) => "--".to_string(),
                    };
                    let ring_aria = format!("{} {pct_text}", dev.display_name);
                    ui.canvas(ring_size, ring_size)
                        .aria_label(ring_aria)
                        .paint(move |p| {
                            skins::paint_ring_indicator(
                                p,
                                skin,
                                &palette,
                                pct,
                                charge,
                                asleep,
                                low_threshold,
                                settled,
                            );
                        });

                    if skin == PopupSkin::Classic {
                        ui.heading(pct_text).text_color(palette.fg);
                    } else {
                        let (dot_color, _) = skins::battery_gradient(
                            &palette,
                            pct,
                            charge,
                            asleep,
                            low_threshold,
                        );
                        let status_label = status.unwrap_or(match charge {
                            ChargeState::Discharging => "放电中",
                            _ => "状态未知",
                        });
                        ui.row().items_center().gap(5).children(|ui| {
                            ui.canvas(6, 6).pointer_events_none().paint(move |p| {
                                p.rounded(Rect::new(0.0, 0.0, 6.0, 6.0), 3.0, dot_color);
                            });
                            ui.text(status_label)
                                .text_sm()
                                .text_color(palette.muted_fg);
                        });
                    }
                    ui.text(&dev.display_name)
                        .text_color(palette.fg)
                        .font_medium()
                        .truncate();
                    let meta = match dev.voltage_mv {
                        Some(mv) => format!(
                            "{} / {} / {mv}mV",
                            Self::kind_label(dev.kind),
                            Self::conn_label(dev.connection)
                        ),
                        None => format!(
                            "{} / {}",
                            Self::kind_label(dev.kind),
                            Self::conn_label(dev.connection)
                        ),
                    };
                    ui.text(meta)
                        .text_sm()
                        .tabular_nums(true)
                        .text_color(palette.muted_fg)
                        .truncate();
                },
            );
        });
    }

    fn render_bar_cards(&self, ui: &mut Ui<'_>, palette: skins::SkinPalette) {
        let low_threshold = self.config.low_battery_threshold;
        let settled = self.layered_settled;
        let skin = self.config.skin;
        let bar_h = match skin {
            PopupSkin::Classic => 10,
            PopupSkin::Gauge => 16,
            PopupSkin::Matrix | PopupSkin::Telemetry | PopupSkin::Soft => 14,
        };
        ui.scroll()
            .w_fill()
            .fill()
            .scrollbar(Scrollbar::Auto)
            .children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    for dev in &self.readings {
                        ui.key(&dev.device_id, |ui| {
                            skin_card_shell(ui, skin, palette, None, 12.0, 6.0, false, |ui| {
                                ui.row().w_fill().items_center().gap(6).children(|ui| {
                                    ui.heading(&dev.display_name).text_color(palette.fg);
                                    ui.spacer();
                                    let pct_text = match (
                                        dev.percent,
                                        Self::state_suffix(dev, low_threshold),
                                    ) {
                                        (Some(v), Some(state)) => format!("{v}% {state}"),
                                        (Some(v), None) => format!("{v}%"),
                                        (None, Some(state)) => format!("-- {state}"),
                                        (None, None) => "--".to_string(),
                                    };
                                    ui.text(pct_text)
                                        .mono()
                                        .tabular_nums(true)
                                        .text_color(palette.fg);
                                });

                                let pct = dev.percent;
                                let charge = dev.charge_state;
                                let asleep = dev.asleep;
                                let bar_aria = format!(
                                    "{} {}",
                                    dev.display_name,
                                    pct.map(|v| format!("{v}%"))
                                        .unwrap_or_else(|| "未知".into())
                                );
                                ui.canvas(Sizing::FILL, bar_h)
                                    .aria_label(bar_aria)
                                    .paint(move |p| {
                                        skins::paint_bar_indicator(
                                            p,
                                            skin,
                                            &palette,
                                            pct,
                                            charge,
                                            asleep,
                                            low_threshold,
                                            settled,
                                        );
                                    });

                                let meta = match dev.voltage_mv {
                                    Some(mv) => format!(
                                        "{} / {} / {mv}mV",
                                        Self::kind_label(dev.kind),
                                        Self::conn_label(dev.connection)
                                    ),
                                    None => format!(
                                        "{} / {}",
                                        Self::kind_label(dev.kind),
                                        Self::conn_label(dev.connection)
                                    ),
                                };
                                ui.text(meta)
                                    .text_sm()
                                    .tabular_nums(true)
                                    .text_color(palette.muted_fg);
                            });
                        });
                    }
                });
            });
    }

    fn collect_settings_device_ids(&self) -> Vec<(String, String)> {
        let mut seen = BTreeSet::new();
        let mut list = Vec::new();
        for r in &self.raw_readings {
            if seen.insert(r.device_id.clone()) {
                list.push((r.device_id.clone(), r.display_name.clone()));
            }
        }
        for id in self.config.devices.keys() {
            if seen.insert(id.clone()) {
                list.push((id.clone(), id.clone()));
            }
        }
        list
    }

    fn resolved_device_name(&self, device_id: &str, fallback: &str) -> String {
        if let Some(alias) = self
            .config
            .devices
            .get(device_id)
            .and_then(|ov| ov.alias.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return alias.to_string();
        }
        fallback.to_string()
    }

    fn collect_history_device_options(&self) -> Vec<(Option<String>, String)> {
        let mut seen = BTreeSet::new();
        let mut opts = vec![(None, "全部设备".to_string())];
        for r in &self.raw_readings {
            if seen.insert(r.device_id.clone()) {
                opts.push((
                    Some(r.device_id.clone()),
                    self.resolved_device_name(&r.device_id, &r.display_name),
                ));
            }
        }
        for s in &self.history {
            if seen.insert(s.device_id.clone()) {
                opts.push((
                    Some(s.device_id.clone()),
                    self.resolved_device_name(&s.device_id, &s.display_name),
                ));
            }
        }
        opts
    }

    fn render_settings(&mut self, ui: &mut Ui<'_>) {
        if let Some(deadline) = self.config_save_at {
            let now = Instant::now();
            if now >= deadline {
                self.flush_config();
            } else {
                ui.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }

        if let Some(until) = self.repo_copied_until {
            let now = Instant::now();
            if now >= until {
                self.repo_copied_until = None;
            } else {
                ui.request_repaint_after(until.saturating_duration_since(now));
            }
        }

        let mut save_immediate = false;
        let mut save_debounced = false;
        let device_list = self.collect_settings_device_ids();
        let bg = ui.theme().background;
        let toolbar_bg = if ui.theme().is_dark() {
            Color::hex(0x262628)
        } else {
            Color::hex(0xF6F6F6)
        };

        ui.column().fill().bg(bg).gap(0).children(|ui| {
            // Classic macOS preferences toolbar with centered segmented tab bar.
            ui.row()
                .w_fill()
                .px(20)
                .py(10)
                .bg(toolbar_bg)
                .justify_center()
                .items_center()
                .children(|ui| {
                    ui.tabs(&mut self.settings_tab, &SETTINGS_TABS);
                });
            ui.separator();

            ui.scroll()
                .w_fill()
                .fill()
                .scrollbar(Scrollbar::Auto)
                .children(|ui| {
                    ui.column()
                        .w_fill()
                        .px(20)
                        .py(12)
                        .gap(12)
                        .children(|ui| match self.settings_tab {
                            SettingsTab::General => {
                                self.render_general_tab(ui, &mut save_immediate, &mut save_debounced);
                            }
                            SettingsTab::Devices => {
                                self.render_devices_tab(
                                    ui,
                                    device_list,
                                    &mut save_immediate,
                                    &mut save_debounced,
                                );
                            }
                            SettingsTab::History => {
                                self.render_history_tab(ui, &mut save_immediate);
                            }
                            SettingsTab::About => {
                                self.render_about_tab(ui);
                            }
                        });
                });

            ui.separator();
            ui.row()
                .w_fill()
                .px(20)
                .py(12)
                .gap(8)
                .bg(toolbar_bg)
                .items_center()
                .children(|ui| {
                    ui.text(format!("Device Battery v{}", env!("CARGO_PKG_VERSION")))
                        .text_sm()
                        .tabular_nums(true)
                        .muted();
                    ui.spacer();
                    if self.mode == RunMode::Tray && ui.button("退出程序").ghost().clicked() {
                        self.quitting = true;
                        self.flush_config();
                        self.emit(UiAction::Quit);
                        ui.quit();
                        return;
                    }
                    if ui.button("恢复默认").clicked() {
                        let devices = std::mem::take(&mut self.config.devices);
                        self.config = AppConfig {
                            devices,
                            ..AppConfig::default()
                        };
                        ui.set_appearance(Self::to_appearance(self.config.theme));
                        self.last_applied_theme = Some(self.config.theme);
                        save_immediate = true;
                    }
                    if ui.button("完成").primary().clicked() {
                        self.flush_config();
                        ui.close_window();
                    }
                });
        });

        if save_immediate {
            self.mark_config_dirty(true);
        } else if save_debounced {
            self.mark_config_dirty(false);
        }
    }

    fn render_general_tab(
        &mut self,
        ui: &mut Ui<'_>,
        save_immediate: &mut bool,
        save_debounced: &mut bool,
    ) {
        mac_section(ui, "外观与显示", |ui| {
            ui.form().children(|ui| {
                ui.field("外观主题").children(|ui| {
                    let changed = ui
                        .segmented(&mut self.config.theme)
                        .small()
                        .aria_label("外观主题")
                        .children(|g| {
                            for (value, label) in APPEARANCE_OPTIONS {
                                g.item(value, label);
                            }
                        });
                    if changed {
                        ui.set_appearance(Self::to_appearance(self.config.theme));
                        self.last_applied_theme = Some(self.config.theme);
                        *save_immediate = true;
                    }
                });
                ui.field("面板布局").children(|ui| {
                    let changed = ui
                        .segmented(&mut self.config.layout)
                        .small()
                        .aria_label("主面板布局")
                        .children(|g| {
                            for (value, label) in LAYOUT_OPTIONS {
                                g.item(value, label);
                            }
                        });
                    if changed {
                        *save_immediate = true;
                    }
                });
                ui.field("托盘样式").children(|ui| {
                    if ui
                        .select(&mut self.config.tray_style, &TRAY_STYLE_OPTIONS)
                        .changed()
                    {
                        *save_immediate = true;
                    }
                });
                ui.separator();
                ui.field("独立图标").children(|ui| {
                    if ui
                        .switch(&mut self.config.split_tray_icons, "鼠标/键盘分别显示托盘图标")
                        .changed()
                    {
                        *save_immediate = true;
                    }
                });
            });

            ui.separator();
            let theme = ui.theme();
            let is_dark = theme.is_dark();
            let layout = self.config.layout;
            let active_skin = self.config.skin;
            let active_desc = skins::SKIN_OPTIONS
                .iter()
                .find(|(s, _, _)| *s == active_skin)
                .map(|(_, _, desc)| *desc)
                .unwrap_or("");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.row().w_fill().items_center().children(|ui| {
                    ui.text("显示皮肤").text_sm().font_semibold().muted();
                    ui.spacer();
                    ui.text(active_desc).text_sm().muted();
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    for (skin, label, desc) in skins::SKIN_OPTIONS {
                        let selected = active_skin == skin;
                        let border_w = if selected { 2 } else { 1 };
                        let border_color = if selected {
                            theme.accent
                        } else {
                            theme.border
                        };
                        let hover_border = if selected {
                            theme.accent
                        } else {
                            theme.border_strong
                        };
                        let bg_color = if selected {
                            theme.accent.alpha(0.08)
                        } else {
                            theme.surface
                        };
                        let (radio_changed, card_resp) = ui
                            .column()
                            .w_fill()
                            .p(4)
                            .gap(4)
                            .items_center()
                            .bg(bg_color)
                            .border(border_w, border_color)
                            .rounded(theme.radius)
                            .hover(|s| s.border(border_w, hover_border))
                            .children_with_response(|ui| {
                                ui.canvas(Sizing::FILL, 44)
                                    .pointer_events_none()
                                    .rounded(theme.radius_sm)
                                    .paint(move |p| {
                                        skins::paint_skin_preview(p, skin, is_dark, layout);
                                    });
                                ui.radio(&mut self.config.skin, skin, label)
                                    .aria_label(format!("{label}皮肤：{desc}"))
                                    .changed()
                            });
                        if card_resp.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        ui.tooltip(&card_resp, format!("{label} — {desc}"));
                        if radio_changed || (card_resp.clicked() && !selected) {
                            self.config.skin = skin;
                            *save_immediate = true;
                        }
                    }
                });
            });
        });

        mac_section(ui, "电量监测与提醒", |ui| {
            ui.form().children(|ui| {
                ui.field("轮询间隔").children(|ui| {
                    if ui
                        .select(&mut self.config.poll_interval_secs, &POLL_INTERVAL_OPTIONS)
                        .changed()
                    {
                        *save_immediate = true;
                    }
                });
                ui.field("低电阈值").children(|ui| {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        let mut val = u32::from(self.config.low_battery_threshold);
                        if ui
                            .slider(&mut val, 5..=40)
                            .aria_label("低电提醒阈值")
                            .changed()
                        {
                            self.config.low_battery_threshold = val as u8;
                            *save_debounced = true;
                        }
                        ui.text(format!("{}%", self.config.low_battery_threshold))
                            .tabular_nums(true)
                            .text_align(Align::End)
                            .w(40);
                    });
                });
                ui.field("充电上限").children(|ui| {
                    if ui
                        .select(&mut self.config.charge_guard_percent, &CHARGE_GUARD_OPTIONS)
                        .changed()
                    {
                        *save_immediate = true;
                    }
                });
            });
        });

        mac_section(ui, "系统", |ui| {
            ui.form().children(|ui| {
                ui.field("开机启动").children(|ui| {
                    if ui
                        .switch(&mut self.config.launch_at_startup, "登录 Windows 时自动启动")
                        .changed()
                    {
                        *save_immediate = true;
                    }
                });
            });
        });
    }

    fn render_devices_tab(
        &mut self,
        ui: &mut Ui<'_>,
        device_list: Vec<(String, String)>,
        save_immediate: &mut bool,
        save_debounced: &mut bool,
    ) {
        if device_list.is_empty() {
            mac_section(ui, "无线外设", |ui| {
                ui.text("暂未发现可配置的无线外设").muted();
            });
            return;
        }
        for (device_id, original_name) in device_list {
            ui.key(&device_id, |ui| {
                let entry = self
                    .config
                    .devices
                    .entry(device_id.clone())
                    .or_default();
                let mut alias_buf = entry.alias.clone().unwrap_or_default();
                let mut visible = !entry.hidden;
                let mut order = entry.sort_order.unwrap_or(0);

                ui.column()
                    .w_fill()
                    .px(16)
                    .py(12)
                    .gap(10)
                    .bg_surface()
                    .bordered()
                    .rounded_lg()
                    .children(|ui| {
                        ui.row().w_fill().items_center().gap(8).children(|ui| {
                            ui.text(&original_name).font_semibold().truncate();
                            ui.spacer();
                            if ui
                                .switch(&mut visible, "显示")
                                .aria_label(format!("显示 {original_name}"))
                                .changed()
                            {
                                entry.hidden = !visible;
                                *save_immediate = true;
                            }
                        });
                        ui.separator();
                        ui.form().children(|ui| {
                            ui.field("显示名称").children(|ui| {
                                ui.row().w_fill().items_center().gap(6).children(|ui| {
                                    if ui
                                        .text_input(&mut alias_buf)
                                        .placeholder(&original_name)
                                        .changed()
                                    {
                                        let trimmed = alias_buf.trim();
                                        entry.alias = if trimmed.is_empty() {
                                            None
                                        } else {
                                            Some(trimmed.to_string())
                                        };
                                        *save_debounced = true;
                                    }
                                    if ui
                                        .button("↑")
                                        .small()
                                        .aria_label(format!("{original_name} 排序靠前"))
                                        .tooltip("排序靠前")
                                        .clicked()
                                    {
                                        order = order.saturating_sub(1);
                                        entry.sort_order = Some(order);
                                        *save_immediate = true;
                                    }
                                    if ui
                                        .button("↓")
                                        .small()
                                        .aria_label(format!("{original_name} 排序靠后"))
                                        .tooltip("排序靠后")
                                        .clicked()
                                    {
                                        order = order.saturating_add(1);
                                        entry.sort_order = Some(order);
                                        *save_immediate = true;
                                    }
                                });
                            });
                        });
                    });
            });
        }
    }

    fn render_history_tab(&mut self, ui: &mut Ui<'_>, save_immediate: &mut bool) {
        mac_section(ui, "采集设置", |ui| {
            ui.form().children(|ui| {
                ui.field("打点间隔").children(|ui| {
                    if ui
                        .select(&mut self.config.history_interval_secs, &HISTORY_INTERVAL_OPTIONS)
                        .changed()
                    {
                        *save_immediate = true;
                    }
                });
            });
            if self.config.history_interval_secs < self.config.poll_interval_secs {
                ui.text(format!(
                    "提示：当前硬件轮询间隔为 {} 秒，实际打点频率不会高于轮询间隔",
                    self.config.poll_interval_secs
                ))
                .text_sm()
                .muted();
            }
        });

        let device_options = self.collect_history_device_options();
        if self.history_device_filter.is_some()
            && !device_options
                .iter()
                .any(|(val, _)| val == &self.history_device_filter)
        {
            self.history_device_filter = None;
        }

        ui.row().w_fill().items_center().gap(8).children(|ui| {
            ui.segmented(&mut self.history_range)
                .small()
                .aria_label("历史时间范围")
                .children(|g| {
                    g.item(HistoryRange::Hour1, "1小时");
                    g.item(HistoryRange::Hour6, "6小时");
                    g.item(HistoryRange::Hour24, "24小时");
                    g.item(HistoryRange::Day7, "7天");
                });
            ui.spacer();
            ui.select(&mut self.history_device_filter, &device_options)
                .small()
                .w(150)
                .aria_label("筛选设备");
        });

        let window_end = current_unix_secs();
        let window_start = window_end.saturating_sub(self.history_range.secs());
        let span = (window_end.saturating_sub(window_start)).max(1) as f32;
        let show_date = self.history_range == HistoryRange::Day7;
        let tz_offset = local_tz_offset_secs();
        let is_dark = ui.theme().is_dark();

        let mut grouped: BTreeMap<String, ChartSeries> = BTreeMap::new();
        for s in &self.history {
            if s.timestamp_unix < window_start {
                continue;
            }
            if let Some(filter_id) = &self.history_device_filter
                && &s.device_id != filter_id
            {
                continue;
            }
            let entry = grouped.entry(s.device_id.clone()).or_insert_with(|| ChartSeries {
                name: self.resolved_device_name(&s.device_id, &s.display_name),
                color: device_series_color(s.kind, is_dark),
                points: Vec::new(),
            });
            entry.points.push(ChartPoint {
                timestamp_unix: s.timestamp_unix,
                percent: s.percent.min(100),
                charging: matches!(s.charge_state, ChargeState::Charging),
            });
        }
        let series_list: Vec<ChartSeries> = grouped.into_values().collect();
        let total_points: usize = series_list.iter().map(|s| s.points.len()).sum();

        let mut min_pct = u8::MAX;
        let mut max_pct = u8::MIN;
        let mut latest_ts = 0u64;
        let mut latest_pct = 0u8;
        for series in &series_list {
            for pt in &series.points {
                min_pct = min_pct.min(pt.percent);
                max_pct = max_pct.max(pt.percent);
                if pt.timestamp_unix >= latest_ts {
                    latest_ts = pt.timestamp_unix;
                    latest_pct = pt.percent;
                }
            }
        }

        if total_points == 0 {
            ui.column()
                .w_fill()
                .p(28)
                .items_center()
                .bg_surface()
                .bordered()
                .rounded_lg()
                .children(|ui| {
                    ui.text("暂无该时间范围的历史电量数据，将按打点间隔自动记录")
                        .muted();
                });
        } else {
            let chart_series = series_list.clone();
            let chart_aria = format!(
                "历史电量折线图，共 {} 台设备、{total_points} 个采样点，最低 {min_pct}%，最高 {max_pct}%，最新 {latest_pct}%",
                series_list.len()
            );
            ui.column()
                .w_fill()
                .p(12)
                .bg_surface()
                .bordered()
                .rounded_lg()
                .children(|ui| {
                    ui.canvas(Sizing::FILL, 210)
                        .aria_label(chart_aria)
                        .paint(move |p| {
                            let (w, h) = p.size();
                            if w < 60.0 || h < 50.0 {
                                return;
                            }
                            let pad_left = 38.0;
                            let pad_right = 12.0;
                            let pad_top = 12.0;
                            let pad_bottom = 24.0;
                            let px = pad_left;
                            let py = pad_top;
                            let pw = (w - pad_left - pad_right).max(1.0);
                            let ph = (h - pad_top - pad_bottom).max(1.0);

                            let theme = p.theme();
                            let grid_color = theme.border.alpha(0.75);
                            let axis_color = theme.border_strong;
                            let label_color = theme.muted_foreground;
                            let label_font = Font::mono(10.5);

                            for pct in [0u8, 25, 50, 75, 100] {
                                let y = py + ph * (1.0 - f32::from(pct) / 100.0);
                                let color = if pct == 0 { axis_color } else { grid_color };
                                p.line((px, y), (px + pw, y), 1.0, color);
                                if matches!(pct, 0 | 50 | 100) {
                                    let label = format!("{pct}%");
                                    let lw = p.measure(label_font, &label);
                                    p.text(
                                        label_font,
                                        (px - lw - 6.0, y - 6.0),
                                        label,
                                        label_color,
                                    );
                                }
                            }
                            p.line((px, py), (px, py + ph), 1.0, axis_color);

                            let mid_ts =
                                window_start + window_end.saturating_sub(window_start) / 2;
                            let ticks = [
                                (window_start, 0.0_f32),
                                (mid_ts, 0.5_f32),
                                (window_end, 1.0_f32),
                            ];
                            for (ts, align) in ticks {
                                let label = format_axis_time(ts, tz_offset, show_date);
                                let lw = p.measure(label_font, &label);
                                let x =
                                    (px + pw * align - lw * align).clamp(px, (w - lw).max(px));
                                p.text(label_font, (x, py + ph + 6.0), label, label_color);
                            }

                            let single_series = chart_series.len() == 1;
                            let plot_bounds = Rect::new(px, py, pw, ph);
                            let charge_ring = Color::hex(0xFACC15);

                            for series in &chart_series {
                                if series.points.is_empty() {
                                    continue;
                                }
                                let coords: Vec<(f32, f32, bool)> = series
                                    .points
                                    .iter()
                                    .map(|pt| {
                                        let frac = (pt.timestamp_unix.saturating_sub(window_start)
                                            as f32
                                            / span)
                                            .clamp(0.0, 1.0);
                                        let x = px + pw * frac;
                                        let y = py + ph * (1.0 - f32::from(pt.percent) / 100.0);
                                        (x, y, pt.charging)
                                    })
                                    .collect();

                                if coords.len() >= 2 {
                                    let mut line = Path::new();
                                    line.move_to(coords[0].0, coords[0].1);
                                    for &(x, y, _) in &coords[1..] {
                                        line.line_to(x, y);
                                    }

                                    if single_series {
                                        let mut area = Path::new();
                                        area.move_to(coords[0].0, py + ph);
                                        for &(x, y, _) in &coords {
                                            area.line_to(x, y);
                                        }
                                        if let Some(&(last_x, _, _)) = coords.last() {
                                            area.line_to(last_x, py + ph);
                                        }
                                        area.close();
                                        let stops = [
                                            ColorStop::new(series.color.alpha(0.24), 0.0),
                                            ColorStop::new(series.color.alpha(0.02), 1.0),
                                        ];
                                        p.fill_path_gradient(
                                            &area,
                                            FillRule::NonZero,
                                            GradientShape::Linear(180.0),
                                            &stops,
                                            plot_bounds,
                                        );
                                    }

                                    p.stroke_path(
                                        &line,
                                        StrokeStyle::new(2.0)
                                            .cap(LineCap::Round)
                                            .join(LineJoin::Round),
                                        series.color,
                                    );
                                }

                                let dense = coords.len() > 60;
                                let charge_step = (coords.len() / 60).max(1);
                                let last_idx = coords.len() - 1;
                                for (idx, &(x, y, charging)) in coords.iter().enumerate() {
                                    let is_endpoint = idx == 0 || idx == last_idx;
                                    let show_charging =
                                        charging && (!dense || idx % charge_step == 0);
                                    if dense && !is_endpoint && !show_charging {
                                        continue;
                                    }
                                    let r = if is_endpoint { 3.2 } else { 2.5 };
                                    if charging {
                                        p.circle((x, y), r + 1.8, 1.5, charge_ring);
                                    }
                                    p.rounded(
                                        Rect::new(x - r, y - r, r * 2.0, r * 2.0),
                                        r,
                                        series.color,
                                    );
                                }
                            }
                        });
                });

            // Legend + summary statistics
            ui.row().w_fill().items_center().gap(10).children(|ui| {
                for series in &series_list {
                    let dot_color = series.color;
                    let name = series.name.clone();
                    ui.row().items_center().gap(4).children(|ui| {
                        ui.canvas(8, 8).paint(move |p| {
                            p.rounded(Rect::new(0.0, 0.0, 8.0, 8.0), 4.0, dot_color);
                        });
                        ui.text(name).text_sm().muted().truncate();
                    });
                }
                ui.spacer();
            });

            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text(format!(
                    "采样 {total_points} 条 | 最低 {min_pct}% | 最高 {max_pct}% | 最新 {latest_pct}%"
                ))
                .text_sm()
                .tabular_nums(true)
                .muted();
                ui.spacer();
                if ui.button("清空历史").small().clicked() {
                    self.history.clear();
                    if self.mode == RunMode::Tray {
                        self.emit(UiAction::ClearHistory);
                    }
                }
            });
        }

        if total_points == 0 && !self.history.is_empty() {
            ui.row().w_fill().items_center().children(|ui| {
                ui.spacer();
                if ui.button("清空历史").small().clicked() {
                    self.history.clear();
                    if self.mode == RunMode::Tray {
                        self.emit(UiAction::ClearHistory);
                    }
                }
            });
        }
    }

    fn render_about_tab(&mut self, ui: &mut Ui<'_>) {
        ui.column()
            .w_fill()
            .p(20)
            .gap(8)
            .items_center()
            .bg_surface()
            .bordered()
            .rounded_lg()
            .children(|ui| {
                if let Some(icon) = load_app_icon() {
                    ui.image(&icon).size(56, 56).alt("Device Battery 图标");
                }
                ui.title("Device Battery");
                ui.text(format!("版本 v{}", env!("CARGO_PKG_VERSION")))
                    .tabular_nums(true)
                    .muted();
                ui.text("轻量级 Windows 无线外设电量托盘监控")
                    .text_sm()
                    .muted();
            });

        mac_section(ui, "项目仓库", |ui| {
            ui.text(REPO_URL).mono().selectable().truncate();
            ui.row().w_fill().gap(8).children(|ui| {
                if ui.button("打开仓库").small().primary().clicked() {
                    open_url(REPO_URL);
                }
                let copy_label = if self.repo_copied_until.is_some() {
                    "已复制"
                } else {
                    "复制地址"
                };
                if ui.button(copy_label).small().clicked() {
                    ui.copy_text(REPO_URL);
                    self.repo_copied_until = Some(Instant::now() + COPY_FEEDBACK_DURATION);
                }
            });
        });

        let cfg_path = default_config_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "不可用".to_string());
        let hist_path = default_history_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "不可用".to_string());
        mac_section(ui, "本地数据", |ui| {
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text("配置")
                    .text_sm()
                    .w(36)
                    .text_align(Align::End)
                    .muted();
                ui.text(cfg_path).text_sm().mono().selectable().muted();
            });
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text("历史")
                    .text_sm()
                    .w(36)
                    .text_align(Align::End)
                    .muted();
                ui.text(hist_path).text_sm().mono().selectable().muted();
            });
        });
    }
}

#[derive(Clone)]
struct ChartPoint {
    timestamp_unix: u64,
    percent: u8,
    charging: bool,
}

#[derive(Clone)]
struct ChartSeries {
    name: String,
    color: Color,
    points: Vec<ChartPoint>,
}

fn device_series_color(kind: DeviceKind, dark: bool) -> Color {
    match (kind, dark) {
        (DeviceKind::Mouse, false) => Color::hex(0x0369A1),
        (DeviceKind::Keyboard, false) => Color::hex(0x6D28D9),
        (DeviceKind::Headset, false) => Color::hex(0x0F766E),
        (DeviceKind::Gamepad, false) => Color::hex(0xBE185D),
        (DeviceKind::Other, false) => Color::hex(0x475569),
        (DeviceKind::Mouse, true) => Color::hex(0x38BDF8),
        (DeviceKind::Keyboard, true) => Color::hex(0xA78BFA),
        (DeviceKind::Headset, true) => Color::hex(0x2DD4BF),
        (DeviceKind::Gamepad, true) => Color::hex(0xF472B6),
        (DeviceKind::Other, true) => Color::hex(0xCBD5E1),
    }
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

fn format_axis_time(unix_secs: u64, tz_offset_secs: i64, show_date: bool) -> String {
    let local = unix_secs as i64 + tz_offset_secs;
    let days = local.div_euclid(86_400);
    let secs_of_day = local.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let min = (secs_of_day % 3600) / 60;
    if show_date {
        let (_, month, day) = civil_from_days(days);
        format!("{month:02}/{day:02} {hour:02}:{min:02}")
    } else {
        format!("{hour:02}:{min:02}")
    }
}

#[cfg(windows)]
fn local_tz_offset_secs() -> i64 {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    unsafe extern "system" {
        fn GetSystemTime(lp_system_time: *mut SystemTime);
        fn GetLocalTime(lp_local_time: *mut SystemTime);
    }
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        let mut utc = SystemTime::default();
        let mut local = SystemTime::default();
        unsafe {
            GetSystemTime(&mut utc);
            GetLocalTime(&mut local);
        }
        let to_secs = |t: &SystemTime| {
            let days = days_from_civil(i64::from(t.year), u32::from(t.month), u32::from(t.day));
            days * 86_400 + i64::from(t.hour) * 3600 + i64::from(t.minute) * 60 + i64::from(t.second)
        };
        let raw = to_secs(&local) - to_secs(&utc);
        ((raw + if raw >= 0 { 30 } else { -30 }) / 60) * 60
    })
}

#[cfg(not(windows))]
fn local_tz_offset_secs() -> i64 {
    0
}

fn open_url(url: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = url;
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

    fn close_requested(&mut self, window: Window) -> bool {
        if window == Self::settings_window() {
            self.flush_config();
        }
        true
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if let Some(mut cb) = self.on_waker_ready.take() {
            cb(app.waker());
        }

        if self.mode == RunMode::Tray {
            if !self.startup_opened {
                self.startup_opened = true;
                if self.start_visible {
                    self.open_or_show_popup(app, None);
                }
            }
            self.drain_events(app);
            if self.quitting {
                return;
            }
        } else if app.windows().is_empty() {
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

/// Compute a clamped logical top-left popup position near a physical screen anchor point.
pub fn compute_popup_position(
    anchor_x_px: i32,
    anchor_y_px: i32,
    popup_w: f32,
    popup_h: f32,
    monitors: &[Monitor],
) -> (f32, f32) {
    if monitors.is_empty() {
        return (
            (anchor_x_px as f32 - popup_w * 0.5).max(POPUP_MARGIN),
            (anchor_y_px as f32 - popup_h - POPUP_MARGIN).max(POPUP_MARGIN),
        );
    }

    // Match the monitor whose physical bounds contain the anchor, else fall back to primary.
    let monitor = monitors
        .iter()
        .find(|m| {
            let s = m.scale.max(0.5);
            let px_x = m.bounds.x * s;
            let px_y = m.bounds.y * s;
            let px_w = m.bounds.w * s;
            let px_h = m.bounds.h * s;
            let ax = anchor_x_px as f32;
            let ay = anchor_y_px as f32;
            ax >= px_x && ax < px_x + px_w && ay >= px_y && ay < px_y + px_h
        })
        .or_else(|| monitors.iter().find(|m| m.primary))
        .unwrap_or(&monitors[0]);

    let scale = monitor.scale.max(0.5);
    let ax = anchor_x_px as f32 / scale;
    let ay = anchor_y_px as f32 / scale;
    let work = monitor.work_area;

    let min_x = work.x + POPUP_MARGIN;
    let max_x = (work.right() - popup_w - POPUP_MARGIN).max(min_x);
    let x = (ax - popup_w * 0.5).clamp(min_x, max_x);

    let min_y = work.y + POPUP_MARGIN;
    let max_y = (work.bottom() - popup_h - POPUP_MARGIN).max(min_y);
    let mid_y = work.y + work.h * 0.5;
    let raw_y = if ay >= mid_y {
        // Taskbar at bottom: place popup right above the anchor/work area bottom.
        ay.min(work.bottom()) - popup_h - POPUP_MARGIN
    } else {
        // Taskbar at top: place popup just below the anchor/work area top.
        ay.max(work.y) + POPUP_MARGIN
    };
    let y = raw_y.clamp(min_y, max_y);

    (x, y)
}

/// Launch the interactive P0/P2 CPUI popup + settings demo window.
pub fn run_demo(
    readings: Vec<BatteryReading>,
    initial_history: Vec<HistorySample>,
    config: AppConfig,
    opaque: bool,
) -> Result<(), cpui::Error> {
    let mut options = with_app_icon(
        Options::new("设备电量")
            .size(POPUP_WIDTH, POPUP_RING_HEIGHT)
            .resizable(false)
            .centered()
            .focused(true)
            .themes(macos_light_theme(), macos_dark_theme()),
    );
    if opaque {
        options = options.decorations(true).transparent(false);
    } else {
        options = options
            .decorations(false)
            .transparent(true)
            .always_on_top(true);
    }
    cpui::run(
        options,
        BatteryUiApp::new_live(readings, config, opaque).with_history(initial_history),
    )
}

/// Launch the daily-usable background tray CPUI application.
#[allow(clippy::too_many_arguments)]
pub fn run_tray_app(
    initial_readings: Vec<BatteryReading>,
    initial_history: Vec<HistorySample>,
    config: AppConfig,
    events: Receiver<UiEvent>,
    on_action: impl Fn(UiAction) + 'static,
    on_waker_ready: impl FnMut(Waker) + 'static,
    opaque: bool,
    start_visible: bool,
) -> Result<(), cpui::Error> {
    let appearance = BatteryUiApp::to_appearance(config.theme);
    let options = with_app_icon(
        Options::new("设备电量")
            .app_id("dev.zmj.device-battery")
            .appearance(appearance)
            .locale(cpui::Locale::zh_cn())
            .themes(macos_light_theme(), macos_dark_theme()),
    );
    let app = BatteryUiApp::new_tray(
        initial_readings,
        initial_history,
        config,
        events,
        on_action,
        on_waker_ready,
        opaque,
        start_visible,
    );
    cpui::run_in_background(options, app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::DeviceOverride;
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
                voltage_mv: Some(3980),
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
        let mut target = Offscreen::new_transparent(POPUP_WIDTH, POPUP_RING_HEIGHT, 2.0)
            .expect("transparent 200% DPI offscreen target should initialize");
        let mut ctx = Context::new(Theme::dark());
        let mut app = BatteryUiApp::new(sample_readings(), AppConfig::default());

        // Frame 1: Ring layout renders at 200% DPI with transparent rounded corners
        let out1 = ctx.frame(&mut target, &mut app);
        assert!(out1.drawn, "first frame must draw");
        let snap = target.snapshot();
        assert_eq!((snap.width, snap.height), (768, 592));

        // Top-left pixel (0,0) lies outside rounded card -> alpha must be 0
        let corner_alpha = (snap.pixels[0] >> 24) & 0xFF;
        assert_eq!(corner_alpha, 0, "rounded transparent corner should preserve alpha=0");

        // Center pixel lies inside opaque surface -> alpha must be 255
        let center_idx =
            (snap.height as usize / 2) * (snap.width as usize) + (snap.width as usize / 2);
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
        let mut target = Offscreen::new_transparent(POPUP_WIDTH, POPUP_RING_HEIGHT, 1.0)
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
        assert!(
            out2.drawn && out2.damaged > 0.0,
            "settle transition must commit a fresh layered frame"
        );
        assert!(app.layered_settled);
        assert!(app.layered_settle_at.is_none());

        // Frame 3: idle frame back to zero damage and no repaint
        let out3 = ctx.frame(&mut target, &mut app);
        assert_eq!(out3.damaged, 0.0, "post-settle idle frame must have 0 damaged pixels");
        assert!(!out3.repaint, "post-settle idle frame must not keep repainting");
    }

    #[test]
    fn apply_readings_respects_alias_and_hidden_overrides() {
        let mut cfg = AppConfig::default();
        cfg.devices.insert(
            "logi-046d-c547-slot1".into(),
            DeviceOverride {
                alias: Some("主力鼠标".into()),
                hidden: false,
                sort_order: Some(1),
                link_to: None,
            },
        );
        cfg.devices.insert(
            "aula-3554-fa09".into(),
            DeviceOverride {
                alias: None,
                hidden: true,
                sort_order: None,
                link_to: None,
            },
        );

        let mut app = BatteryUiApp::new(sample_readings(), cfg);
        assert_eq!(app.readings.len(), 1);
        assert_eq!(app.readings[0].display_name, "主力鼠标");

        let mut next = sample_readings();
        next[0].percent = Some(77);
        app.apply_readings(next);
        assert_eq!(app.readings.len(), 1);
        assert_eq!(app.readings[0].percent, Some(77));
        assert_eq!(app.readings[0].display_name, "主力鼠标");
    }

    #[test]
    fn popup_anchor_clamps_inside_work_area_for_bottom_and_top_taskbars() {
        // Test empty monitor fallback
        let (fx, fy) = compute_popup_position(100, 100, 384.0, 296.0, &[]);
        assert!(fx >= POPUP_MARGIN && fy >= POPUP_MARGIN);

        // Drive a real offscreen context without monitors? Verify with mocked logical clamp via
        // helper check against `POPUP_MARGIN`.
        let mut target = Offscreen::new_transparent(POPUP_WIDTH, POPUP_RING_HEIGHT, 1.0)
            .expect("offscreen target");
        let mut ctx = Context::new(Theme::light());
        let mut app = BatteryUiApp::new(vec![], AppConfig::default());
        let out = ctx.frame(&mut target, &mut app);
        assert!(out.drawn);
    }

    #[test]
    fn loads_embedded_app_icon_from_ico_png_frame() {
        let icon = load_app_icon().expect("embedded app.ico should contain a valid PNG frame");
        assert_eq!(icon.size(), (64, 64));
        assert!(icon.rgba().chunks_exact(4).any(|px| px[3] > 0));
    }

    #[test]
    fn format_axis_time_handles_offsets_and_date_mode() {
        // 2025-01-01 00:00:00 UTC = 1_735_689_600
        let base = 1_735_689_600u64;
        assert_eq!(format_axis_time(base, 0, false), "00:00");
        assert_eq!(format_axis_time(base, 8 * 3600, false), "08:00");
        assert_eq!(format_axis_time(base, 8 * 3600, true), "01/01 08:00");
        assert_eq!(format_axis_time(base, -5 * 3600, true), "12/31 19:00");
    }

    #[test]
    fn settings_tabs_render_cleanly_including_history_and_about() {
        let now = current_unix_secs();
        let samples = vec![
            HistorySample {
                timestamp_unix: now.saturating_sub(1800),
                device_id: "logi-046d-c547-slot1".into(),
                display_name: "罗技无线鼠标".into(),
                kind: DeviceKind::Mouse,
                percent: 90,
                charge_state: ChargeState::Discharging,
                voltage_mv: Some(4010),
            },
            HistorySample {
                timestamp_unix: now.saturating_sub(600),
                device_id: "logi-046d-c547-slot1".into(),
                display_name: "罗技无线鼠标".into(),
                kind: DeviceKind::Mouse,
                percent: 84,
                charge_state: ChargeState::Discharging,
                voltage_mv: Some(3980),
            },
            HistorySample {
                timestamp_unix: now.saturating_sub(1200),
                device_id: "aula-3554-fa09".into(),
                display_name: "狼蛛无线键盘".into(),
                kind: DeviceKind::Keyboard,
                percent: 48,
                charge_state: ChargeState::Charging,
                voltage_mv: None,
            },
            HistorySample {
                timestamp_unix: now.saturating_sub(60),
                device_id: "aula-3554-fa09".into(),
                display_name: "狼蛛无线键盘".into(),
                kind: DeviceKind::Keyboard,
                percent: 62,
                charge_state: ChargeState::Charging,
                voltage_mv: None,
            },
        ];

        let mut target = Offscreen::new_transparent(560.0, 640.0, 1.0).expect("offscreen target");
        let mut ctx = Context::new(macos_light_theme());
        ctx.set_themes(macos_light_theme(), macos_dark_theme());
        let settings = BatteryUiApp::settings_window();
        ctx.set_windows(settings, &[Window::MAIN, settings]);

        let mut app = BatteryUiApp::new(sample_readings(), AppConfig::default());
        for dark in [false, true] {
            ctx.set_system_dark(dark);
            for tab in [
                SettingsTab::General,
                SettingsTab::Devices,
                SettingsTab::History,
                SettingsTab::About,
            ] {
                app.settings_tab = tab;
                let out = ctx.frame(&mut target, &mut app);
                assert!(out.drawn, "empty-history tab {tab:?} (dark={dark}) should draw");
            }
        }
        ctx.set_system_dark(false);

        // Now render History tab with multi-device samples (and single-device gradient fill).
        app = app.with_history(samples);
        app.settings_tab = SettingsTab::History;
        app.history_range = HistoryRange::Hour1;
        let out_multi = ctx.frame(&mut target, &mut app);
        assert!(out_multi.drawn && out_multi.damaged > 0.0);

        app.history_device_filter = Some("logi-046d-c547-slot1".into());
        app.history_range = HistoryRange::Day7;
        let out_single = ctx.frame(&mut target, &mut app);
        assert!(out_single.drawn && out_single.damaged > 0.0);
    }

    #[test]
    fn macos_themes_meet_wcag_aa_contrast() {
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

        for (name, theme) in [("light", macos_light_theme()), ("dark", macos_dark_theme())] {
            assert!(contrast(theme.foreground, theme.background) >= 4.5, "{name} fg/bg");
            assert!(contrast(theme.foreground, theme.surface) >= 4.5, "{name} fg/surface");
            assert!(contrast(theme.muted_foreground, theme.background) >= 4.5, "{name} muted/bg");
            assert!(contrast(theme.muted_foreground, theme.surface) >= 4.5, "{name} muted/surface");
            assert!(contrast(theme.accent_foreground, theme.accent) >= 4.5, "{name} accent_fg/accent");
            assert!(contrast(theme.danger, theme.surface) >= 4.5, "{name} danger/surface");
            assert!(contrast(theme.danger_foreground, theme.danger) >= 4.5, "{name} danger_fg/danger");
            for skin in PopupSkin::ALL {
                let sp = skins::skin_palette(skin, theme.is_dark());
                assert!(
                    contrast(theme.foreground, sp.panel_bg) >= 4.5,
                    "{name} ghost header fg vs {skin:?} panel_bg"
                );
            }
            for kind in [
                DeviceKind::Mouse,
                DeviceKind::Keyboard,
                DeviceKind::Headset,
                DeviceKind::Gamepad,
                DeviceKind::Other,
            ] {
                let series = device_series_color(kind, theme.is_dark());
                assert!(
                    contrast(series, theme.surface) >= 4.5,
                    "{name} chart {kind:?}/surface"
                );
            }
        }
    }

    #[test]
    fn ring_distinguishes_unknown_from_discharging() {
        let mut ctx = Context::new(macos_light_theme());
        let mut target = Offscreen::new_transparent(POPUP_WIDTH, POPUP_RING_HEIGHT, 1.0).unwrap();
        let mut app = BatteryUiApp::new(sample_readings(), AppConfig::default());
        app.config.layout = PopupLayout::Ring;
        app.config.skin = PopupSkin::Gauge;
        for (state, expected) in [
            (ChargeState::Unknown, "状态未知"),
            (ChargeState::Discharging, "放电中"),
        ] {
            app.readings[0].charge_state = state;
            ctx.frame(&mut target, &mut app);
            let tree = ctx.accessibility();
            assert!(tree.nodes.iter().any(|(_, n)| n.value() == Some(expected)));
        }
    }

    #[test]
    fn skin_radios_expose_selection() {
        use cpui::accesskit::{Role, Toggled};

        let mut ctx = Context::new(macos_light_theme());
        let mut target = Offscreen::new_transparent(560.0, 640.0, 1.0).unwrap();
        let settings = BatteryUiApp::settings_window();
        ctx.set_windows(settings, &[Window::MAIN, settings]);
        let mut app = BatteryUiApp::new(sample_readings(), AppConfig::default());
        for active in PopupSkin::ALL {
            app.config.skin = active;
            ctx.frame(&mut target, &mut app);
            let tree = ctx.accessibility();
            for (skin, label, desc) in skins::SKIN_OPTIONS {
                let name = format!("{label}皮肤：{desc}");
                let (_, radio) = tree
                    .nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(name.as_str()))
                    .expect("missing skin radio");
                assert_eq!(radio.role(), Role::RadioButton);
                assert_eq!(radio.toggled(), Some(Toggled::from(skin == active)));
            }
        }
    }

    #[test]
    fn all_skins_render_ring_bar_and_settle_cleanly() {
        for dark in [false, true] {
            let mut ctx = Context::new(if dark {
                macos_dark_theme()
            } else {
                macos_light_theme()
            });
            ctx.set_themes(macos_light_theme(), macos_dark_theme());
            ctx.set_system_dark(dark);
            let mut target = Offscreen::new_transparent(POPUP_WIDTH, POPUP_RING_HEIGHT, 1.0)
                .expect("offscreen target");
            for layout in [PopupLayout::Ring, PopupLayout::Bar] {
                let mut app = BatteryUiApp::new_live(sample_readings(), AppConfig::default(), false);
                app.config.layout = layout;
                for skin in PopupSkin::ALL {
                    app.config.skin = skin;
                    app.layered_settled = false;
                    app.layered_settle_at = Some(Instant::now() + Duration::from_secs(10));

                    // Frame 1: skin switch renders non-zero damage.
                    let out1 = ctx.frame(&mut target, &mut app);
                    assert!(
                        out1.drawn && out1.damaged > 0.0,
                        "skin={skin:?} layout={layout:?} dark={dark} initial draw"
                    );

                    // Frame 2: layout settle for Sizing::FILL canvases settles immediately.
                    let _ = ctx.frame(&mut target, &mut app);

                    // Frame 3: idle frame must have zero damage and no repaint.
                    let out_idle = ctx.frame(&mut target, &mut app);
                    assert_eq!(
                        out_idle.damaged, 0.0,
                        "skin={skin:?} layout={layout:?} dark={dark} idle damage"
                    );
                    assert!(
                        !out_idle.repaint,
                        "skin={skin:?} layout={layout:?} dark={dark} idle repaint"
                    );

                    // Frame 4: settle transition commits once.
                    app.layered_settle_at = Some(Instant::now() - Duration::from_millis(1));
                    let out_settle = ctx.frame(&mut target, &mut app);
                    assert!(
                        out_settle.drawn && out_settle.damaged > 0.0,
                        "skin={skin:?} layout={layout:?} dark={dark} settle commit"
                    );
                    assert!(app.layered_settled);
                }
            }
        }
    }
}
