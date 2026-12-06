# ScreenHop Agent 指南

适用范围：仓库根目录及所有子目录。

<!-- codebase-memory-mcp:start -->
## Codebase Knowledge Graph (codebase-memory-mcp)

本项目使用 `codebase-memory-mcp` 维护代码库知识图谱。做代码发现时，始终优先使用 MCP 图谱工具，再考虑 `rg`、`find` 等文本搜索。

### 优先级

1. `search_graph`：按模式查找函数、类、路由、变量。
2. `trace_path`：追踪函数的调用方或被调用方。
3. `get_code_snippet`：读取指定函数或类的源码片段。
4. `query_graph`：用 Cypher 查询复杂关系。
5. `get_architecture`：获取项目高层架构摘要。

### 何时降级到文本搜索

- 搜索字符串字面量、错误信息或配置值。
- 搜索非代码文件，例如 Dockerfile、shell 脚本和配置文件。
- MCP 图谱结果不足以回答问题。

### 示例

- 查找 handler：`search_graph(name_pattern=".*OrderHandler.*")`
- 追踪调用方：`trace_path(function_name="OrderHandler", direction="inbound")`
- 读取源码：`get_code_snippet(qualified_name="pkg/orders.OrderHandler")`
<!-- codebase-memory-mcp:end -->

## 项目概述

**ScreenHop** 是一个跨平台桌面应用（macOS & Windows），通过鼠标中键点击实现窗口在多显示器之间的快速移动。使用 Rust 构建，追求高性能。

- **仓库**: https://github.com/EcoRoundDev/ScreenHop
- **版本**: 1.1.7
- **许可证**: MIT

## 架构

```
ScreenHop/
├── Cargo.toml     # Root workspace + package config（含 macos-dev feature）
├── build.rs       # Windows 图标/清单嵌入（embed-resource）
├── scripts/       # macOS 开发构建与代码签名脚本
├── src/           # 主工程逻辑（合并自原 app 与 core）
│   ├── main.rs              # 入口点，单实例，启动提权，自启动对账
│   ├── lib.rs               # 共享模块重导出与 app_id/app_name/is_dev_build
│   ├── app.rs               # 核心业务引擎：鼠标钩子安装 + 窗口移动逻辑
│   ├── config.rs            # AppConfig（TOML 序列化，加载/保存）
│   ├── macos_permissions.rs # macOS 辅助功能引导、定位与重启辅助
│   ├── macos_runtime.rs     # macOS CGEventTap 状态机与健康自愈
│   ├── macros.rs            # 旧版原生弹窗宏（生产 UI 已迁移至 slint_ui）
│   ├── monitor.rs           # 显示器几何计算
│   ├── single_instance.rs   # 跨平台单实例互斥与提权重启交接
│   ├── slint_ui.rs          # 全自绘 Slint 界面与弹窗体系
│   ├── tray.rs              # 系统托盘菜单与事件循环
│   └── updater.rs           # 自动更新检查与后台替换（GitHub releases）
└── crates/
    └── platform/  # 平台抽象层 + 各系统具体实现
        └── src/
            ├── lib.rs        # 核心 trait：MouseHook, WindowManager, HitTester, AutoStart 等
            ├── macos/        # macOS 平台实现 (CGEventTap, AXUIElement, SMAppService 等)
            └── windows/      # Windows 平台实现 (Win32, WH_MOUSE_LL, 注册表/计划任务, UAC 提权)
```

## 构建命令

### macOS (Apple Silicon)
```bash
cargo bundle --release --target aarch64-apple-darwin
codesign --force --deep --sign - target/aarch64-apple-darwin/release/bundle/osx/ScreenHop.app
```

### macOS (Intel)
```bash
cargo bundle --release --target x86_64-apple-darwin
codesign --force --deep --sign - target/x86_64-apple-darwin/release/bundle/osx/ScreenHop.app
```

