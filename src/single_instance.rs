use anyhow::{Context, Result};
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
pub(super) type InstanceLock = std::os::windows::io::OwnedHandle;

#[cfg(not(target_os = "windows"))]
pub(super) type InstanceLock = std::net::TcpListener;

#[cfg(target_os = "windows")]
pub(super) fn try_lock(app_id: &str) -> Result<Option<InstanceLock>> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;

    let name: Vec<u16> = format!(r"Local\{app_id}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let handle = match unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) } {
        Ok(handle) => handle,
        Err(err)
            if err.code() == ERROR_ACCESS_DENIED.to_hresult()
                || unsafe { GetLastError() } == ERROR_ACCESS_DENIED =>
        {
            return Ok(None);
        }
        Err(err) => return Err(err).context("创建 Windows 单实例互斥体失败"),
    };
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let guard = unsafe { OwnedHandle::from_raw_handle(handle.0) };

    if already_exists {
        return Ok(None);
    }

    Ok(Some(guard))
}

#[cfg(not(target_os = "windows"))]
pub(super) fn try_lock(_app_id: &str) -> Result<Option<InstanceLock>> {
    match std::net::TcpListener::bind("127.0.0.1:57832") {
        Ok(listener) => Ok(Some(listener)),
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => Ok(None),
        Err(error) => Err(error).context("绑定单实例端口失败"),
    }
}

pub(super) fn try_lock_with_retry(
    app_id: &str,
    max_wait: Duration,
) -> Result<Option<InstanceLock>> {
    let deadline = Instant::now() + max_wait;
    loop {
        if let Some(guard) = try_lock(app_id)? {
            return Ok(Some(guard));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::{try_lock, try_lock_with_retry};
    use std::process::Command;
    use std::time::Duration;

    fn test_app_id(name: &str) -> String {
        format!(
            "com.ecorounddev.screenhop.test.{}.{}",
            std::process::id(),
            name
        )
    }

    #[test]
    fn single_instance_lock_does_not_depend_on_tcp_port() {
        let _listener = std::net::TcpListener::bind("127.0.0.1:57832").ok();
        let lock = try_lock(&test_app_id("port_independence")).unwrap();

        assert!(lock.is_some());
    }

    #[test]
    fn lock_rejects_duplicates_and_releases_on_drop() {
        let app_id = test_app_id("lifetime");
        let first = try_lock(&app_id).unwrap().unwrap();

        assert!(try_lock(&app_id).unwrap().is_none());
        drop(first);
        assert!(try_lock(&app_id).unwrap().is_some());
    }

    #[test]
    fn invalid_mutex_name_is_an_error() {
        assert!(try_lock(r"invalid\name").is_err());
    }

    #[test]
    fn lock_excludes_other_processes_until_released() {
        let app_id = test_app_id("cross_process");
        let first = try_lock(&app_id).unwrap().unwrap();

        run_lock_probe(&app_id, false);
        drop(first);
        run_lock_probe(&app_id, true);
    }

    fn run_lock_probe(app_id: &str, expected_acquired: bool) {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "single_instance::tests::lock_probe",
                "--nocapture",
            ])
            .env("SCREENHOP_TEST_MUTEX_ID", app_id)
            .env(
                "SCREENHOP_TEST_MUTEX_EXPECTED",
                expected_acquired.to_string(),
            )
            .output()
            .unwrap();

        assert!(
            output.status.success(),
            "lock probe failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn lock_probe() {
        let Ok(app_id) = std::env::var("SCREENHOP_TEST_MUTEX_ID") else {
            return;
        };
        let expected = std::env::var("SCREENHOP_TEST_MUTEX_EXPECTED")
            .unwrap()
            .parse::<bool>()
            .unwrap();

        assert_eq!(try_lock(&app_id).unwrap().is_some(), expected);
    }

    #[test]
    fn retry_lock_acquires_after_release_and_times_out_when_busy() {
        let app_id = test_app_id("retry");
        let first = try_lock(&app_id).unwrap().unwrap();
        assert!(try_lock_with_retry(&app_id, Duration::from_millis(120))
            .unwrap()
            .is_none());

        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            drop(first);
        });

        let acquired = try_lock_with_retry(&app_id, Duration::from_secs(2)).unwrap();
        holder.join().unwrap();
        assert!(acquired.is_some());
    }
}
