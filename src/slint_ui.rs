use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::Receiver;

use slint::ComponentHandle;

slint::slint! {
    #[include_path = "../ui"]
    #[include_path = "ui"]
    export { Theme, ButtonKind, AlertDialog, UpdateProgressDialog, ProxyAuthDialog, MainWindow } from "app.slint";
}

static SYSTEM_DARK: AtomicU8 = AtomicU8::new(SYSTEM_DARK_UNKNOWN);
static SYSTEM_DARK_INFLIGHT: AtomicBool = AtomicBool::new(false);
static THEME_REFRESHED: AtomicBool = AtomicBool::new(false);
static CONFIGURED_THEME: AtomicU8 = AtomicU8::new(0);

const SYSTEM_DARK_UNKNOWN: u8 = 2;

pub fn set_configured_theme(theme: screenhop::config::Theme) {
    let encoded = match theme {
        screenhop::config::Theme::Auto => 0,
        screenhop::config::Theme::Light => 1,
        screenhop::config::Theme::Dark => 2,
    };
    CONFIGURED_THEME.store(encoded, Ordering::Relaxed);
}

pub fn current_effective_dark() -> bool {
    let theme = match CONFIGURED_THEME.load(Ordering::Relaxed) {
        1 => screenhop::config::Theme::Light,
        2 => screenhop::config::Theme::Dark,
        _ => screenhop::config::Theme::Auto,
    };
    effective_dark(theme)
}

pub fn cached_system_dark() -> Option<bool> {
    match SYSTEM_DARK.load(Ordering::Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn query_system_dark() -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "/v",
                "AppsUseLightTheme",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        let line = text.lines().find(|l| l.contains("AppsUseLightTheme"))?;
        let value = line.split_whitespace().last()?;
        let normalized = value.trim().trim_start_matches("0x");
        Some(normalized == "0")
    }
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&output.stdout).contains("Dark"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

pub fn refresh_system_dark<F>(on_done: F)
where
    F: FnOnce(Option<bool>) + Send + 'static,
{
    if SYSTEM_DARK_INFLIGHT.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let value = query_system_dark();
        SYSTEM_DARK_INFLIGHT.store(false, Ordering::SeqCst);
        if let Some(dark) = value {
            let next = u8::from(dark);
            let prev = SYSTEM_DARK.swap(next, Ordering::Relaxed);
            if prev != next {
                THEME_REFRESHED.store(true, Ordering::SeqCst);
            }
        }
        log::info!(
            "系统主题查询完成: {:?}，耗时 {} ms",
            value,
            started.elapsed().as_millis()
        );
        on_done(value);
    });
}

pub fn take_theme_refresh() -> bool {
    THEME_REFRESHED.swap(false, Ordering::SeqCst)
}

pub fn effective_dark(theme: screenhop::config::Theme) -> bool {
    match theme {
        screenhop::config::Theme::Light => false,
        screenhop::config::Theme::Dark => true,
        screenhop::config::Theme::Auto => cached_system_dark().unwrap_or(false),
    }
}

pub fn platform_font_family() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Microsoft YaHei UI"
    }
    #[cfg(target_os = "macos")]
    {
        "Hiragino Sans GB"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        ""
    }
}

pub fn platform_mono_font_family() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Consolas"
    }
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        ""
    }
}

fn platform_mono_y_offset() -> f32 {
    #[cfg(target_os = "windows")]
    {
        1.5
    }
    #[cfg(not(target_os = "windows"))]
    {
        0.0
    }
}

fn set_theme(theme: Theme, dark: bool) {
    theme.set_dark(dark);
}

fn initialize_window_style(theme: Theme, dark: bool) {
    theme.set_font_family(slint::SharedString::from(platform_font_family()));
    theme.set_mono_font_family(slint::SharedString::from(platform_mono_font_family()));
    theme.set_mono_y_offset(platform_mono_y_offset());
    set_theme(theme, dark);
}

pub fn apply_theme_main(handle: &MainWindow, dark: bool) {
    initialize_window_style(handle.global::<Theme>(), dark);
}

