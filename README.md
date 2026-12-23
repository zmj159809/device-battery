# Device Battery

轻量级 Windows 无线外设电量托盘监控工具（Rust + CPUI + Win32 原生托盘）。

## 功能特性

- **多协议硬件采集**：
  - 罗技 HID++ 无线鼠标/键盘
  - 狼蛛 / BY 共享 `3554:FA09` 2.4G 无线键盘（含通用型号充电状态校验解析）
  - 狼蛛 Sonix / HFD 扩展协议族
  - 新增协议（待实机复验）：ATK A9 Air+ 鼠标 `373B:1278`、HyperX Cloud Alpha Wireless 耳机 `03F0:098D`、VGN 2.4G 键盘 `320F:5088`（同 ID 的其他型号不保证兼容）
  - Sony DualSense、DualSense Edge、DualShock 4（待实机复验）：按 USB / 蓝牙完整输入报告的电量档位估算百分比。仅 DualSense / Edge 蓝牙在被动监听未取得有效电量且报告描述符匹配时，每轮最多读取一次校准 Feature `0x05`，可能使手柄进入扩展模式；随后再监听 `0x31`，不发送输出报告。USB 和 DualShock 4 保持被动监听
  - 上述新增设备最多并发查询 4 台。能通过 USB 物理父设备、HID 路径或唯一蓝牙设备容器确认同一设备时，优先使用专用协议的实时读数，再使用标准 HID 或 Windows 蓝牙读数
  - 标准 HID Battery Usage 页面
  - Windows 原生蓝牙 PnP 电量读取
- **系统托盘常驻**：
  - 固定 `NIF_GUID` 托盘槽位（单图标 `Primary` / 分图标 `Mouse` + `Keyboard`），减少移动程序或切换模式后任务栏设置出现重复旧条目
  - 三种托盘图标样式：纯数字、图标+数字、纯电池图标；充电态带金色闪电角标与绿色标识
  - 单实例互斥；重复启动时自动唤醒已有实例的弹窗面板
  - Explorer 重启后自动监听 `TaskbarCreated` 恢复托盘图标
  - 低电量提醒（5% 迟滞防抖）与充电上限提醒（关闭 / 80% / 85% / 90%）
- **设置与持久化**：
  - 配置文件路径：`%APPDATA%\device-battery\config.toml`
  - 支持主题、弹窗布局（环形/条形）、分图标开关、轮询间隔、低电量阈值、开机自启（`HKCU\...\Run`）、设备别名/隐藏/排序
- **零写入探测与脱敏诊断**：
  - 支持 `--probe`、`--poll`、`--watch` 与 `--diagnose` 导出脱敏硬件报告

## 命令行参数

```text
device-battery [--tray] [--opaque] [--start-visible]   启动系统托盘常驻模式（默认）
device-battery --probe [--all|--json]                  零写入硬件拓扑探测
device-battery --poll [--json]                         单次实时电量轮询
device-battery --watch [--interval 秒] [--max-polls 次] 持续监听电量变化
device-battery --diagnose [--out 路径]                 导出脱敏诊断报告（JSON）
device-battery --ui-demo [--opaque]                    打开 UI 演示弹窗
device-battery --version, -V                           显示版本号
device-battery --help, -h                              显示帮助信息
```

## 安装与分发（三种打包格式）

运行一键打包脚本在 `dist/` 目录生成全部三种安装包：

```powershell
pwsh -File packaging\build-release.ps1
```

产物说明：

1. **便携版 ZIP**（`device-battery-v<ver>-x64-portable.zip`）
   解压即可运行 `device-battery.exe`，无需安装。
2. **安装程序 EXE**（`device-battery-v<ver>-x64-setup.exe`）
   原生 Windows 独立安装器（内嵌主程序），支持：
   - 默认安装到 `%LOCALAPPDATA%\Programs\DeviceBattery`（可用 `/D=<路径>` 指定）
   - 创建开始菜单（及可选桌面）快捷方式
   - 注册 Windows「设置 → 应用 → 已安装的应用」卸载项
   - 支持静默安装 `/S` 与静默卸载 `uninstall.exe --uninstall /S`
   - 另附 `packaging/inno/device-battery.iss` 供需要 Inno Setup 时编译
3. **MSIX 安装包**（`device-battery-v<ver>-x64.msix`）
   通过 Windows SDK `makeappx.exe` 生成。
   - **签名说明**：Windows 侧载安装 MSIX 要求安装包已由受信任证书签名。
     - 生产/发布签名：`pwsh -File packaging\build-release.ps1 -CertPfx <证书.pfx> -CertPassword <密码> -Publisher "<证书Subject>"`
     - 本地测试自签名：`pwsh -File packaging\build-release.ps1 -SelfSign`（默认复用 `.local-cert/device-battery-dev-selfsigned.pfx` 便于覆盖升级，同时导出无私钥免密码的 `.cer` 公钥证书；如需强制重新生成可加 `-NewCert` 或 `make pkg-selfsign NEW_CERT=1`；脚本不会自动改动系统受信任根证书库）。

## 任务栏常驻显示提示

- 默认开启**分图标显示**，同时检测到鼠标和键盘时会注册两个固定 GUID 槽位，需要在 **Windows 设置 → 个性化 → 任务栏 → 其他系统托盘图标** 中打开两个对应开关（或直接从 `^` 折叠区拖到任务栏）。
- 如只需占用 1 个图标位置，可在程序「设置」中关闭**分图标显示**，此时悬停 tooltip 会同时列出全部设备电量。

## 开发与测试

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets
cargo build --release -p device-battery
```

重新生成 `assets/app.ico` 与 MSIX PNG 资源：

```powershell
python packaging\generate_assets.py
```