### macOS (Universal Binary)
```bash
# 构建两种架构后用 lipo 合并
# 完整 CI 流程见 .github/workflows/build.yml
```

### Windows
```bash
cargo build --release --target x86_64-pc-windows-msvc
```

## 代码规范

- **注释原则**：默认**不加注释**，除非明确要求或涉及 `unsafe` 块必须说明的安全不变量。
- **依赖、锁文件与版本管理**：
  - 优先使用根 `Cargo.toml` 中定义的 `[workspace.dependencies]`；保持离线可构建，不引入 `slint-build` 等额外构建期依赖（Slint 界面集中在 `src/slint_ui.rs` 的 `slint::slint!` 宏中维护）。
  - 保持 `Cargo.lock` 稳定，仅启用已缓存依赖的内部特性（如 `windows` crate 的 `Win32_*` feature），不无故升级锁文件。
  - 版本号单一来源：发版或升版本时须同步更新 `Cargo.toml` 的 `[workspace.package].version`、`[package.metadata.bundle].version` 与本文档（CI 校验 tag 与版本一致）。
  - 应用标识单一来源：统一通过 `screenhop::app_id()`、`screenhop::app_name()`、`screenhop::is_dev_build()` 获取，禁止硬编码包名或应用名称。
- **跨平台隔离与可测试性**：
  - 平台抽象放在 `crates/platform`，平台相关代码使用 `#[cfg(target_os = "...")]` 隔离，兼顾 Windows（`x86_64` / `i686` / `aarch64`）与 macOS（`aarch64` / `x86_64`）。
  - **副作用后端抽象**：涉及注册表、计划任务、系统钩子等外部状态的模块必须抽象后端 trait（如 `RegistryBackend`、`TaskBackend`、`macos_runtime::Backend`），单测注入内存 Mock；**严禁单元测试读写宿主机真实启动项或触发 UAC/系统弹窗**。
  - 内部重启/辅助启动参数统一使用 `--screenhop-*` 命名空间（如 `--screenhop-relaunch-after`、`--screenhop-elevated-relaunch`）。
- **错误处理、优雅退出与崩溃日志**：
  - 统一使用 `anyhow::Result<T>` 配合 `.context("中文上下文")` / `.with_context(...)` 传播错误；面向用户的提示使用简明中文。
  - 事件循环、托盘回调与后台任务中禁止对运行期可失败操作使用裸 `.unwrap()` / `.expect()`（编译期 `include_bytes!` 静态资源除外）。
  - 事件循环运行期退出优先调用 `slint::quit_event_loop()`，确保定时器、钩子与单实例锁句柄按作用域正常释放。
  - Release Profile 保持 unwind（不设 `panic = "abort"`），确保 `std::panic::set_hook` 将崩溃信息写入 `TEMP/screenhop_fatal_err.log`（开发版为 `screenhop_dev_fatal_err.log`）。
- **状态驱动与并发/性能纪律**：
  - **以 OS 真实状态为准**：自启动、系统权限（macOS 辅助功能 / Windows 管理员令牌）、系统明暗主题须读取 OS 真实状态并在启动时对账（`reconcile`），`AppConfig` 仅持久化用户期望。
  - **UI 主线程零阻塞**：网络请求、文件解压、子进程或模态提权调用一律放后台线程；Windows 下拉起控制台子进程须加 `CREATE_NO_WINDOW`（或 `-WindowStyle Hidden`）防止闪黑框。
  - 持有 `Mutex<AppConfig>` 锁期间仅做内存读写或快照拷贝，立即释放锁后再执行耗时操作或 UI 刷新；日志严禁打印代理密码等敏感字段。
- **单实例**：Windows 使用 `Local\{screenhop::app_id()}` 命名互斥体（`ERROR_ACCESS_DENIED` 与 `ERROR_ALREADY_EXISTS` 均视为已有实例）；macOS 使用 `127.0.0.1:57832` TCP 端口锁。

