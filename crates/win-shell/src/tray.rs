//! Dedicated Win32 `HWND_MESSAGE` tray host managing up to three `Shell_NotifyIconW` slots.

use crate::icon_render::{render_tray_icon_rgba, rgba_to_hicon};
use crate::{WinShellError, to_wide, write_wide_fixed};
use core_model::{TrayCommand, TrayIconSpec, TrayIconStyle, TraySlot};
use std::collections::{BTreeMap, VecDeque};
use std::mem::size_of;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_GUID, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CREATESTRUCTW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GWLP_USERDATA, GetCursorPos,
    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HICON, MF_SEPARATOR, MF_STRING, MSG,
    PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SM_CXSMICON, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
    TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCCREATE, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
};
use windows_core::{GUID, PCWSTR};

const TRAY_CLASS_NAME: &str = "DeviceBatteryTrayClass";
const WAKE_MSG_NAME: &str = "DeviceBatteryWakePopup";
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_DRAIN: u32 = WM_APP + 2;

const GUID_SLOT_PRIMARY: GUID = GUID::from_values(
    0xA7E3_C410,
    0x5B2F,
    0x4D8E,
    [0x9C, 0x14, 0x2F, 0x6A, 0x8B, 0x3D, 0x0E, 0x01],
);
const GUID_SLOT_MOUSE: GUID = GUID::from_values(
    0xA7E3_C410,
    0x5B2F,
    0x4D8E,
    [0x9C, 0x14, 0x2F, 0x6A, 0x8B, 0x3D, 0x0E, 0x02],
);
const GUID_SLOT_KEYBOARD: GUID = GUID::from_values(
    0xA7E3_C410,
    0x5B2F,
    0x4D8E,
    [0x9C, 0x14, 0x2F, 0x6A, 0x8B, 0x3D, 0x0E, 0x03],
);

const MENU_TOGGLE_POPUP: usize = 1001;
const MENU_REFRESH_NOW: usize = 1002;
const MENU_TOGGLE_LAYOUT: usize = 1003;
const MENU_OPEN_SETTINGS: usize = 1004;
const MENU_QUIT: usize = 1005;

enum CallbackAction {
    Emit(TrayCommand),
    ContextMenu(u32, bool),
}

enum TrayAction {
    Update {
        specs: Vec<TrayIconSpec>,
        style: TrayIconStyle,
    },
    Notify {
        title: String,
        body: String,
        is_warning: bool,
    },
}

type CommandCallback = Arc<dyn Fn(TrayCommand) + Send + Sync>;

struct ActiveIcon {
    spec: TrayIconSpec,
    style: TrayIconStyle,
    hicon: HICON,
    use_guid: bool,
}

struct TrayState {
    on_command: Arc<dyn Fn(TrayCommand) + Send + Sync>,
    queue: Arc<Mutex<VecDeque<TrayAction>>>,
    taskbar_created_msg: u32,
    wake_msg: u32,
    icons: BTreeMap<u32, ActiveIcon>,
}

impl TrayState {
    fn drain_queue(&mut self, hwnd: HWND) {
        let pending: Vec<TrayAction> = match self.queue.lock() {
            Ok(mut q) => q.drain(..).collect(),
            Err(_) => return,
        };
        for action in pending {
            match action {
                TrayAction::Update { specs, style } => self.apply_update(hwnd, specs, style),
                TrayAction::Notify {
                    title,
                    body,
                    is_warning,
                } => self.show_balloon(hwnd, &title, &body, is_warning),
            }
        }
    }

