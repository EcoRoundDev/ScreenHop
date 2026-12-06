use anyhow::{anyhow, Context, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevateOutcome {
    Relaunched,
    Cancelled,
}

pub fn is_running_as_admin() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

pub fn relaunch_as_admin(extra_args: &[&str]) -> Result<ElevateOutcome> {
    let exe = std::env::current_exe().context("无法获取当前程序路径")?;
    let exe_w = wide(&exe.to_string_lossy());
    let params = format_command_args(extra_args);
    let params_w = if params.is_empty() {
        None
    } else {
        Some(wide(&params))
    };
    let dir_w = exe
        .parent()
        .map(|parent| wide(&parent.to_string_lossy()));

    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe_w.as_ptr()),
        lpParameters: params_w
            .as_ref()
            .map_or(PCWSTR::null(), |buf| PCWSTR(buf.as_ptr())),
        lpDirectory: dir_w
            .as_ref()
            .map_or(PCWSTR::null(), |buf| PCWSTR(buf.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };

    let result = unsafe { ShellExecuteExW(&mut info) };
    if let Err(err) = result {
        if unsafe { GetLastError() } == ERROR_CANCELLED || err.code() == ERROR_CANCELLED.to_hresult() {
            return Ok(ElevateOutcome::Cancelled);
        }
        return Err(anyhow!("请求管理员权限重启失败: {err}"));
    }

    Ok(ElevateOutcome::Relaunched)
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn format_command_args(args: &[&str]) -> String {
    args.iter()
        .map(|arg| {
            if arg.is_empty() || arg.contains([' ', '\t', '"']) {
                format!("\"{}\"", arg.replace('"', "\\\""))
            } else {
                (*arg).to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::format_command_args;

    #[test]
    fn formats_plain_and_quoted_arguments() {
        assert_eq!(format_command_args(&[]), "");
        assert_eq!(
            format_command_args(&["--screenhop-elevated-relaunch", "--screenhop-open-settings"]),
            "--screenhop-elevated-relaunch --screenhop-open-settings"
        );
        assert_eq!(
            format_command_args(&["--path", "C:\\Program Files\\ScreenHop"]),
            "--path \"C:\\Program Files\\ScreenHop\""
        );
    }
}
