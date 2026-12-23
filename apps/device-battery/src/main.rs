#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod demo;
mod diagnose;
mod probe;
mod tray_app;

use core_model::REPO_URL;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(all(windows, not(debug_assertions)))]
fn maybe_attach_console() {
    win_shell::attach_parent_console_if_missing();
}

#[cfg(not(all(windows, not(debug_assertions))))]
fn maybe_attach_console() {}

pub(crate) fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn print_help() {
    println!(
        "device-battery v{} — 无线外设电量托盘监控\n\
         用法：\n\
         \tdevice-battery [--tray] [--opaque] [--start-visible]   启动系统托盘常驻模式（默认）\n\
         \tdevice-battery --probe [--all|--json]                  零写入硬件拓扑探测\n\
         \tdevice-battery --poll [--json]                         单次实时电量轮询\n\
         \tdevice-battery --watch [--interval 秒] [--max-polls 次] 持续监听电量变化\n\
         \tdevice-battery --diagnose [--out 路径]                 导出脱敏诊断报告（JSON）\n\
         \tdevice-battery --ui-demo [--opaque]                    打开 UI 演示弹窗\n\
         \tdevice-battery --version, -V                           显示版本号\n\
         \tdevice-battery --help, -h                              显示帮助信息\n\n\
         常用选项：\n\
         \t--opaque          使用标准不透明窗口边框\n\
         \t--start-visible   启动托盘模式时立即显示面板\n\
         \t--all             探测时显示全部 HID 接口\n\
         \t--json            以 JSON 格式输出结果\n\n\
         项目仓库：{REPO_URL}",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let is_cli = args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--probe"
                | "--poll"
                | "--watch"
                | "--diagnose"
                | "--ui-demo"
                | "--help"
                | "-h"
                | "--version"
                | "-V"
        )
    });
    if is_cli {
        maybe_attach_console();
    }

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("device-battery {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return;
    }

    if args.iter().any(|a| a == "--diagnose") {
        let out_path = args
            .windows(2)
            .find(|w| w[0] == "--out")
            .map(|w| w[1].as_str());
        diagnose::run_diagnose(out_path);
        return;
    }

    if args.iter().any(|a| a == "--probe") {
        let json_mode = args.iter().any(|a| a == "--json");
        let show_all = args.iter().any(|a| a == "--all");
        probe::run_probe(json_mode, show_all);
        return;
    }

    if args.iter().any(|a| a == "--poll") {
        let json_mode = args.iter().any(|a| a == "--json");
        probe::run_poll(json_mode);
        return;
    }

    if args.iter().any(|a| a == "--watch") {
        let interval = args
            .windows(2)
            .find(|w| w[0] == "--interval")
            .and_then(|w| w[1].parse::<u64>().ok())
            .unwrap_or(15);
        let max_polls = args
            .windows(2)
            .find(|w| w[0] == "--max-polls")
            .and_then(|w| w[1].parse::<usize>().ok());
        probe::run_watch(interval, max_polls);
        return;
    }

    if args.iter().any(|a| a == "--ui-demo") {
        let opaque = args.iter().any(|a| a == "--opaque");
        demo::run_demo(opaque);
        return;
    }

    let opaque = args.iter().any(|a| a == "--opaque");
    let start_visible = args.iter().any(|a| a == "--start-visible");
    tray_app::run_tray(opaque, start_visible);
}