    fn apply_update(&mut self, hwnd: HWND, specs: Vec<TrayIconSpec>, style: TrayIconStyle) {
        let desired: BTreeMap<u32, TrayIconSpec> = specs
            .into_iter()
            .map(|spec| (slot_id(spec.slot), spec))
            .collect();

        let removed: Vec<u32> = self
            .icons
            .keys()
            .copied()
            .filter(|id| !desired.contains_key(id))
            .collect();
        for id in removed {
            if let Some(active) = self.icons.remove(&id) {
                delete_notify_icon(hwnd, id, active.use_guid);
                destroy_icon(active.hicon);
            }
        }

        let icon_size = current_tray_icon_size();
        for (id, spec) in desired {
            if let Some(existing) = self.icons.get(&id)
                && existing.spec == spec
                && existing.style == style
            {
                continue;
            }

            let rgba = render_tray_icon_rgba(&spec, style, icon_size);
            let Ok(new_hicon) = rgba_to_hicon(&rgba) else {
                continue;
            };

            let existing_use_guid = self.icons.get(&id).map(|active| active.use_guid);
            let registered_use_guid = if let Some(use_guid) = existing_use_guid {
                let nid = build_icon_data(hwnd, id, new_hicon, &spec.tooltip, use_guid);
                if unsafe {
                    Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool()
                        || Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
                } {
                    Some(use_guid)
                } else if use_guid {
                    let fallback = build_icon_data(hwnd, id, new_hicon, &spec.tooltip, false);
                    unsafe { Shell_NotifyIconW(NIM_ADD, &fallback).as_bool() }.then_some(false)
                } else {
                    None
                }
            } else {
                add_icon_prefer_guid(hwnd, id, new_hicon, &spec.tooltip)
            };

            if let Some(use_guid) = registered_use_guid {
                if let Some(prev) = self.icons.insert(
                    id,
                    ActiveIcon {
                        spec,
                        style,
                        hicon: new_hicon,
                        use_guid,
                    },
                ) {
                    destroy_icon(prev.hicon);
                }
            } else {
                destroy_icon(new_hicon);
            }
        }
    }

    fn readd_all(&self, hwnd: HWND) {
        for (&id, active) in &self.icons {
            let nid = build_icon_data(hwnd, id, active.hicon, &active.spec.tooltip, active.use_guid);
            unsafe {
                let _ = Shell_NotifyIconW(NIM_ADD, &nid);
            }
        }
    }

    fn show_balloon(&self, hwnd: HWND, title: &str, body: &str, is_warning: bool) {
        let Some((&id, active)) = self.icons.iter().next() else {
            return;
        };
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: id,
            uFlags: NIF_INFO,
            dwInfoFlags: if is_warning { NIIF_WARNING } else { NIIF_INFO },
            ..Default::default()
        };
        if active.use_guid
            && let Some(guid) = slot_guid(id)
        {
            nid.uFlags |= NIF_GUID;
            nid.guidItem = guid;
        }
        write_wide_fixed(&mut nid.szInfoTitle, title);
        write_wide_fixed(&mut nid.szInfo, body);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn prepare_callback(&self, hwnd: HWND, uid: u32, event: u32) -> Option<(CommandCallback, CallbackAction)> {
        let use_guid = self.icons.get(&uid).is_some_and(|active| active.use_guid);
        match event {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                let (anchor_x, anchor_y) = icon_anchor(hwnd, uid, use_guid);
                Some((
                    Arc::clone(&self.on_command),
                    CallbackAction::Emit(TrayCommand::TogglePopup { anchor_x, anchor_y }),
                ))
            }
            WM_RBUTTONUP => Some((
                Arc::clone(&self.on_command),
                CallbackAction::ContextMenu(uid, use_guid),
            )),
            _ => None,
        }
    }

    fn prepare_wake(&self, hwnd: HWND) -> (CommandCallback, TrayCommand) {
        let (anchor_x, anchor_y) = if let Some((&uid, active)) = self.icons.iter().next() {
            icon_anchor(hwnd, uid, active.use_guid)
        } else {
            cursor_pos()
        };
        (
            Arc::clone(&self.on_command),
            TrayCommand::TogglePopup { anchor_x, anchor_y },
        )
    }

    fn cleanup(&mut self, hwnd: HWND) {
        let icons = std::mem::take(&mut self.icons);
        for (id, active) in icons {
            delete_notify_icon(hwnd, id, active.use_guid);
            destroy_icon(active.hicon);
        }
    }
}

/// Thread-safe handle for updating tray icons, sending balloon notifications, or shutting down.
#[derive(Clone)]
pub struct TrayHandle {
    hwnd: Arc<AtomicUsize>,
    queue: Arc<Mutex<VecDeque<TrayAction>>>,
}

impl TrayHandle {
    /// Diffs and updates the active tray icon slots on the tray thread.
    pub fn update_icons(&self, specs: Vec<TrayIconSpec>, style: TrayIconStyle) {
        self.push_action(TrayAction::Update { specs, style });
    }