pub fn apply_theme_alert(handle: &AlertDialog, dark: bool) {
    initialize_window_style(handle.global::<Theme>(), dark);
}

pub fn apply_theme_progress(handle: &UpdateProgressDialog, dark: bool) {
    initialize_window_style(handle.global::<Theme>(), dark);
}

pub fn apply_theme_proxy(handle: &ProxyAuthDialog, dark: bool) {
    initialize_window_style(handle.global::<Theme>(), dark);
}

#[cfg(target_os = "windows")]
fn decode_icon_rgba(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let image = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    Some((image.into_raw(), width, height))
}

#[cfg(target_os = "windows")]
fn apply_windows_window_icon(winit_window: &slint::winit_030::winit::window::Window) {
    use slint::winit_030::winit::platform::windows::WindowExtWindows;
    use slint::winit_030::winit::window::Icon;
    use std::sync::OnceLock;

    static SMALL_ICON: OnceLock<Option<(Vec<u8>, u32, u32)>> = OnceLock::new();
    static BIG_ICON: OnceLock<Option<(Vec<u8>, u32, u32)>> = OnceLock::new();

    if let Some((rgba, w, h)) =
        SMALL_ICON.get_or_init(|| decode_icon_rgba(include_bytes!("../assets/icon-32.png")))
    {
        if let Ok(icon) = Icon::from_rgba(rgba.clone(), *w, *h) {
            winit_window.set_window_icon(Some(icon));
        }
    }
    if let Some((rgba, w, h)) =
        BIG_ICON.get_or_init(|| decode_icon_rgba(include_bytes!("../assets/icon-256.png")))
    {
        if let Ok(icon) = Icon::from_rgba(rgba.clone(), *w, *h) {
            winit_window.set_taskbar_icon(Some(icon));
        }
    }
}

pub fn activate_window<T: ComponentHandle + 'static>(handle: &T) {
    #[cfg(target_os = "macos")]
    #[allow(deprecated)]
    unsafe {
        use cocoa::appkit::NSApp;
        use objc::*;
        let app = NSApp();
        let _: () = msg_send![app, activateIgnoringOtherApps: true];
    }

    use slint::winit_030::WinitWindowAccessor;
    let handled = handle.window().with_winit_window(
        |winit_window: &slint::winit_030::winit::window::Window| {
            #[cfg(target_os = "windows")]
            apply_windows_window_icon(winit_window);
            if winit_window.is_minimized().unwrap_or(false) {
                winit_window.set_minimized(false);
            }
            winit_window.focus_window();
        },
    );
    if handled.is_none() {
        let weak = handle.as_weak();
        if let Err(err) = slint::spawn_local(async move {
            let Some(handle) = weak.upgrade() else {
                return;
            };
            if let Ok(winit_window) = handle.window().winit_window().await {
                #[cfg(target_os = "windows")]
                apply_windows_window_icon(&winit_window);
                if winit_window.is_minimized().unwrap_or(false) {
                    winit_window.set_minimized(false);
                }
                winit_window.focus_window();
            }
        }) {
            log::debug!("窗口尚未由 winit 后端创建，注册延迟激活失败: {err}");
        }
    }
}

pub fn bind_alert_dialog(dialog: &AlertDialog) {
    let weak = dialog.as_weak();
    dialog.on_drag_request(move || {
        if let Some(dialog) = weak.upgrade() {
            request_system_drag(&dialog.window());
        }
    });
}

pub fn bind_progress_dialog(dialog: &UpdateProgressDialog) {
    let weak = dialog.as_weak();
    dialog.on_drag_request(move || {
        if let Some(dialog) = weak.upgrade() {
            request_system_drag(&dialog.window());
        }
    });
}

pub fn bind_proxy_dialog(dialog: &ProxyAuthDialog) {
    let weak = dialog.as_weak();
    dialog.on_drag_request(move || {
        if let Some(dialog) = weak.upgrade() {
            request_system_drag(&dialog.window());
        }
    });
}

