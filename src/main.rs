#![allow(unexpected_cfgs)]
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;
#[cfg(target_os = "macos")]
mod macos_permissions;
#[cfg(target_os = "macos")]
mod macos_runtime;
mod single_instance;
mod slint_ui;
mod tray;

use anyhow::{Context, Result};
use screenhop::config::AppConfig;
use std::time::Duration;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub(crate) const ARG_ELEVATED_RELAUNCH: &str = "--screenhop-elevated-relaunch";
pub(crate) const ARG_OPEN_SETTINGS: &str = "--screenhop-open-settings";

fn inner_main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    let elevated_relaunch = args.iter().any(|arg| arg == ARG_ELEVATED_RELAUNCH);
    let open_settings = args.iter().any(|arg| arg == ARG_OPEN_SETTINGS);

    let instance_lock = if elevated_relaunch {
        single_instance::try_lock_with_retry(screenhop::app_id(), Duration::from_secs(3))
            .context("单实例检测失败")?
    } else {
        single_instance::try_lock(screenhop::app_id()).context("单实例检测失败")?
    };
    let Some(instance_lock) = instance_lock else {
        log::warn!("程序已在运行中，退出");
        return Ok(());
    };

    let mut config = AppConfig::load().context("加载配置失败")?;
    slint_ui::set_configured_theme(config.theme);
    log::info!("配置已加载: {:?}", config);

    #[cfg(target_os = "windows")]
    if config.run_as_admin && !screenhop_platform::is_running_as_admin() {
        if !elevated_relaunch {
            drop(instance_lock);
            let mut relaunch_args = vec![ARG_ELEVATED_RELAUNCH];
            if open_settings {
                relaunch_args.push(ARG_OPEN_SETTINGS);
            }
            match screenhop_platform::relaunch_as_admin(&relaunch_args)? {
                screenhop_platform::ElevateOutcome::Relaunched => {
                    log::info!("已请求管理员权限重启，当前标准进程退出");
                }
                screenhop_platform::ElevateOutcome::Cancelled => {
                    log::info!("用户取消了管理员 UAC 授权，退出应用");
                }
            }
            return Ok(());
        }
        log::warn!("已通过提权重拉起但当前仍非管理员权限，继续以标准权限运行");
    }

    let _instance_lock = instance_lock;

    if !screenhop::is_dev_build() {
        use screenhop_platform::{AutoStart, BlockReason};
        match screenhop_platform::auto_start(config.run_as_admin).reconcile(config.auto_start) {
            Ok(status) => {
                log::info!("开机自启动状态: {}", status.detail);
                if status.requires_user_action {
                    log::warn!("开机自启动需要用户处理: {}", status.detail);
                }
                if config.auto_start != status.enabled
                    && !matches!(status.blocked, Some(BlockReason::PermissionDenied))
                {
                    config.auto_start = status.enabled;
                    if let Err(err) = config.save() {
                        log::error!("保存配置失败: {}", err);
                    }
                }
            }
            Err(err) => log::error!("同步开机自启动失败: {:?}", err),
        }
    }

    #[cfg(target_os = "macos")]
    {
        tray::run_app(config, open_settings)?;
        macos_runtime::shutdown();
    }

    #[cfg(target_os = "windows")]
    {
        if !config.disable_hook {
            app::install_hook(&config)?;
        }

        tray::run_app(config, open_settings)?;
    }

    log::info!("ScreenHop 已退出");
    Ok(())
}

fn main() {
    #[cfg(target_os = "macos")]
    if macos_permissions::run_relaunch_helper() {
        return;
    }
    // 获取系统的临时目录
    let temp_dir = std::env::temp_dir();
    let run_log_path = temp_dir.join(if screenhop::is_dev_build() {
        "screenhop_dev_run.log"
    } else {
        "screenhop_run.log"
    });
    let err_log_path = temp_dir.join(if screenhop::is_dev_build() {
        "screenhop_dev_fatal_err.log"
    } else {
        "screenhop_fatal_err.log"
    });

    // 初始化日志到文件，方便 Finder 启动时或隐藏执行时调试
    let log_file = std::fs::File::create(&run_log_path).unwrap();
    let target = Box::new(log_file);
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_millis()
        .target(env_logger::Target::Pipe(target))
        .init();

    log::info!("ScreenHop v{} 启动中...", APP_VERSION);

    // 注册 panic hook：捕获任意线程的 panic 并写入错误日志
    // 在 Windows 无控制台模式下，这是唯一能感知后台崩溃的途径
    let err_log_path_clone = err_log_path.clone();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic payload".to_string()
        };
        let msg = format!("[PANIC] at {}: {}", location, payload);
        log::error!("{}", msg);
        // 同时写入独立的错误文件，方便排查
        let _ = std::fs::write(&err_log_path_clone, &msg);
    }));

    if let Err(e) = inner_main() {
        log::error!("致命错误导致应用退出: {:?}", e);
        std::fs::write(&err_log_path, format!("{:?}", e)).ok();
    }
}
