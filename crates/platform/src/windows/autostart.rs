use anyhow::{anyhow, bail, Context, Result};
use std::path::Path;
use windows::core::{BSTR, HRESULT, PCWSTR, PWSTR, VARIANT};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_PATH_NOT_FOUND,
    E_ACCESSDENIED, HANDLE, HLOCAL, RPC_E_CHANGED_MODE, S_FALSE, S_OK, VARIANT_FALSE,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_ROUTINE_FLAGS,
    REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::{AutoStart, AutoStartStatus, BlockReason};

const VALUE_NAME: &str = "ScreenHop";
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APPROVED_KEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";

#[derive(Debug, Clone, PartialEq, Eq)]
struct ScheduledTaskInfo {
    enabled: bool,
    command: String,
    highest_available: bool,
}

#[derive(Debug)]
enum TaskQueryError {
    PermissionDenied(String),
    Other(anyhow::Error),
}

pub struct WinAutoStart {
    run_as_admin: bool,
    registry: Box<dyn RegistryBackend>,
    tasks: Box<dyn TaskBackend>,
}

impl Default for WinAutoStart {
    fn default() -> Self {
        Self::new(false)
    }
}

impl WinAutoStart {
    pub fn new(run_as_admin: bool) -> Self {
        Self {
            run_as_admin,
            registry: Box::new(WinRegistry),
            tasks: Box::new(WinTaskScheduler),
        }
    }
}

impl AutoStart for WinAutoStart {
    fn status(&self) -> Result<AutoStartStatus> {
        let exe = std::env::current_exe().context("无法获取当前程序路径")?;
        if self.run_as_admin {
            return match self.tasks.read_task(VALUE_NAME) {
                Ok(task) => Ok(evaluate_task(task.as_ref(), &exe)),
                Err(TaskQueryError::PermissionDenied(detail)) => Ok(AutoStartStatus::blocked(
                    BlockReason::PermissionDenied,
                    false,
                    detail,
                )),
                Err(TaskQueryError::Other(err)) => Err(err),
            };
        }
        let run = self.registry.read_string(RUN_KEY, VALUE_NAME)?;
        let approved = self.registry.read_binary(APPROVED_KEY, VALUE_NAME)?;
        Ok(evaluate_registry(run.as_deref(), approved.as_deref(), &exe))
    }

    fn set_enabled(&self, enabled: bool) -> Result<AutoStartStatus> {
        let exe = std::env::current_exe().context("无法获取当前程序路径")?;
        if enabled {
            if self.run_as_admin {
                self.tasks.register_task(VALUE_NAME, &exe)?;
                let _ = self.registry.delete(RUN_KEY, VALUE_NAME);
                let _ = self.registry.delete(APPROVED_KEY, VALUE_NAME);
                let status = self.status()?;
                if !status.enabled {
                    bail!("写入管理员计划任务后校验失败：{}", status.detail);
                }
                log::info!("已通过计划任务启用管理员开机自启动: {}", exe.display());
                return Ok(status);
            }
            let quoted = format!("\"{}\"", exe.display());
            self.registry.write_string(RUN_KEY, VALUE_NAME, &quoted)?;
            self.registry.delete(APPROVED_KEY, VALUE_NAME)?;
            if let Err(err) = self.tasks.delete_task(VALUE_NAME) {
                log::debug!("清理旧版管理员计划任务已跳过: {:?}", err);
            }
            let status = self.status()?;
            if !status.enabled {
                bail!("写入开机启动项后校验失败：{}", status.detail);
            }
            log::info!("已启用开机自启动: {}", exe.display());
            Ok(status)
        } else {
            self.registry.delete(RUN_KEY, VALUE_NAME)?;
            self.registry.delete(APPROVED_KEY, VALUE_NAME)?;
            if self.run_as_admin {
                self.tasks.delete_task(VALUE_NAME)?;
            } else if let Err(err) = self.tasks.delete_task(VALUE_NAME) {
                log::debug!("清理管理员计划任务已跳过: {:?}", err);
            }
            log::info!("已关闭开机自启动");
            Ok(AutoStartStatus::disabled("开机自启动已关闭"))
        }
    }
}

