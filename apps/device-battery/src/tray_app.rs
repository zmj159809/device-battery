use crate::now_unix;
use core_model::{
    AlertTracker, AppConfig, BatteryAlertKind, BatteryReading, HISTORY_RETENTION_SECS,
    HistorySample, HistoryStore, append_history_samples, apply_device_links,
    apply_device_overrides, default_config_path, default_history_path, load_config_or_default,
    load_history_from, plan_tray_icons, save_config_to, save_history_to,
};
use devices::default_providers;
use devices::scheduler::{BatteryScheduler, SchedulerControl};
use hid_core::hotplug::HotplugWatcher;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use ui_cpui::{UiAction, UiEvent, Waker};
use win_shell::{
    SingleInstanceGuard, TrayHandle, TrayHost, is_launch_at_startup_enabled, set_launch_at_startup,
    wake_existing_instance,
};

struct RuntimeState {
    config: AppConfig,
    raw_readings: Vec<BatteryReading>,
    alerts: AlertTracker,
    history: HistoryStore,
    history_epoch: u64,
}

fn send_ui_event(tx: &Sender<UiEvent>, waker_slot: &Arc<Mutex<Option<Waker>>>, event: UiEvent) {
    let _ = tx.send(event);
    if let Ok(slot) = waker_slot.lock()
        && let Some(waker) = slot.as_ref()
    {
        waker.wake();
    }
}

fn load_runtime_config() -> (Option<PathBuf>, AppConfig) {
    let config_path = default_config_path();
    let mut config = match &config_path {
        Some(path) => {
            let (cfg, warning) = load_config_or_default(path);
            if let Some(msg) = warning {
                eprintln!("[device-battery] 配置加载警告: {msg}");
            }
            cfg
        }
        None => AppConfig::default(),
    };
    // Reflect actual Windows startup registry entry in settings.
    config.launch_at_startup = is_launch_at_startup_enabled();
    (config_path, config)
}

fn load_runtime_history() -> (Option<PathBuf>, HistoryStore) {
    let history_path = default_history_path();
    let history_store = match &history_path {
        Some(path) => {
            let (store, warning) = load_history_from(path, now_unix());
            if let Some(msg) = warning {
                eprintln!("[device-battery] 历史记录加载警告: {msg}");
            }
            store
        }
        None => HistoryStore::new(),
    };
    (history_path, history_store)
}

fn commit_history_update(
    state: &Arc<Mutex<RuntimeState>>,
    history_io: &Arc<Mutex<()>>,
    history_path: Option<&PathBuf>,
    epoch: u64,
    recorded: &[HistorySample],
    compacted_snapshot: Option<Vec<HistorySample>>,
) -> bool {
    if recorded.is_empty() && compacted_snapshot.is_none() {
        return false;
    }
    let Ok(_io_guard) = history_io.lock() else {
        return false;
    };
    let still_current = state
        .lock()
        .map(|st| st.history_epoch == epoch)
        .unwrap_or(false);
    if !still_current {
        return false;
    }
    if let Some(path) = history_path {
        if let Some(snapshot) = compacted_snapshot {
            if let Err(err) = save_history_to(path, &snapshot) {
                eprintln!("[device-battery] 压缩历史记录失败: {err}");
            }
        } else if !recorded.is_empty()
            && let Err(err) = append_history_samples(path, recorded)
        {
            eprintln!("[device-battery] 写入历史记录失败: {err}");
        }
    }
    !recorded.is_empty()
}