## 设计样式规范

### 总体设计原则

- **全自绘去原生**：除 `MainWindow` 常规页用于纵向滚动承载的 `ScrollView` 容器外，禁止引入 `std-widgets.slint` 的原生外观交互控件（`Button`、`CheckBox`、`LineEdit`、`ComboBox`、`GroupBox` 等），全部交互控件与弹窗均使用自绘组件（仅系统托盘右键菜单保留 `muda` 原生菜单以符合平台习惯）。
- **无边框窗口契约**：所有窗口与弹窗统一设置 `no-frame: true`、`background: Theme.bg`、`default-font-family: Theme.font-family`，顶部必须挂载 `AppTitleBar`；独立弹窗外层须包 `1px` `Theme.border` 描边容器，避免叠在同色背景窗口上时边缘融合。

### 设计令牌（`Theme` 全局单例）

| 维度 | 令牌 | 浅色（Light） | 深色（Dark） | 说明 |
|------|------|---------------|--------------|------|
| 色彩 | `bg` | `#FFFFFF` | `#1C1C1E` | 窗口主背景、卡片背景、分段选中底色 |
| 色彩 | `surface` / `surface-hover` | `#F5F5F7` / `#ECECEF` | `#2C2C2E` / `#3A3A3C` | 标题栏、侧边栏、输入框、次按钮底色与悬停色 |
| 色彩 | `primary` / `primary-hover` | `#2F6BFF` / `#1F5AEE` | `#4A84FF` / `#6698FF` | 主按钮、开关激活、进度条、导航选中色 |
| 色彩 | `primary-muted` | `#C9D8FF` | `#22345C` | 主色弱化态 |
| 色彩 | `text` / `text-secondary` | `#1D1D1F` / `#6E6E73` | `#F5F5F7` / `#A1A1A6` | 主文案 / 副文案、表单标签、禁用态文字 |
| 色彩 | `text-on-accent` | `#FFFFFF` | `#FFFFFF` | 主按钮与危险按钮文字色 |
| 色彩 | `border` / `track` | `#D2D2D7` / `#E3E3E8` | `#3A3A3C` / `#3A3A3C` | `1px` 容器描边 / 滑块与开关轨道底色 |
| 色彩 | `danger` / `danger-hover` | `#E5484D` / `#D93A3F` | `#E5484D` / `#D93A3F` | 错误/权限警示色、危险按钮、关闭按钮悬停底色 |
| 色彩 | `toast-bg` | `#1D1D1F` | `#3A3A3C` | 底部轻量提示胶囊底色 |
| 字体 | `font-family` | Windows: `Microsoft YaHei UI` / macOS: `Hiragino Sans GB` | 同左 | 由 `initialize_window_style` 按平台注入 |
| 字号 | `font-xs` / `sm` / `md` / `lg` / `xl` | `11px` / `12px` / `13px` / `15px` / `20px` | 同左 | 侧栏版本路径 / 标签副文案 / 正文控件 / 弹窗标题 / 页面大标题（`600`） |
| 圆角 | `radius-control` / `card` / `dialog` | `8px` / `12px` / `16px` | 同左 | 控件导航项 / `AppCard` / 对话框容器 |
| 间距 | `gap-1` ~ `gap-5` | `4px` / `8px` / `12px` / `16px` / `24px` | 同左 | `4px` 基准栅格 |
| 动效 | `motion` | `120ms`（进度条 `200ms`，Toast `2600ms`） | 同左 | 悬停底色与滑块位移过渡 |

### 窗口、卡片与控件尺寸规范

