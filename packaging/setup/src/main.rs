#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IPersistFile,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    IDNO, IDOK, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_OKCANCEL,
    MB_YESNO, MessageBoxW,
};
use windows_core::{Interface, PCWSTR};

const APP_NAME: &str = "Device Battery";
const EXE_NAME: &str = "device-battery.exe";
const UNINSTALL_EXE_NAME: &str = "uninstall.exe";
const UNINSTALL_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\DeviceBattery";
const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "DeviceBattery";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const PAYLOAD_EXE: &[u8] = include_bytes!(env!("DEVICE_BATTERY_PAYLOAD"));

fn app_version() -> &'static str {
    option_env!("DEVICE_BATTERY_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn msg_box(title: &str, body: &str, flags: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE) -> windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_RESULT {
    let t = to_wide(title);
    let b = to_wide(body);
    unsafe { MessageBoxW(None, PCWSTR(b.as_ptr()), PCWSTR(t.as_ptr()), flags) }
}

fn default_install_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local).join("Programs").join("DeviceBattery")
    } else {
        PathBuf::from(r"C:\DeviceBattery")
    }
}

fn start_menu_shortcut() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Device Battery.lnk"),
    )
}

fn desktop_shortcut() -> Option<PathBuf> {
    let profile = std::env::var_os("USERPROFILE")?;
    Some(PathBuf::from(profile).join("Desktop").join("Device Battery.lnk"))
}

fn stop_running_app() {
    let _ = Command::new("taskkill")
        .args(["/IM", EXE_NAME, "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    std::thread::sleep(std::time::Duration::from_millis(350));
}

fn create_shortcut(lnk_path: &Path, target: &Path, work_dir: &Path, desc: &str) -> Result<(), String> {
    if let Some(parent) = lnk_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create shortcut dir failed: {e}"))?;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Result<(), String> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("CoCreateInstance(ShellLink) failed: {e}"))?;
            let w_target = to_wide(&target.to_string_lossy());
            let w_dir = to_wide(&work_dir.to_string_lossy());
            let w_desc = to_wide(desc);
            link.SetPath(PCWSTR(w_target.as_ptr()))
                .map_err(|e| format!("SetPath failed: {e}"))?;
            link.SetWorkingDirectory(PCWSTR(w_dir.as_ptr()))
                .map_err(|e| format!("SetWorkingDirectory failed: {e}"))?;
            link.SetDescription(PCWSTR(w_desc.as_ptr()))
                .map_err(|e| format!("SetDescription failed: {e}"))?;
            link.SetIconLocation(PCWSTR(w_target.as_ptr()), 0)
                .map_err(|e| format!("SetIconLocation failed: {e}"))?;

            let persist: IPersistFile = link
                .cast()
                .map_err(|e| format!("cast IPersistFile failed: {e}"))?;
            let w_lnk = to_wide(&lnk_path.to_string_lossy());
            persist
                .Save(PCWSTR(w_lnk.as_ptr()), true)
                .map_err(|e| format!("IPersistFile::Save failed: {e}"))?;
            Ok(())
        })();
        CoUninitialize();
        result
    }
}

fn set_reg_sz(
    hkey: windows::Win32::System::Registry::HKEY,
    name: &str,
    value: &str,
) -> Result<(), String> {
    let w_name = to_wide(name);
    let w_val = to_wide(value);
    let bytes = unsafe {
        std::slice::from_raw_parts(w_val.as_ptr() as *const u8, w_val.len() * 2)
    };
    let status = unsafe { RegSetValueExW(hkey, PCWSTR(w_name.as_ptr()), None, REG_SZ, Some(bytes)) };
    if status.is_ok() {
        Ok(())
    } else {
        Err(format!("RegSetValueExW({name}) failed: {status:?}"))
    }
}

