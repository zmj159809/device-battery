use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(path) = env::var("RC_EXE") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(out) = Command::new("rc.exe").arg("/?").output()
        && (out.status.success() || !out.stdout.is_empty() || !out.stderr.is_empty())
    {
        return Some(PathBuf::from("rc.exe"));
    }
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = fs::read_dir(kits_bin)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path().join("x64").join("rc.exe"))
        .filter(|p| p.is_file())
        .collect();
    versions.sort();
    versions.pop()
}

fn rc_escape(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "\\\\")
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/app.ico");
    println!("cargo:rerun-if-env-changed=DEVICE_BATTERY_PAYLOAD");
    println!("cargo:rerun-if-env-changed=DEVICE_BATTERY_VERSION");

    let payload = env::var("DEVICE_BATTERY_PAYLOAD")
        .expect("set DEVICE_BATTERY_PAYLOAD to the release device-battery.exe path");
    println!("cargo:rerun-if-changed={payload}");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir.join("../../assets/app.ico");
    let Some(rc_exe) = find_rc_exe() else {
        println!("cargo:warning=rc.exe not found; skipping setup icon/version embedding");
        return;
    };
    if !ico_path.is_file() {
        println!("cargo:warning=missing app.ico; skipping setup icon/version embedding");
        return;
    }

    let ver_str = env::var("DEVICE_BATTERY_VERSION")
        .unwrap_or_else(|_| env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into()));
    let mut parts = ver_str.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(1);
    let patch = parts.next().unwrap_or(0);

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("setup.rc");
    let res_path = out_dir.join("setup.res");

    let rc_content = format!(
        r#"1 ICON "{ico}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "device-battery"
            VALUE "FileDescription", "Device Battery Setup"
            VALUE "FileVersion", "{ver_str}"
            VALUE "InternalName", "device-battery-setup"
            VALUE "OriginalFilename", "device-battery-setup.exe"
            VALUE "ProductName", "Device Battery"
            VALUE "ProductVersion", "{ver_str}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#,
        ico = rc_escape(&ico_path.canonicalize().unwrap_or(ico_path))
    );

    fs::write(&rc_path, rc_content).expect("write setup.rc");
    let output = Command::new(&rc_exe)
        .args(["/nologo", "/fo"])
        .arg(&res_path)
        .arg(&rc_path)
        .output()
        .expect("run rc.exe");
    if !output.status.success() {
        panic!(
            "rc.exe failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    println!("cargo:rustc-link-arg-bins={}", res_path.display());
}