    /// Displays a Windows notification balloon attached to the first active tray icon.
    pub fn show_notification(&self, title: &str, body: &str, is_warning: bool) {
        self.push_action(TrayAction::Notify {
            title: title.to_string(),
            body: body.to_string(),
            is_warning,
        });
    }

    /// Requests the tray message thread to remove its icons and exit.
    pub fn shutdown(&self) {
        let raw = self.hwnd.swap(0, Ordering::AcqRel);
        if raw != 0 {
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn push_action(&self, action: TrayAction) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.push_back(action);
        } else {
            return;
        }
        let raw = self.hwnd.load(Ordering::Acquire);
        if raw != 0 {
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_TRAY_DRAIN, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Sends a wake message to an already-running tray instance so it toggles its popup panel.
pub fn wake_existing_instance() -> bool {
    let class_name = to_wide(TRAY_CLASS_NAME);
    let Ok(hwnd) = (unsafe { FindWindowW(PCWSTR(class_name.as_ptr()), PCWSTR::null()) }) else {
        return false;
    };
    if hwnd.0.is_null() {
        return false;
    }
    let wake_msg_name = to_wide(WAKE_MSG_NAME);
    let wake_msg = unsafe { RegisterWindowMessageW(PCWSTR(wake_msg_name.as_ptr())) };
    if wake_msg == 0 {
        return false;
    }
    unsafe { PostMessageW(Some(hwnd), wake_msg, WPARAM(0), LPARAM(0)).is_ok() }
}

/// Owns the background tray message-window thread and cleans up all tray resources on drop.
pub struct TrayHost {
    handle: TrayHandle,
    thread: Option<JoinHandle<()>>,
}

impl TrayHost {
    /// Starts the dedicated tray message-loop thread.
    pub fn start<F>(on_command: F) -> Result<Self, WinShellError>
    where
        F: Fn(TrayCommand) + Send + Sync + 'static,
    {
        let on_command: Arc<dyn Fn(TrayCommand) + Send + Sync> = Arc::new(on_command);
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let hwnd_slot = Arc::new(AtomicUsize::new(0));

        let thread_queue = Arc::clone(&queue);
        let thread_hwnd = Arc::clone(&hwnd_slot);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), WinShellError>>();

        let thread = thread::Builder::new()
            .name("device-battery-tray".into())
            .spawn(move || {
                let class_name = to_wide(TRAY_CLASS_NAME);
                let hinstance = unsafe { GetModuleHandleW(None) }.ok();
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(tray_wndproc),
                    hInstance: hinstance.unwrap_or_default().into(),
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                // Ignore "already registered" errors across repeated start/stop cycles.
                let _ = unsafe { RegisterClassExW(&wc) };

                let taskbar_msg_name = to_wide("TaskbarCreated");
                let taskbar_created_msg =
                    unsafe { RegisterWindowMessageW(PCWSTR(taskbar_msg_name.as_ptr())) };
                let wake_msg_name = to_wide(WAKE_MSG_NAME);
                let wake_msg = unsafe { RegisterWindowMessageW(PCWSTR(wake_msg_name.as_ptr())) };

                let state = Box::new(TrayState {
                    on_command,
                    queue: thread_queue,
                    taskbar_created_msg,
                    wake_msg,
                    icons: BTreeMap::new(),
                });
                let state_ptr = Box::into_raw(state);

                // Use an invisible top-level window (never shown) rather than `HWND_MESSAGE`
                // so top-level `TaskbarCreated` broadcasts from Explorer restarts are delivered.
                let hwnd = match unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        PCWSTR(class_name.as_ptr()),
                        PCWSTR::null(),
                        WINDOW_STYLE(0),
                        0,
                        0,
                        0,
                        0,
                        None,
                        None,
                        hinstance.map(Into::into),
                        Some(state_ptr as *const core::ffi::c_void),
                    )
                } {
                    Ok(h) => h,
                    Err(err) => {
                        unsafe {
                            drop(Box::from_raw(state_ptr));
                        }
                        let _ = ready_tx.send(Err(WinShellError::WindowCreate(err.to_string())));
                        return;
                    }
                };

                thread_hwnd.store(hwnd.0 as usize, Ordering::Release);
                let _ = ready_tx.send(Ok(()));

                let mut msg = MSG::default();
                unsafe {
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                thread_hwnd.store(0, Ordering::Release);
            })
            .map_err(|err| WinShellError::TrayThread(err.to_string()))?;

        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Self {
                handle: TrayHandle {
                    hwnd: hwnd_slot,
                    queue,
                },
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(err) => {
                let raw = hwnd_slot.swap(0, Ordering::AcqRel);
                if raw != 0 {
                    let hwnd = HWND(raw as *mut core::ffi::c_void);
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
                let _ = thread.join();
                Err(WinShellError::TrayThread(format!(
                    "tray thread startup timed out: {err}"
                )))
            }
        }
    }

    /// Returns a cloneable handle to communicate with the tray thread.
    pub fn handle(&self) -> TrayHandle {
        self.handle.clone()
    }
}

impl Drop for TrayHost {
    fn drop(&mut self) {
        self.handle.shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TRAY_DRAIN => {
            if let Some(state) = unsafe { state_mut(hwnd) } {
                state.drain_queue(hwnd);
            }
            LRESULT(0)
        }
        WM_TRAY_CALLBACK => {
            // Release any `&mut TrayState` borrow before running `TrackPopupMenuEx`
            // (nested message loop) or `on_command` to prevent re-entrant aliasing.
            let pending = unsafe { state_mut(hwnd) }.and_then(|state| {
                let uid = wparam.0 as u32;
                let event = (lparam.0 & 0xFFFF) as u32;
                state.prepare_callback(hwnd, uid, event)
            });
            if let Some((on_command, action)) = pending {
                match action {
                    CallbackAction::Emit(cmd) => on_command(cmd),
                    CallbackAction::ContextMenu(uid, use_guid) => {
                        if let Some(cmd) = show_context_menu(hwnd, uid, use_guid) {
                            on_command(cmd);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            let ptr = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut TrayState };
            if !ptr.is_null() {
                let mut state = unsafe { Box::from_raw(ptr) };
                state.cleanup(hwnd);
            }
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => {
            let wake_action = unsafe { state_mut(hwnd) }.and_then(|state| {
                if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
                    state.readd_all(hwnd);
                    return Some(None);
                }
                if state.wake_msg != 0 && msg == state.wake_msg {
                    return Some(Some(state.prepare_wake(hwnd)));
                }
                None
            });
            if let Some(maybe_wake) = wake_action {
                if let Some((on_command, cmd)) = maybe_wake {
                    on_command(cmd);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

unsafe fn state_mut<'a>(hwnd: HWND) -> Option<&'a mut TrayState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayState };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &mut *ptr })
    }
}

fn slot_id(slot: TraySlot) -> u32 {
    slot as u32
}

fn slot_guid(uid: u32) -> Option<GUID> {
    match uid {
        1 => Some(GUID_SLOT_PRIMARY),
        2 => Some(GUID_SLOT_MOUSE),
        3 => Some(GUID_SLOT_KEYBOARD),
        _ => None,
    }
}

fn add_icon_prefer_guid(hwnd: HWND, uid: u32, hicon: HICON, tooltip: &str) -> Option<bool> {
    let nid_guid = build_icon_data(hwnd, uid, hicon, tooltip, true);
    if unsafe { Shell_NotifyIconW(NIM_ADD, &nid_guid).as_bool() } {
        return Some(true);
    }
    // Recover from a stale icon registration for the same executable path.
    delete_notify_icon(hwnd, uid, true);
    if unsafe { Shell_NotifyIconW(NIM_ADD, &nid_guid).as_bool() } {
        return Some(true);
    }
    // Fall back to plain (hWnd, uID) if another exe path already owns this GUID.
    let nid_plain = build_icon_data(hwnd, uid, hicon, tooltip, false);
    unsafe { Shell_NotifyIconW(NIM_ADD, &nid_plain).as_bool() }.then_some(false)
}

fn current_tray_icon_size() -> u32 {
    let metric = unsafe { GetSystemMetrics(SM_CXSMICON) };
    if metric <= 0 {
        32
    } else {
        metric.clamp(16, 64) as u32
    }
}

fn build_icon_data(
    hwnd: HWND,
    uid: u32,
    hicon: HICON,
    tooltip: &str,
    use_guid: bool,
) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: uid,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: hicon,
        ..Default::default()
    };
    if use_guid
        && let Some(guid) = slot_guid(uid)
    {
        nid.uFlags |= NIF_GUID;
        nid.guidItem = guid;
    }
    write_wide_fixed(&mut nid.szTip, tooltip);
    nid
}

fn delete_notify_icon(hwnd: HWND, uid: u32, use_guid: bool) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: uid,
        ..Default::default()
    };
    if use_guid
        && let Some(guid) = slot_guid(uid)
    {
        nid.uFlags = NIF_GUID;
        nid.guidItem = guid;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn destroy_icon(hicon: HICON) {
    if !hicon.is_invalid() {
        unsafe {
            let _ = DestroyIcon(hicon);
        }
    }
}

fn icon_anchor(hwnd: HWND, uid: u32, use_guid: bool) -> (i32, i32) {
    if use_guid
        && let Some(guid) = slot_guid(uid)
    {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            guidItem: guid,
            ..Default::default()
        };
        if let Ok(rect) = unsafe { Shell_NotifyIconGetRect(&id) } {
            let cx = (rect.left + rect.right) / 2;
            let cy = if rect.top > 0 { rect.top } else { rect.bottom };
            return (cx, cy);
        }
    }
    let id = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: hwnd,
        uID: uid,
        ..Default::default()
    };
    if let Ok(rect) = unsafe { Shell_NotifyIconGetRect(&id) } {
        let cx = (rect.left + rect.right) / 2;
        let cy = if rect.top > 0 { rect.top } else { rect.bottom };
        return (cx, cy);
    }
    cursor_pos()
}

fn cursor_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        (pt.x, pt.y)
    } else {
        (0, 0)
    }
}