fn set_reg_dword(
    hkey: windows::Win32::System::Registry::HKEY,
    name: &str,
    value: u32,
) -> Result<(), String> {
    let w_name = to_wide(name);
    let bytes = value.to_le_bytes();
    let status = unsafe {
        RegSetValueExW(hkey, PCWSTR(w_name.as_ptr()), None, REG_DWORD, Some(&bytes))
    };
    if status.is_ok() {
        Ok(())
    } else {
        Err(format!("RegSetValueExW({name}) failed: {status:?}"))
    }
}

fn write_uninstall_entry(install_dir: &Path, exe_path: &Path, uninstall_path: &Path, kb_size: u32) -> Result<(), String> {
    let subkey = to_wide(UNINSTALL_SUBKEY);
    let mut hkey = windows::Win32::System::Registry::HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            None,
            windows::Win32::System::Registry::REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(format!("RegCreateKeyExW failed: {status:?}"));
    }

    let uninstall_cmd = format!("\"{}\" --uninstall", uninstall_path.display());
    let quiet_uninstall_cmd = format!("\"{}\" --uninstall /S", uninstall_path.display());
    let res = (|| {
        set_reg_sz(hkey, "DisplayName", APP_NAME)?;
        set_reg_sz(hkey, "DisplayVersion", app_version())?;
        set_reg_sz(hkey, "Publisher", "device-battery")?;
        set_reg_sz(hkey, "InstallLocation", &install_dir.to_string_lossy())?;
        set_reg_sz(hkey, "DisplayIcon", &format!("{},0", exe_path.display()))?;
        set_reg_sz(hkey, "UninstallString", &uninstall_cmd)?;
        set_reg_sz(hkey, "QuietUninstallString", &quiet_uninstall_cmd)?;
        set_reg_dword(hkey, "EstimatedSize", kb_size)?;
        set_reg_dword(hkey, "NoModify", 1)?;
        set_reg_dword(hkey, "NoRepair", 1)?;
        Ok(())
    })();
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    res
}

fn remove_uninstall_entry() {
    let subkey = to_wide(UNINSTALL_SUBKEY);
    unsafe {
        let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()));
    }
}

fn remove_matching_startup_entry(install_dir: &Path) {
    let subkey = to_wide(RUN_SUBKEY);
    let val_name = to_wide(RUN_VALUE);
    let mut hkey = windows::Win32::System::Registry::HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ | KEY_SET_VALUE,
            &mut hkey,
        )
    }
    .is_err()
    {
        return;
    }

    let mut buf = [0u16; 1024];
    let mut byte_len = (buf.len() * 2) as u32;
    if unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
    }
    .is_ok()
    {
        let u16_len = (byte_len as usize / 2).min(buf.len());
        let end = buf[..u16_len]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(u16_len);
        let cmd = String::from_utf16_lossy(&buf[..end]).to_ascii_lowercase();
        let needle = install_dir.to_string_lossy().to_ascii_lowercase();
        if cmd.contains(&needle) {
            unsafe {
                let _ = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
            }
        }
    }
    unsafe {
        let _ = RegCloseKey(hkey);
    }
}