fn parse_registered_path(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some(rest[..end].to_string());
    }
    Some(value.to_string())
}

fn same_path(registered: &str, exe: &Path) -> bool {
    let current = exe.to_string_lossy();
    registered.trim().eq_ignore_ascii_case(current.as_ref())
}

fn approved_disabled(approved: Option<&[u8]>) -> Option<Option<String>> {
    let bytes = approved?;
    if !bytes.first().is_some_and(|byte| byte & 1 == 1) {
        return None;
    }
    let filetime = if bytes.len() >= 12 {
        u64::from_le_bytes([
            bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9], bytes[10], bytes[11],
        ])
    } else {
        0
    };
    Some(format_filetime(filetime))
}

fn evaluate_registry(
    run: Option<&str>,
    approved: Option<&[u8]>,
    exe: &Path,
) -> AutoStartStatus {
    let Some(value) = run else {
        return AutoStartStatus::disabled("未注册开机启动项");
    };
    let Some(registered) = parse_registered_path(value) else {
        return AutoStartStatus::disabled("开机启动项内容为空");
    };
    if !same_path(&registered, exe) {
        return AutoStartStatus::blocked(
            BlockReason::TargetMissing {
                path: registered.clone(),
            },
            false,
            format!(
                "开机启动项指向 {}，与当前程序 {} 不一致",
                registered,
                exe.display()
            ),
        );
    }
    if let Some(since) = approved_disabled(approved) {
        let detail = match &since {
            Some(time) => format!("开机自启动已被系统禁用（{}）", time),
            None => "开机自启动已被系统禁用".to_string(),
        };
        return AutoStartStatus::blocked(BlockReason::DisabledBySystem { since }, true, detail);
    }
    AutoStartStatus::enabled("开机自启动已启用")
}

fn evaluate_task(task: Option<&ScheduledTaskInfo>, exe: &Path) -> AutoStartStatus {
    let Some(task) = task else {
        return AutoStartStatus::disabled("未注册管理员计划任务");
    };
    let Some(registered) = parse_registered_path(&task.command) else {
        return AutoStartStatus::disabled("管理员计划任务路径为空");
    };
    if !same_path(&registered, exe) {
        return AutoStartStatus::blocked(
            BlockReason::TargetMissing {
                path: registered.clone(),
            },
            false,
            format!(
                "管理员计划任务指向 {}，与当前程序 {} 不一致",
                registered,
                exe.display()
            ),
        );
    }
    if !task.highest_available {
        return AutoStartStatus::blocked(
            BlockReason::PermissionDenied,
            true,
            "计划任务未配置最高权限，点「修复」重新注册",
        );
    }
    if !task.enabled {
        return AutoStartStatus::blocked(
            BlockReason::DisabledBySystem { since: None },
            true,
            "管理员计划任务已被禁用，点「修复」重新启用",
        );
    }
    AutoStartStatus::enabled("开机自启动已启用（管理员计划任务，无 UAC 弹窗）")
}

fn format_filetime(filetime: u64) -> Option<String> {
    const EPOCH_DIFF: u64 = 116_444_736_000_000_000;
    if filetime == 0 || filetime < EPOCH_DIFF {
        return None;
    }
    let seconds = (filetime - EPOCH_DIFF) / 10_000_000;
    let days = (seconds / 86_400) as i64;
    let remainder = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02} UTC",
        year,
        month,
        day,
        remainder / 3600,
        (remainder % 3600) / 60
    ))
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn unescape_xml(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(unescape_xml(xml[start..end].trim()))
}

fn build_task_xml(name: &str, user_sid: &str, exe: &Path) -> String {
    let command = escape_xml(&format!("\"{}\"", exe.display()));
    let work_dir = exe
        .parent()
        .map(|dir| format!("\n      <WorkingDirectory>{}</WorkingDirectory>", escape_xml(&dir.to_string_lossy())))
        .unwrap_or_default();
    let user_sid = escape_xml(user_sid);
    let name = escape_xml(name);

    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <URI>\{name}</URI>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user_sid}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user_sid}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>{work_dir}
    </Exec>
  </Actions>
