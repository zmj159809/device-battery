.DEFAULT_GOAL := help

SHELL := pwsh.exe
.SHELLFLAGS := -NoProfile -Command

INTERVAL ?= 15
OUT ?=
TARGET_DIR ?=

.PHONY: help build release test clippy check run run-visible demo \
	probe probe-all poll poll-json watch diagnose \
	assets pkg pkg-selfsign stop clean-dist

# --- 构建与检查 ---
help: ## 显示可用命令与说明
	@[Console]::OutputEncoding = [Text.UTF8Encoding]::new($$false); Write-Host 'device-battery Makefile:'; Get-Content -LiteralPath 'Makefile' -Encoding UTF8 | ForEach-Object { if ($$_ -match '^# ---\s*(.+?)\s*---$$') { Write-Host ''; Write-Host ($$Matches[1]) } elseif ($$_ -match '^([a-zA-Z0-9_-]+):.*?##\s*(.+)$$') { Write-Host ('  {0,-16} {1}' -f $$Matches[1], $$Matches[2]) } }

build: ## 编译 Debug 版
	cargo build -p device-battery

release: ## 编译 Release 版
	cargo build --release -p device-battery

test: ## 运行全工作区单元测试
	cargo test --workspace

clippy: ## 运行 Clippy 静态检查（-D warnings）
	cargo clippy --workspace --all-targets -- -D warnings

check: test clippy ## 依次执行 test 与 clippy

# --- 运行与调试 ---
run: ## 启动系统托盘版
	cargo run -p device-battery -- --tray

run-visible: ## 启动托盘版并立即显示面板
	cargo run -p device-battery -- --tray --start-visible

demo: ## 打开 UI 演示弹窗
	cargo run -p device-battery -- --ui-demo

stop: ## 停止正在运行的 device-battery.exe
	@Stop-Process -Name device-battery -Force -ErrorAction SilentlyContinue

# --- 硬件探测与诊断 ---
probe: ## 零写入硬件拓扑探测
	cargo run -p device-battery -- --probe

probe-all: ## 探测全部 HID 接口
	cargo run -p device-battery -- --probe --all

poll: ## 单次实时电量轮询
	cargo run -p device-battery -- --poll

poll-json: ## 单次实时电量轮询（JSON）
	cargo run -p device-battery -- --poll --json

watch: ## 持续监听电量（可用 INTERVAL=30 覆盖，默认 15s）
	cargo run -p device-battery -- --watch --interval $(INTERVAL)

diagnose: ## 导出脱敏诊断报告（可用 OUT=diag.json 写入文件）
	@if ('$(OUT)' -ne '') { cargo run -p device-battery -- --diagnose --out '$(OUT)' } else { cargo run -p device-battery -- --diagnose }

# --- 资源与打包 ---
assets: ## 重新生成 assets/app.ico 与 MSIX PNG 资源
	python packaging/generate_assets.py

pkg: ## 生成 ZIP / setup.exe / MSIX（未签名，可传 TARGET_DIR=...）
	@if ('$(TARGET_DIR)' -ne '') { pwsh -File packaging/build-release.ps1 -TargetDir '$(TARGET_DIR)' } else { pwsh -File packaging/build-release.ps1 }

pkg-selfsign: ## 生成三种安装包并对 MSIX 自签名（默认复用 .local-cert/，传 NEW_CERT=1 强制重签）
	@if ('$(NEW_CERT)' -eq '1') { if ('$(TARGET_DIR)' -ne '') { pwsh -File packaging/build-release.ps1 -SelfSign -NewCert -TargetDir '$(TARGET_DIR)' } else { pwsh -File packaging/build-release.ps1 -SelfSign -NewCert } } else { if ('$(TARGET_DIR)' -ne '') { pwsh -File packaging/build-release.ps1 -SelfSign -TargetDir '$(TARGET_DIR)' } else { pwsh -File packaging/build-release.ps1 -SelfSign } }

clean-dist: ## 清理 dist/ 打包输出目录
	@if (Test-Path dist) { Remove-Item dist -Recurse -Force; Write-Host 'dist/ removed' } else { Write-Host 'dist/ not found' }