fn run_install(install_dir: &Path, silent: bool) -> Result<(), String> {
    let desktop_choice = if silent {
        false
    } else {
        let intro = format!(
            "即将安装 {APP_NAME} v{}\n\n安装位置：\n{}\n\n安装完成后可在 Windows 设置 → 应用 中随时卸载。",
            app_version(),
            install_dir.display()
        );
        if msg_box(
            &format!("{APP_NAME} 安装向导"),
            &intro,
            MB_OKCANCEL | MB_ICONINFORMATION,
        ) != IDOK
        {
            return Ok(());
        }
        msg_box(
            &format!("{APP_NAME} 安装向导"),
            "是否同时在桌面创建快捷方式？",
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
    };

    stop_running_app();
    fs::create_dir_all(install_dir).map_err(|e| format!("无法创建安装目录: {e}"))?;

    let exe_path = install_dir.join(EXE_NAME);
    let tmp_exe = install_dir.join("device-battery.exe.tmp");
    fs::write(&tmp_exe, PAYLOAD_EXE).map_err(|e| format!("写入程序文件失败: {e}"))?;
    let _ = fs::remove_file(&exe_path);
    fs::rename(&tmp_exe, &exe_path).map_err(|e| format!("更新程序文件失败: {e}"))?;

    let current_exe = std::env::current_exe().map_err(|e| format!("无法定位安装器: {e}"))?;
    let uninstall_path = install_dir.join(UNINSTALL_EXE_NAME);
    if current_exe != uninstall_path {
        let _ = fs::copy(&current_exe, &uninstall_path);
    }

    if let Some(lnk) = start_menu_shortcut() {
        let _ = create_shortcut(&lnk, &exe_path, install_dir, "无线外设电量托盘监控");
    }
    if desktop_choice && let Some(lnk) = desktop_shortcut() {
        let _ = create_shortcut(&lnk, &exe_path, install_dir, "无线外设电量托盘监控");
    }

    let kb_size = (PAYLOAD_EXE.len() / 1024).max(1) as u32;
    write_uninstall_entry(install_dir, &exe_path, &uninstall_path, kb_size)?;

    if !silent {
        let done = format!(
            "{APP_NAME} v{} 已安装完成。\n\n是否立即启动托盘程序？",
            app_version()
        );
        if msg_box(
            &format!("{APP_NAME} 安装完成"),
            &done,
            MB_YESNO | MB_ICONINFORMATION,
        ) == IDYES
        {
            let _ = Command::new(&exe_path).current_dir(install_dir).spawn();
        }
    }
    Ok(())
}

fn run_uninstall(silent: bool) -> Result<(), String> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(default_install_dir);

    if !silent {
        let prompt = format!(
            "确定要卸载 {APP_NAME} 吗？\n\n将移除程序文件、快捷方式及卸载项；配置文件（%APPDATA%\\device-battery）会被保留。"
        );
        if msg_box(
            &format!("{APP_NAME} 卸载"),
            &prompt,
            MB_YESNO | MB_ICONQUESTION,
        ) == IDNO
        {
            return Ok(());
        }
    }

    stop_running_app();
    remove_matching_startup_entry(&exe_dir);
    remove_uninstall_entry();

    if let Some(lnk) = start_menu_shortcut() {
        let _ = fs::remove_file(lnk);
    }
    if let Some(lnk) = desktop_shortcut() {
        let _ = fs::remove_file(lnk);
    }

    let _ = fs::remove_file(exe_dir.join(EXE_NAME));

    // Defer folder removal briefly so Windows releases uninstall.exe after exit.
    // Guard against accidentally targeting a drive root or directory missing uninstall.exe.
    if exe_dir.parent().is_some()
        && exe_dir.file_name().is_some()
        && exe_dir.join(UNINSTALL_EXE_NAME).is_file()
    {
        let dir_str = exe_dir.to_string_lossy().replace('"', "");
        let script = format!("ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{dir_str}\"");
        let _ = Command::new("cmd.exe")
            .args(["/C", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }

    if !silent {
        msg_box(
            &format!("{APP_NAME} 卸载完成"),
            "已完成卸载。",
            MB_OK | MB_ICONINFORMATION,
        );
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let silent = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("/S") || a == "--silent");
    let uninstall = args
        .iter()
        .any(|a| a == "--uninstall" || a.eq_ignore_ascii_case("/uninstall"));
    let custom_dir = args
        .iter()
        .find_map(|a| a.strip_prefix("/D=").or_else(|| a.strip_prefix("--dir=")))
        .map(|s| PathBuf::from(s.trim_matches('"')));

    let result = if uninstall {
        run_uninstall(silent)
    } else {
        let install_dir = custom_dir.unwrap_or_else(default_install_dir);
        run_install(&install_dir, silent)
    };

    if let Err(err) = result {
        if !silent {
            msg_box(&format!("{APP_NAME} 安装错误"), &err, MB_OK | MB_ICONERROR);
        }
        std::process::exit(1);
    }
}