</Task>"#
    )
}

fn parse_task_xml(xml: &str, enabled: bool) -> ScheduledTaskInfo {
    let command = extract_xml_tag(xml, "Command").unwrap_or_default();
    let highest_available = extract_xml_tag(xml, "RunLevel")
        .is_some_and(|level| level.eq_ignore_ascii_case("HighestAvailable"));
    ScheduledTaskInfo {
        enabled,
        command,
        highest_available,
    }
}

trait RegistryBackend {
    fn read_string(&self, key: &str, name: &str) -> Result<Option<String>>;
    fn read_binary(&self, key: &str, name: &str) -> Result<Option<Vec<u8>>>;
    fn write_string(&self, key: &str, name: &str, value: &str) -> Result<()>;
    fn delete(&self, key: &str, name: &str) -> Result<()>;
}

trait TaskBackend {
    fn read_task(&self, name: &str) -> std::result::Result<Option<ScheduledTaskInfo>, TaskQueryError>;
    fn register_task(&self, name: &str, exe: &Path) -> Result<()>;
    fn delete_task(&self, name: &str) -> Result<()>;
}

struct WinRegistry;

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

impl WinRegistry {
    fn open(key: &str, access: REG_SAM_FLAGS) -> Result<HKEY> {
        let key_w = wide(key);
        let mut hkey = HKEY::default();
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_w.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                access,
                None,
                &mut hkey,
                None,
            )
        }
        .ok()
        .map_err(|err| anyhow!("打开注册表项 {} 失败: {:?}", key, err))?;
        Ok(hkey)
    }

    fn query(
        hkey: HKEY,
        name: &str,
        flags: REG_ROUTINE_FLAGS,
    ) -> Result<Option<(REG_VALUE_TYPE, Vec<u8>)>> {
        let name_w = wide(name);
        let mut buffer = vec![0u8; 32 * 1024];
        let mut size = buffer.len() as u32;
        let mut kind = REG_VALUE_TYPE::default();
        let result = unsafe {
            RegGetValueW(
                hkey,
                None,
                PCWSTR(name_w.as_ptr()),
                flags,
                Some(&mut kind),
                Some(buffer.as_mut_ptr() as *mut _),
                Some(&mut size),
            )
        };
        if result == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        result
            .ok()
            .map_err(|err| anyhow!("读取注册表值 {} 失败: {:?}", name, err))?;
        buffer.truncate(size as usize);
        Ok(Some((kind, buffer)))
    }
}

impl RegistryBackend for WinRegistry {
    fn read_string(&self, key: &str, name: &str) -> Result<Option<String>> {
        let hkey = Self::open(key, KEY_QUERY_VALUE)?;
        let result = Self::query(hkey, name, RRF_RT_REG_SZ);
        let _ = unsafe { RegCloseKey(hkey) };
        let Some((kind, bytes)) = result? else {
            return Ok(None);
        };
        if kind != REG_SZ {
            return Ok(None);
        }
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let text = String::from_utf16_lossy(&units);
        Ok(Some(text.trim_end_matches('\0').to_string()))
    }

    fn read_binary(&self, key: &str, name: &str) -> Result<Option<Vec<u8>>> {
        let hkey = Self::open(key, KEY_QUERY_VALUE)?;
        let result = Self::query(hkey, name, RRF_RT_REG_BINARY);
        let _ = unsafe { RegCloseKey(hkey) };
        Ok(result?.map(|(_, bytes)| bytes))
    }