- **主设置窗口（`MainWindow`）**：`880×620px`；顶部 `AppTitleBar` 高 `40px`（标题格式 `root.app-name + " 设置"`）；侧栏宽 `200px`（`padding: 12px`，`spacing: 4px`，`NavItem` 高 `36px`）；右侧内容区 `padding: 24px`、`spacing: 16px`（常规页外包 `ScrollView`），页尾放 `Rectangle { vertical-stretch: 1; }` 吸收余量。
- **卡片（`AppCard`）**：`1px` `Theme.border` + 微阴影（`#0000000F`, blur `6px`, offset-y `1px`），`padding: 16px`，`spacing: 12px`。**严禁写死固定像素高度**，须设 `vertical-stretch: 0` 按内容自然收缩；按平台或状态动态显隐的块须使用 `if condition : ...` 条件语法移除占位，避免仅设 `visible: false` 留白。
- **标准控件尺寸**：
  - `AppButton`、`AppTextField`、`AppSegmented`、单行开关容器统一高度 `32px`。
  - `AppField` 总高 `54px`（标签 `16px` + 间距 `6px` + 输入控件 `32px`）；并排字段水平间距 `12px`。
  - `AppToggle` 固定 `40×22px`（圆角 `11px`，滑块 `18×18px`）；`AppButton` 默认 `min-width: 76px`，≥5 汉字长文案按钮须显式设宽或增加水平内边距，保证左右留白 `≥ 12px`。
  - 独立对话框宽：`AlertDialog` `440px`、`UpdateProgressDialog` `460px`、`ProxyAuthDialog` `480px`，正文区 `padding: 24px`。

### Slint 交互防坑铁律

1. **窗口图标几何自绘**：关闭（`×`）、最小化（`—`）统一使用 `WindowGlyph` 的 `Path` / `Rectangle` 绘制，禁止使用特殊 Unicode 字符防止缺字显示方框。
2. **`TouchArea` 显式分层**：`NavItem` 的 `TouchArea` 声明在 `Text` 之前；`AppTitleBar` 的 `drag-area` 最先声明置底，右上角 `WindowButton`（宽 `44px`）采用绝对定位放在最上层，禁止靠布局宽度减法拼缝。
3. **统一系统拖动**：所有窗口与弹窗的 `AppTitleBar.drag-request` 必须绑定到 `request_system_drag(&window.window())`（底层 `winit_window.drag_window()`），禁止留空回调或手写坐标增量。
4. **弹窗关闭三通道与主题同步**：所有弹窗须同时支持右上角 `×`、底部操作按钮与 `Esc` 键关闭（不可中断的覆盖安装瞬间除外，报错后须恢复可关闭），且打开时调用 `initialize_window_style` 同步当前配置主题。

## 关键文件

| 文件 | 用途 |
|------|------|
| `src/main.rs` | 入口点，单实例，启动提权，自启动对账 |
| `src/app.rs` | 鼠标钩子安装 + 窗口移动逻辑 |
| `src/tray.rs` | 系统托盘菜单与事件循环 |
| `src/slint_ui.rs` | 全自绘设置窗口与对话框体系 |
| `src/single_instance.rs` | 跨平台单实例互斥与提权重启交接 |
| `src/macos_permissions.rs` | macOS 辅助功能权限引导、应用定位与重启辅助 |
| `src/macos_runtime.rs` | macOS 鼠标钩子状态机与健康自愈 |
| `src/macros.rs` | 旧版原生弹窗宏（仅保留兼容） |
| `src/config.rs` | 应用配置（TOML） |
| `src/monitor.rs` | 显示器几何计算 |
| `src/updater.rs` | 自动更新检查与后台替换 |
| `src/lib.rs` | 重导出基础类型与应用标识定义 |
| `build.rs` | Windows 图标/清单嵌入 |
| `crates/platform/src/lib.rs` | 平台 trait 与工厂：`MouseHook`, `WindowManager`, `HitTester`, `MonitorManager`, `AutoStart`, 权限与提权 |
| `crates/platform/src/macos/hook.rs` | macOS 鼠标事件钩子（CGEventTap） |
| `crates/platform/src/macos/window.rs` | macOS 窗口操作（AXUIElement） |
| `crates/platform/src/macos/hittest.rs` | macOS 标题栏 / 标签页点击检测 |
| `crates/platform/src/macos/monitor.rs` | macOS 显示器枚举 |
| `crates/platform/src/macos/autostart.rs` | macOS 自启动（SMAppService + LaunchAgent 回退） |
| `crates/platform/src/windows/hook.rs` | Windows 鼠标钩子（WH_MOUSE_LL） |
| `crates/platform/src/windows/window.rs` | Windows 窗口操作 |
| `crates/platform/src/windows/hittest.rs` | Windows 标题栏 / 标签页点击检测 |
| `crates/platform/src/windows/monitor.rs` | Windows 显示器枚举 |
| `crates/platform/src/windows/autostart.rs` | Windows 自启动（注册表 Run + StartupApproved / 管理员计划任务） |
| `crates/platform/src/windows/privilege.rs` | Windows 管理员权限检测与 UAC 提权重启 |

