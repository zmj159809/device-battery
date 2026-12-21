//! Lightweight Win32 `WM_DEVICECHANGE` hotplug watcher for USB / HID / Bluetooth changes.
//!
//! Spawns a tiny `HWND_MESSAGE` message-only window thread that registers for HID device
//! interface notifications and also listens to `DBT_DEVNODES_CHANGED` (which covers both
//! USB and Bluetooth PnP arrival/removal). Debounces event bursts before invoking `on_change`.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Devices::HumanInterfaceDevice::HidD_GetHidGuid;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, DBT_DEVNODES_CHANGED,
    DEV_BROADCAST_DEVICEINTERFACE_W, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW,
    GetMessageW, HWND_MESSAGE, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterDeviceNotificationW, TranslateMessage, UnregisterDeviceNotification,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_DESTROY, WM_DEVICECHANGE, WM_NCCREATE,
    WNDCLASSEXW,
};
use windows_core::PCWSTR;

const DEBOUNCE: Duration = Duration::from_millis(1200);

struct WatcherContext {
    on_change: Arc<dyn Fn() + Send + Sync>,
    last_fired: Mutex<Option<Instant>>,
    debounce: Duration,
}

impl WatcherContext {
    fn notify(&self) {
        let now = Instant::now();
        let should_fire = {
            let Ok(mut last) = self.last_fired.lock() else {
                return;
            };
            match *last {
                Some(prev) if now.duration_since(prev) < self.debounce => false,
                _ => {
                    *last = Some(now);
                    true
                }
            }
        };
        if should_fire {
            (self.on_change)();
        }
    }
}

/// Handle owning the background hotplug message-window thread. Dropping it stops the watcher cleanly.
pub struct HotplugWatcher {
    hwnd: Arc<AtomicUsize>,
    thread: Option<JoinHandle<()>>,
}

impl HotplugWatcher {
    pub fn start(on_change: impl Fn() + Send + Sync + 'static) -> Option<Self> {
        let ctx = Arc::new(WatcherContext {
            on_change: Arc::new(on_change),
            last_fired: Mutex::new(None),
            debounce: DEBOUNCE,
        });
        let hwnd_slot = Arc::new(AtomicUsize::new(0));
        let hwnd_out = Arc::clone(&hwnd_slot);

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();

        let thread = thread::Builder::new()
            .name("device-battery-hotplug".into())
            .spawn(move || {
                let class_name: Vec<u16> = OsStr::new("DeviceBatteryHotplugClass")
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();

                let hinstance = unsafe { GetModuleHandleW(None) }.ok();
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(hotplug_wndproc),
                    hInstance: hinstance.unwrap_or_default().into(),
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                // Ignore "already registered" errors across repeated start/stop cycles.
                let _ = unsafe { RegisterClassExW(&wc) };

                // Leak one Arc ref into GWLP_USERDATA; freed on WM_DESTROY.
                let ctx_ptr = Arc::into_raw(ctx) as *const core::ffi::c_void;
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
                        Some(HWND_MESSAGE),
                        None,
                        hinstance.map(Into::into),
                        Some(ctx_ptr),
                    )
                } {
                    Ok(h) => h,
                    Err(_) => {
                        unsafe {
                            drop(Arc::from_raw(ctx_ptr as *const WatcherContext));
                        }
                        let _ = ready_tx.send(false);
                        return;
                    }
                };

                hwnd_out.store(hwnd.0 as usize, Ordering::Release);

                // Register HID device interface notifications.
                let hid_guid = unsafe { HidD_GetHidGuid() };
                let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
                    dbcc_size: std::mem::size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
                    dbcc_devicetype: 0x0000_0005, // DBT_DEVTYP_DEVICEINTERFACE
                    dbcc_classguid: hid_guid,
                    ..Default::default()
                };
                let notify_handle = unsafe {
                    RegisterDeviceNotificationW(
                        hwnd.into(),
                        &filter as *const _ as *const core::ffi::c_void,
                        DEVICE_NOTIFY_WINDOW_HANDLE,
                    )
                }
                .ok();

                let _ = ready_tx.send(true);

                let mut msg = MSG::default();
                unsafe {
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                if let Some(nh) = notify_handle {
                    unsafe {
                        let _ = UnregisterDeviceNotification(nh);
                    }
                }
                hwnd_out.store(0, Ordering::Release);
            })
            .ok()?;

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(true) => Some(Self {
                hwnd: hwnd_slot,
                thread: Some(thread),
            }),
            _ => {
                let _ = thread.join();
                None
            }
        }
    }
}

impl Drop for HotplugWatcher {
    fn drop(&mut self) {
        let raw = self.hwnd.swap(0, Ordering::AcqRel);
        if raw != 0 {
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

unsafe extern "system" fn hotplug_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, GWLP_USERDATA, GetWindowLongPtrW, SetWindowLongPtrW,
    };

    match msg {
        WM_NCCREATE => {
            let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DEVICECHANGE => {
            let event = wparam.0 as u32;
            if matches!(
                event,
                DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE | DBT_DEVNODES_CHANGED
            ) {
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WatcherContext };
                if !ptr.is_null() {
                    let ctx = unsafe { &*ptr };
                    ctx.notify();
                }
            }
            LRESULT(1)
        }
        WM_CLOSE => {
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            let ptr = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const WatcherContext };
            if !ptr.is_null() {
                unsafe {
                    drop(Arc::from_raw(ptr));
                }
            }
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