    fn write_string(&self, key: &str, name: &str, value: &str) -> Result<()> {
        let hkey = Self::open(key, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
        let name_w = wide(name);
        let mut bytes: Vec<u8> = value
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        bytes.extend_from_slice(&[0, 0]);
        let result = unsafe {
            RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), 0, REG_SZ, Some(&bytes))
        };
        let _ = unsafe { RegCloseKey(hkey) };
        result
            .ok()
            .map_err(|err| anyhow!("写入注册表值 {} 失败: {:?}", name, err))
    }

    fn delete(&self, key: &str, name: &str) -> Result<()> {
        let hkey = Self::open(key, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
        let name_w = wide(name);
        let result = unsafe { RegDeleteValueW(hkey, PCWSTR(name_w.as_ptr())) };
        let _ = unsafe { RegCloseKey(hkey) };
        if result == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        result
            .ok()
            .map_err(|err| anyhow!("删除注册表值 {} 失败: {:?}", name, err))
    }
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(anyhow!("初始化 COM 失败: {:?}", hr))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct WinTaskScheduler;

impl WinTaskScheduler {
    fn root_folder() -> Result<(ComGuard, ITaskFolder)> {
        let guard = ComGuard::init()?;
        let service: ITaskService =
            unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }
                .context("创建任务计划服务实例失败")?;
        let empty = VARIANT::default();
        unsafe { service.Connect(&empty, &empty, &empty, &empty) }
            .context("连接任务计划服务失败")?;
        let folder = unsafe { service.GetFolder(&BSTR::from("\\")) }
            .context("获取任务计划根文件夹失败")?;
        Ok((guard, folder))
    }

    fn is_not_found(code: HRESULT) -> bool {
        code == ERROR_FILE_NOT_FOUND.to_hresult() || code == ERROR_PATH_NOT_FOUND.to_hresult()
    }
}

impl TaskBackend for WinTaskScheduler {
    fn read_task(&self, name: &str) -> std::result::Result<Option<ScheduledTaskInfo>, TaskQueryError> {
        let (_guard, folder) = Self::root_folder().map_err(TaskQueryError::Other)?;
        match unsafe { folder.GetTask(&BSTR::from(name)) } {
            Ok(task) => {
                let enabled = unsafe { task.Enabled() }
                    .map(|flag| flag != VARIANT_FALSE)
                    .map_err(|err| TaskQueryError::Other(anyhow!("读取计划任务启用状态失败: {err}")))?;
                let xml = unsafe { task.Xml() }
                    .map_err(|err| TaskQueryError::Other(anyhow!("读取计划任务定义失败: {err}")))?;
                Ok(Some(parse_task_xml(&xml.to_string(), enabled)))
            }
            Err(err) if Self::is_not_found(err.code()) => Ok(None),
            Err(err) if err.code() == E_ACCESSDENIED => Err(TaskQueryError::PermissionDenied(
                "需要管理员权限才能读取当前计划任务状态".to_string(),
            )),
            Err(err) => Err(TaskQueryError::Other(anyhow!("查询计划任务失败: {err}"))),
        }
    }

    fn register_task(&self, name: &str, exe: &Path) -> Result<()> {
        let (_guard, folder) = Self::root_folder()?;
        let user_sid = current_user_sid()?;
        let xml = build_task_xml(name, &user_sid, exe);
        let sddl = format!("D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;FR;;;{user_sid})");
        let empty = VARIANT::default();
        let sddl_variant = VARIANT::from(BSTR::from(sddl));
        unsafe {
            folder.RegisterTask(
                &BSTR::from(name),
                &BSTR::from(xml),
                TASK_CREATE_OR_UPDATE.0,
                &empty,
                &empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &sddl_variant,
            )
        }
        .context("注册管理员计划任务失败（需管理员权限）")?;
        Ok(())
    }

    fn delete_task(&self, name: &str) -> Result<()> {
        let (_guard, folder) = Self::root_folder()?;
        match unsafe { folder.DeleteTask(&BSTR::from(name), 0) } {
            Ok(()) => Ok(()),
            Err(err) if Self::is_not_found(err.code()) => Ok(()),
            Err(err) => Err(anyhow!("删除管理员计划任务失败: {err}")),
        }
    }
}