fn show_context_menu(hwnd: HWND, uid: u32, use_guid: bool) -> Option<TrayCommand> {
    let menu = unsafe { CreatePopupMenu() }.ok()?;
    let label_toggle = to_wide("显示/隐藏面板");
    let label_refresh = to_wide("立即刷新");
    let label_layout = to_wide("切换布局（环形/条形）");
    let label_settings = to_wide("设置...");
    let label_quit = to_wide("退出");

    unsafe {
        let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE_POPUP, PCWSTR(label_toggle.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, MENU_REFRESH_NOW, PCWSTR(label_refresh.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE_LAYOUT, PCWSTR(label_layout.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN_SETTINGS, PCWSTR(label_settings.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, PCWSTR(label_quit.as_ptr()));
    }

    let (x, y) = cursor_pos();
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
    let flags = (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON).0;
    let selected = unsafe { TrackPopupMenuEx(menu, flags, x, y, hwnd, None) };
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }

    match selected.0 as usize {
        MENU_TOGGLE_POPUP => {
            let (anchor_x, anchor_y) = icon_anchor(hwnd, uid, use_guid);
            Some(TrayCommand::TogglePopup { anchor_x, anchor_y })
        }
        MENU_REFRESH_NOW => Some(TrayCommand::RefreshNow),
        MENU_TOGGLE_LAYOUT => Some(TrayCommand::ToggleLayout),
        MENU_OPEN_SETTINGS => Some(TrayCommand::OpenSettings),
        MENU_QUIT => Some(TrayCommand::Quit),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{TraySlot, slot_guid, slot_id};
    use windows_core::GUID;

    #[test]
    fn tray_slots_map_to_distinct_non_zero_guids() {
        let g1 = slot_guid(slot_id(TraySlot::Primary)).expect("primary guid");
        let g2 = slot_guid(slot_id(TraySlot::Mouse)).expect("mouse guid");
        let g3 = slot_guid(slot_id(TraySlot::Keyboard)).expect("keyboard guid");
        assert_ne!(g1, GUID::zeroed());
        assert_ne!(g2, GUID::zeroed());
        assert_ne!(g3, GUID::zeroed());
        assert_ne!(g1, g2);
        assert_ne!(g1, g3);
        assert_ne!(g2, g3);
        assert!(slot_guid(99).is_none());
    }
}