## 依赖

### 主应用 (`screenhop`)
- `log`, `env_logger` - 日志输出
- `anyhow` - 错误处理
- `serde`, `toml`, `serde_json` - 配置序列化
- `reqwest`, `tokio`, `futures-util` - HTTP / 异步运行时
- `semver` - 版本比较
- `dirs` - 平台目录
- `zip` - 压缩包解压（自动更新）
- `tao` - 窗口事件循环
- `muda` - 菜单栏
- `tray-icon` - 系统托盘
- `slint` - UI 框架
- `image`, `imageproc` - 图像处理
- `open` - 浏览器打开 URL
- `cocoa`, `objc`（仅 macOS）- Cocoa 绑定
- `windows`（仅 Windows）- Win32 API

### Platform (`crates/platform`)
- `objc2`, `objc2-foundation`, `objc2-app-kit`（macOS）- 现代 Obj-C 绑定
- `core-graphics`, `core-foundation`（macOS）- CoreGraphics API
- `cocoa`, `objc`（macOS）- 旧版 Cocoa 绑定
- `windows`（Windows）- Win32 API（无障碍、GDI、线程、任务计划程序）

## 配置

- **配置路径**：
  - macOS: `~/Library/Application Support/screenhop/config.toml`
  - Windows: `%APPDATA%/screenhop/config.toml`
- **格式**：TOML，通过 `serde` 序列化

## 调试

- **日志文件**：
  - `TEMP/screenhop_run.log` - 运行时日志
  - `TEMP/screenhop_fatal_err.log` - 致命错误日志
- **单实例**：Windows 命名互斥体 `Local\com.ecorounddev.screenhop`；macOS TCP 端口 `127.0.0.1:57832`

### macOS 权限
- 需要**辅助功能**权限来注册鼠标钩子
- 检查路径：`系统设置` → `隐私与安全性` → `辅助功能`

## CI/CD

- **工作流**：`.github/workflows/build.yml`
- 构建 macOS（aarch64 + x86_64 + Universal Binary）和 Windows（x86_64）
- 在 GitHub release tag 创建时触发

## 发版流程

1. 更新 `Cargo.toml` 中的版本号（`workspace.package.version`）
2. 在 GitHub 创建 release 并打 tag `vX.X.X`
3. CI 自动构建所有平台产物
4. 上传构建产物到 release（macOS `.dmg` / Windows `.exe`）

## 测试

```bash
cargo test --workspace
```

- 在 macOS 和 Windows 上分别测试
- 验证鼠标钩子在不同显示器配置下正常工作
- 测试窗口在不同分辨率显示器间移动时的缩放行为
- 测试浏览器标签页区域检测

## 忽略文件

以下文件和目录不需要读取或修改，请在工作时忽略：

- `target/` - Rust 编译输出目录
- `**/*.rs.bk` - Rust 备份文件
- `Cargo.lock` - 锁文件，通常很长且不需要 AI 审查