fn current_user_sid() -> Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .context("打开当前进程令牌失败")?;

        let mut needed = 0u32;
        if let Err(err) = GetTokenInformation(token, TokenUser, None, 0, &mut needed) {
            if err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult() {
                let _ = CloseHandle(token);
                return Err(anyhow!("查询当前用户令牌长度失败: {err}"));
            }
        }

        let mut buffer = vec![0u8; needed as usize];
        let info_res = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr() as *mut _),
            needed,
            &mut needed,
        );
        let _ = CloseHandle(token);
        info_res.context("读取当前用户令牌失败")?;

        let token_user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut sid_ptr = PWSTR::null();
        ConvertSidToStringSidW(token_user.User.Sid, &mut sid_ptr)
            .context("转换当前用户 SID 失败")?;
        let sid = sid_ptr
            .to_string()
            .context("解析当前用户 SID 字符串失败");
        let _ = LocalFree(HLOCAL(sid_ptr.0 as *mut _));
        sid
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct MemoryRegistry {
        data: Arc<Mutex<HashMap<(String, String), Vec<u8>>>>,
    }

    impl RegistryBackend for MemoryRegistry {
        fn read_string(&self, key: &str, name: &str) -> Result<Option<String>> {
            let data = self.data.lock().unwrap();
            Ok(data
                .get(&(key.to_string(), name.to_string()))
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned()))
        }

        fn read_binary(&self, key: &str, name: &str) -> Result<Option<Vec<u8>>> {
            let data = self.data.lock().unwrap();
            Ok(data.get(&(key.to_string(), name.to_string())).cloned())
        }

        fn write_string(&self, key: &str, name: &str, value: &str) -> Result<()> {
            self.data
                .lock()
                .unwrap()
                .insert((key.to_string(), name.to_string()), value.as_bytes().to_vec());
            Ok(())
        }

        fn delete(&self, key: &str, name: &str) -> Result<()> {
            self.data
                .lock()
                .unwrap()
                .remove(&(key.to_string(), name.to_string()));
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct MemoryTaskBackend {
        tasks: Arc<Mutex<HashMap<String, ScheduledTaskInfo>>>,
    }

    impl TaskBackend for MemoryTaskBackend {
        fn read_task(
            &self,
            name: &str,
        ) -> std::result::Result<Option<ScheduledTaskInfo>, TaskQueryError> {
            Ok(self.tasks.lock().unwrap().get(name).cloned())
        }

        fn register_task(&self, name: &str, exe: &Path) -> Result<()> {
            let xml = build_task_xml(name, "S-1-5-21-0-0-0-1001", exe);
            let info = parse_task_xml(&xml, true);
            self.tasks.lock().unwrap().insert(name.to_string(), info);
            Ok(())
        }

        fn delete_task(&self, name: &str) -> Result<()> {
            self.tasks.lock().unwrap().remove(name);
            Ok(())
        }
    }

    fn exe() -> PathBuf {
        PathBuf::from("C:\\Apps\\ScreenHop\\screenhop.exe")
    }

    #[test]
    fn enabled_when_registered_and_not_blocked() {
        let status = evaluate_registry(Some("\"C:\\Apps\\ScreenHop\\screenhop.exe\""), None, &exe());
        assert!(status.enabled);
        assert!(status.blocked.is_none());
    }

    #[test]
    fn disabled_when_startup_approved_blocked() {
        let mut approved = vec![3, 0, 0, 0];
        approved.extend_from_slice(&0u64.to_le_bytes());
        let status = evaluate_registry(
            Some("\"C:\\Apps\\ScreenHop\\screenhop.exe\""),
            Some(&approved),
            &exe(),
        );
        assert!(!status.enabled);
        assert!(status.requires_user_action);
        assert!(matches!(
            status.blocked,
            Some(BlockReason::DisabledBySystem { .. })
        ));
    }

    #[test]
    fn blocked_when_registered_path_is_stale() {
        let status = evaluate_registry(Some("\"D:\\old\\screenhop.exe\""), None, &exe());
        assert!(!status.enabled);
        assert!(matches!(
            status.blocked,
            Some(BlockReason::TargetMissing { .. })
        ));
    }

    #[test]
    fn disabled_without_registry_value() {
        let status = evaluate_registry(None, None, &exe());
        assert!(!status.enabled);
        assert!(status.blocked.is_none());
    }

    #[test]
    fn set_enabled_roundtrip_with_memory_backend() {
        let autostart = WinAutoStart {
            run_as_admin: false,
            registry: Box::new(MemoryRegistry::default()),
            tasks: Box::new(MemoryTaskBackend::default()),
        };
        let status = autostart.set_enabled(true).unwrap();
        assert!(status.enabled);
        assert!(autostart.is_enabled());

        let status = autostart.set_enabled(false).unwrap();
        assert!(!status.enabled);
        assert!(!autostart.is_enabled());
    }

    #[test]
    fn reconcile_reenables_after_system_block() {
        let registry = MemoryRegistry::default();
        registry
            .write_string(
                RUN_KEY,
                VALUE_NAME,
                &format!("\"{}\"", std::env::current_exe().unwrap().display()),
            )
            .unwrap();
        registry
            .write_string(APPROVED_KEY, VALUE_NAME, "\u{3}")
            .unwrap();
        let autostart = WinAutoStart {
            run_as_admin: false,
            registry: Box::new(registry),
            tasks: Box::new(MemoryTaskBackend::default()),
        };
        let status = autostart.reconcile(true).unwrap();
        assert!(status.enabled);
    }

    #[test]
    fn admin_mode_uses_scheduled_task_and_clears_registry_run() {
        let registry = MemoryRegistry::default();
        let tasks = MemoryTaskBackend::default();
        let standard = WinAutoStart {
            run_as_admin: false,
            registry: Box::new(registry.clone()),
            tasks: Box::new(tasks.clone()),
        };
        assert!(standard.set_enabled(true).unwrap().enabled);
        assert!(registry.read_string(RUN_KEY, VALUE_NAME).unwrap().is_some());

        let admin = WinAutoStart {
            run_as_admin: true,
            registry: Box::new(registry.clone()),
            tasks: Box::new(tasks.clone()),
        };
        let status = admin.reconcile(true).unwrap();
        assert!(status.enabled);
        assert!(registry.read_string(RUN_KEY, VALUE_NAME).unwrap().is_none());
        assert!(tasks.read_task(VALUE_NAME).unwrap().is_some());

        let status = standard.reconcile(true).unwrap();
        assert!(status.enabled);
        assert!(registry.read_string(RUN_KEY, VALUE_NAME).unwrap().is_some());
        assert!(tasks.read_task(VALUE_NAME).unwrap().is_none());
    }

    #[test]
    fn disabled_scheduled_task_is_detected_and_reconciled() {
        let registry = MemoryRegistry::default();
        let tasks = MemoryTaskBackend::default();
        let current = std::env::current_exe().unwrap();
        tasks.tasks.lock().unwrap().insert(
            VALUE_NAME.to_string(),
            ScheduledTaskInfo {
                enabled: false,
                command: format!("\"{}\"", current.display()),
                highest_available: true,
            },
        );
        let admin = WinAutoStart {
            run_as_admin: true,
            registry: Box::new(registry),
            tasks: Box::new(tasks),
        };
        let status = admin.status().unwrap();
        assert!(!status.enabled);
        assert!(status.requires_user_action);
        assert!(matches!(
            status.blocked,
            Some(BlockReason::DisabledBySystem { .. })
        ));

        let healed = admin.reconcile(true).unwrap();
        assert!(healed.enabled);
    }

    #[test]
    fn task_xml_preserves_special_characters_and_battery_settings() {
        let path = PathBuf::from("C:\\Program Files\\A & B\\screenhop.exe");
        let xml = build_task_xml("ScreenHop", "S-1-5-21-1-2-3-1001", &path);
        assert!(xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
        assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        let parsed = parse_task_xml(&xml, true);
        assert!(parsed.highest_available);
        assert_eq!(
            parse_registered_path(&parsed.command).as_deref(),
            Some("C:\\Program Files\\A & B\\screenhop.exe")
        );
    }

    #[test]
    fn filetime_formats_known_date() {
        let filetime = 133_000_000_000_000_000u64;
        let text = format_filetime(filetime).unwrap();
        assert_eq!(text, "2022-06-18 04:26 UTC");
    }
}