pub fn show_alert(title: &str, body: &str) {
    let (title, body) = (title.to_string(), body.to_string());
    let _ = slint::invoke_from_event_loop(move || {
        let Ok(dialog) = AlertDialog::new() else {
            return;
        };
        apply_theme_alert(&dialog, current_effective_dark());
        bind_alert_dialog(&dialog);
        dialog.set_app_name(screenhop::app_name().into());
        dialog.set_heading(title.into());
        dialog.set_body(body.into());
        let weak = dialog.as_weak();
        dialog.on_ok(move || {
            if let Some(dialog) = weak.upgrade() {
                let _ = dialog.hide();
            }
        });
        let weak = dialog.as_weak();
        dialog.on_cancel(move || {
            if let Some(dialog) = weak.upgrade() {
                let _ = dialog.hide();
            }
        });
        let _ = dialog.show();
        activate_window(&dialog);
    });
}

pub fn show_error(title: &str, body: &str) {
    let (title, body) = (title.to_string(), body.to_string());
    let _ = slint::invoke_from_event_loop(move || {
        let Ok(dialog) = AlertDialog::new() else {
            return;
        };
        apply_theme_alert(&dialog, current_effective_dark());
        bind_alert_dialog(&dialog);
        dialog.set_app_name(screenhop::app_name().into());
        dialog.set_heading(title.into());
        dialog.set_body(body.into());
        dialog.set_danger(true);
        let weak = dialog.as_weak();
        dialog.on_ok(move || {
            if let Some(dialog) = weak.upgrade() {
                let _ = dialog.hide();
            }
        });
        let weak = dialog.as_weak();
        dialog.on_cancel(move || {
            if let Some(dialog) = weak.upgrade() {
                let _ = dialog.hide();
            }
        });
        let _ = dialog.show();
        activate_window(&dialog);
    });
}

pub fn confirm(title: &str, body: &str, ask: bool, ok_text: &str) -> Receiver<bool> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (title, body, ok_text) = (title.to_string(), body.to_string(), ok_text.to_string());
    let _ = slint::invoke_from_event_loop(move || {
        let Ok(dialog) = AlertDialog::new() else {
            let _ = tx.send(false);
            return;
        };
        apply_theme_alert(&dialog, current_effective_dark());
        bind_alert_dialog(&dialog);
        dialog.set_app_name(screenhop::app_name().into());
        dialog.set_heading(title.into());
        dialog.set_body(body.into());
        dialog.set_ask(ask);
        dialog.set_ok_text(ok_text.into());
        let weak = dialog.as_weak();
        let tx_ok = tx.clone();
        dialog.on_ok(move || {
            let _ = tx_ok.send(true);
            if let Some(dialog) = weak.upgrade() {
                let _ = dialog.hide();
            }
        });
        let weak = dialog.as_weak();
        let tx_cancel = tx.clone();
        dialog.on_cancel(move || {
            let _ = tx_cancel.send(false);
            if let Some(dialog) = weak.upgrade() {
                let _ = dialog.hide();
            }
        });
        let _ = dialog.show();
        activate_window(&dialog);
    });
    rx
}

pub fn bind_main_window(window: &MainWindow) {
    let weak = window.as_weak();
    window.on_drag_request(move || {
        if let Some(window) = weak.upgrade() {
            request_system_drag(&window.window());
        }
    });
}

pub fn request_system_drag(window: &slint::Window) {
    use slint::winit_030::WinitWindowAccessor;
    let started =
        window.with_winit_window(|winit_window: &slint::winit_030::winit::window::Window| {
            winit_window.drag_window()
        });
    match started {
        Some(Ok(())) => {}
        Some(Err(err)) => log::warn!("系统拖动启动失败: {err}"),
        None => log::warn!("系统拖动不可用：窗口尚未由 winit 后端创建"),
    }
}

pub fn format_unix_ts(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let seconds = ts.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        year,
        month,
        day,
        seconds / 3600,
        (seconds % 3600) / 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}