fn handle_poll_readings(
    readings: Vec<BatteryReading>,
    state: &Arc<Mutex<RuntimeState>>,
    tray: &TrayHandle,
    tx: &Sender<UiEvent>,
    waker_slot: &Arc<Mutex<Option<Waker>>>,
    history_path: Option<&PathBuf>,
    history_io: &Arc<Mutex<()>>,
) {
    let now = now_unix();
    let (icons, tray_style, alerts, recorded, compacted_snapshot, epoch) = {
        let Ok(mut st) = state.lock() else {
            return;
        };
        let st = &mut *st;
        st.raw_readings = readings.clone();
        let linked = apply_device_links(&readings, &st.config.devices);
        let visible = apply_device_overrides(&linked, &st.config.devices);
        let icons = plan_tray_icons(&visible, &st.config);
        let alerts = st.alerts.evaluate(&visible, &st.config);
        let recorded = st
            .history
            .record_readings(&linked, now, st.config.history_interval_secs);
        let compacted = if !recorded.is_empty() && st.history.needs_compaction() {
            let _ = st.history.prune(now, HISTORY_RETENTION_SECS);
            Some(st.history.samples().to_vec())
        } else {
            None
        };
        (
            icons,
            st.config.tray_style,
            alerts,
            recorded,
            compacted,
            st.history_epoch,
        )
    };

    let history_committed = commit_history_update(
        state,
        history_io,
        history_path,
        epoch,
        &recorded,
        compacted_snapshot,
    );

    tray.update_icons(icons, tray_style);
    for alert in alerts {
        let is_warning = matches!(alert.kind, BatteryAlertKind::LowBattery { .. });
        tray.show_notification(&alert.title(), &alert.body(), is_warning);
    }
    send_ui_event(tx, waker_slot, UiEvent::Readings(readings));
    if history_committed {
        send_ui_event(tx, waker_slot, UiEvent::HistoryAppended(recorded));
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_ui_action(
    action: UiAction,
    state: &Arc<Mutex<RuntimeState>>,
    tray: &TrayHandle,
    control: &SchedulerControl,
    config_path: Option<&PathBuf>,
    history_path: Option<&PathBuf>,
    history_io: &Arc<Mutex<()>>,
    tx: &Sender<UiEvent>,
    waker_slot: &Arc<Mutex<Option<Waker>>>,
) {
    match action {
        UiAction::RefreshNow => {
            control.trigger_refresh();
        }
        UiAction::SaveConfig(new_cfg) => {
            let sanitized = new_cfg.sanitized();
            if let Some(path) = config_path
                && let Err(err) = save_config_to(path, &sanitized)
            {
                eprintln!("[device-battery] 保存配置失败: {err}");
            }
            let (startup_changed, icons, tray_style) = {
                let Ok(mut st) = state.lock() else {
                    return;
                };
                let changed = st.config.launch_at_startup != sanitized.launch_at_startup;
                st.config = sanitized.clone();
                let visible = apply_device_overrides(&st.raw_readings, &st.config.devices);
                let icons = plan_tray_icons(&visible, &st.config);
                (changed, icons, st.config.tray_style)
            };
            if startup_changed && let Err(err) = set_launch_at_startup(sanitized.launch_at_startup)
            {
                eprintln!("[device-battery] 更新开机自启失败: {err}");
            }
            control.set_interval(Duration::from_secs(sanitized.poll_interval_secs));
            tray.update_icons(icons, tray_style);
        }
        UiAction::ClearHistory => {
            if let Ok(mut st) = state.lock() {
                st.history.clear();
                st.history_epoch = st.history_epoch.wrapping_add(1);
            }
            if let Ok(_io_guard) = history_io.lock()
                && let Some(path) = history_path
                && let Err(err) = save_history_to(path, &[])
            {
                eprintln!("[device-battery] 清空历史记录失败: {err}");
            }
            send_ui_event(tx, waker_slot, UiEvent::HistoryCleared);
        }
        UiAction::Quit => {
            control.stop();
            tray.shutdown();
        }
    }
}

pub(crate) fn run_tray(opaque: bool, start_visible: bool) {
    let _guard = match SingleInstanceGuard::acquire_default() {
        Ok(Some(g)) => g,
        Ok(None) => {
            if wake_existing_instance() {
                eprintln!("[device-battery] 实例已在运行中，已唤醒面板。");
            } else {
                eprintln!("[device-battery] 实例已在运行中。");
            }
            return;
        }
        Err(err) => {
            eprintln!("[device-battery] 无法创建单实例互斥体: {err}");
            std::process::exit(1);
        }
    };

    let (config_path, config) = load_runtime_config();
    let (history_path, history_store) = load_runtime_history();
    let initial_history = history_store.samples().to_vec();

    let (ui_tx, ui_rx) = std::sync::mpsc::channel::<UiEvent>();
    let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));

    let tray_tx = ui_tx.clone();
    let tray_waker = Arc::clone(&waker_slot);
    let tray_host = match TrayHost::start(move |cmd| {
        send_ui_event(&tray_tx, &tray_waker, UiEvent::Tray(cmd));
    }) {
        Ok(host) => host,
        Err(err) => {
            eprintln!("[device-battery] 系统托盘初始化失败: {err}");
            std::process::exit(1);
        }
    };
    let tray_handle = tray_host.handle();
    tray_handle.update_icons(plan_tray_icons(&[], &config), config.tray_style);

    let state = Arc::new(Mutex::new(RuntimeState {
        config: config.clone(),
        raw_readings: Vec::new(),
        alerts: AlertTracker::new(),
        history: history_store,
        history_epoch: 0,
    }));
    let history_io_lock = Arc::new(Mutex::new(()));

    let control = SchedulerControl::new();
    let wake_ctl = control.clone();
    let hotplug_watcher = HotplugWatcher::start(move || {
        wake_ctl.trigger_refresh();
    });

    let poll_state = Arc::clone(&state);
    let poll_tray = tray_handle.clone();
    let poll_tx = ui_tx.clone();
    let poll_waker = Arc::clone(&waker_slot);
    let poll_history_path = history_path.clone();
    let poll_history_io = Arc::clone(&history_io_lock);
    let scheduler = BatteryScheduler::new(default_providers());
    let poll_interval = Duration::from_secs(config.poll_interval_secs);
    let poller_handle = devices::scheduler::spawn_polling_loop(
        scheduler,
        poll_interval,
        control.clone(),
        move |readings| {
            handle_poll_readings(
                readings,
                &poll_state,
                &poll_tray,
                &poll_tx,
                &poll_waker,
                poll_history_path.as_ref(),
                &poll_history_io,
            );
        },
    );

    let action_state = Arc::clone(&state);
    let action_tray = tray_handle.clone();
    let action_control = control.clone();
    let action_cfg_path = config_path.clone();
    let action_history_path = history_path.clone();
    let action_history_io = Arc::clone(&history_io_lock);
    let action_tx = ui_tx.clone();
    let action_waker = Arc::clone(&waker_slot);
    let on_action = move |action: UiAction| {
        handle_ui_action(
            action,
            &action_state,
            &action_tray,
            &action_control,
            action_cfg_path.as_ref(),
            action_history_path.as_ref(),
            &action_history_io,
            &action_tx,
            &action_waker,
        );
    };

    let ready_slot = Arc::clone(&waker_slot);
    let on_waker_ready = move |waker: Waker| {
        if let Ok(mut slot) = ready_slot.lock() {
            *slot = Some(waker);
        }
    };

    if let Err(err) = ui_cpui::run_tray_app(
        Vec::new(),
        initial_history,
        config,
        ui_rx,
        on_action,
        on_waker_ready,
        opaque,
        start_visible,
    ) {
        eprintln!("[device-battery] 托盘界面运行失败: {err}");
    }

    control.stop();
    drop(hotplug_watcher);
    tray_handle.shutdown();
    drop(tray_host);
    let _ = poller_handle.join();
}
