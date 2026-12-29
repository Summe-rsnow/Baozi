//! Windows HKCU Internet Settings System Proxy snapshot, apply, and guaranteed restore.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// Snapshot of Windows HKCU Internet Settings proxy registry values for safe restoration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemProxySnapshot {
    pub proxy_enable: u32,
    pub proxy_server: Option<String>,
    pub proxy_override: Option<String>,
}

const DEFAULT_PROXY_OVERRIDE: &str = "localhost;127.*;10.*;172.16.*;192.168.*;<local>";
const SNAPSHOT_FILENAME: &str = "sysproxy-snapshot.json";

fn try_sysproxy_snapshot_path() -> Result<PathBuf, String> {
    let dir = super::cert::cert_dir()?;
    dir.parent()
        .map(|p| p.join(SNAPSHOT_FILENAME))
        .ok_or_else(|| "Unable to resolve Baozi data directory for proxy snapshot".to_string())
}

/// Returns `%LOCALAPPDATA%\Baozi\sysproxy-snapshot.json` (or platform equivalent).
pub fn sysproxy_snapshot_path() -> PathBuf {
    try_sysproxy_snapshot_path().unwrap_or_default()
}

/// Atomically persists the pre-enable system proxy snapshot so an unclean exit
/// can restore the user's prior Windows proxy settings on next startup.
pub(crate) fn persist_snapshot_to_path(
    path: &Path,
    snapshot: &SystemProxySnapshot,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "Failed to create snapshot directory {}: {e}",
                parent.display()
            )
        })?;
    }
    let json = serde_json::to_string(snapshot)
        .map_err(|e| format!("Failed to serialize system proxy snapshot: {e}"))?;

    static SNAP_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(SNAPSHOT_FILENAME);
    let pid = std::process::id();

    let mut tmp_path = None;
    let mut tmp_file = None;
    for _ in 0..16 {
        let seq = SNAP_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{file_name}.{pid}.{seq}.tmp"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                tmp_path = Some(candidate);
                tmp_file = Some(f);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "Failed to create temp snapshot {}: {e}",
                    candidate.display()
                ));
            }
        }
    }
    let (Some(tmp_path), Some(mut file)) = (tmp_path, tmp_file) else {
        return Err("Failed to allocate unique temp snapshot file".to_string());
    };

    file.write_all(json.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("Failed to write temp snapshot {}: {e}", tmp_path.display())
        })?;
    drop(file);
    replace_snapshot_atomic(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("Failed to persist snapshot {}: {e}", path.display())
    })
}

#[cfg(target_os = "windows")]
fn replace_snapshot_atomic(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }

    let src_wide: Vec<u16> = src
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst_wide: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let ok = unsafe {
        MoveFileExW(
            src_wide.as_ptr(),
            dst_wide.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "windows"))]
fn replace_snapshot_atomic(src: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(src, dst)
}

pub(crate) fn persist_system_proxy_snapshot(snapshot: &SystemProxySnapshot) -> Result<(), String> {
    persist_snapshot_to_path(&try_sysproxy_snapshot_path()?, snapshot)
}

pub(crate) fn load_snapshot_from_path(path: &Path) -> Result<Option<SystemProxySnapshot>, String> {
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str::<SystemProxySnapshot>(&raw)
            .map(Some)
            .map_err(|e| {
                format!(
                    "Failed to parse system proxy snapshot {}: {e}",
                    path.display()
                )
            }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(
            "Failed to read system proxy snapshot {}: {e}",
            path.display()
        )),
    }
}

pub(crate) fn clear_snapshot_at_path(path: &Path) {
    if let Err(err) = fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!(
            "failed to remove system proxy snapshot {}: {err}",
            path.display()
        );
    }
}

pub(crate) fn clear_system_proxy_snapshot() {
    if let Ok(path) = try_sysproxy_snapshot_path() {
        clear_snapshot_at_path(&path);
    }
}

/// Crash-safe startup recovery: if a stale pre-enable system proxy snapshot exists on disk,
/// restores those HKCU proxy settings and deletes the snapshot file.
pub fn cleanup_stale_sysproxy_on_startup() -> Result<bool, String> {
    let path = try_sysproxy_snapshot_path()?;
    let Some(snapshot) = load_snapshot_from_path(&path)? else {
        return Ok(false);
    };
    restore_system_proxy(&snapshot)?;
    clear_snapshot_at_path(&path);
    Ok(true)
}

#[cfg(target_os = "windows")]
mod imp {
    use super::{DEFAULT_PROXY_OVERRIDE, SystemProxySnapshot};
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};

    const INTERNET_SETTINGS_KEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    const INTERNET_OPTION_REFRESH: u32 = 37;
    const INTERNET_OPTION_SETTINGS_CHANGED: u32 = 39;

    #[link(name = "wininet")]
    unsafe extern "system" {
        fn InternetSetOptionW(
            h_internet: *mut c_void,
            dw_option: u32,
            lp_buffer: *mut c_void,
            dw_buffer_length: u32,
        ) -> i32;
    }

    fn notify_wininet_proxy_changed() {
        unsafe {
            let _ = InternetSetOptionW(null_mut(), INTERNET_OPTION_SETTINGS_CHANGED, null_mut(), 0);
            let _ = InternetSetOptionW(null_mut(), INTERNET_OPTION_REFRESH, null_mut(), 0);
        }
    }

    pub fn snapshot_system_proxy() -> Result<SystemProxySnapshot, String> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let key = hkcu
            .open_subkey_with_flags(INTERNET_SETTINGS_KEY, KEY_READ)
            .map_err(|e| format!("Failed to open HKCU Internet Settings: {e}"))?;

        let proxy_enable: u32 = key.get_value("ProxyEnable").unwrap_or(0);
        let proxy_server: Option<String> = key.get_value("ProxyServer").ok();
        let proxy_override: Option<String> = key.get_value("ProxyOverride").ok();

        Ok(SystemProxySnapshot {
            proxy_enable,
            proxy_server,
            proxy_override,
        })
    }

    pub fn enable_system_proxy(port: u16) -> Result<SystemProxySnapshot, String> {
        let snapshot = snapshot_system_proxy()?;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let key = hkcu
            .open_subkey_with_flags(INTERNET_SETTINGS_KEY, KEY_READ | KEY_WRITE)
            .map_err(|e| format!("Failed to open HKCU Internet Settings for write: {e}"))?;

        let server = format!("127.0.0.1:{port}");
        key.set_value("ProxyEnable", &1u32)
            .map_err(|e| format!("Failed to set ProxyEnable: {e}"))?;
        key.set_value("ProxyServer", &server)
            .map_err(|e| format!("Failed to set ProxyServer: {e}"))?;
        key.set_value("ProxyOverride", &DEFAULT_PROXY_OVERRIDE)
            .map_err(|e| format!("Failed to set ProxyOverride: {e}"))?;

        notify_wininet_proxy_changed();
        Ok(snapshot)
    }

    pub fn restore_system_proxy(snapshot: &SystemProxySnapshot) -> Result<(), String> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let key = hkcu
            .open_subkey_with_flags(INTERNET_SETTINGS_KEY, KEY_READ | KEY_WRITE)
            .map_err(|e| format!("Failed to open HKCU Internet Settings for restore: {e}"))?;

        key.set_value("ProxyEnable", &snapshot.proxy_enable)
            .map_err(|e| format!("Failed to restore ProxyEnable: {e}"))?;

        match &snapshot.proxy_server {
            Some(val) => {
                key.set_value("ProxyServer", val)
                    .map_err(|e| format!("Failed to restore ProxyServer: {e}"))?;
            }
            None => {
                let _ = key.delete_value("ProxyServer");
            }
        }

        match &snapshot.proxy_override {
            Some(val) => {
                key.set_value("ProxyOverride", val)
                    .map_err(|e| format!("Failed to restore ProxyOverride: {e}"))?;
            }
            None => {
                let _ = key.delete_value("ProxyOverride");
            }
        }

        notify_wininet_proxy_changed();
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::SystemProxySnapshot;

    pub fn snapshot_system_proxy() -> Result<SystemProxySnapshot, String> {
        Ok(SystemProxySnapshot {
            proxy_enable: 0,
            proxy_server: None,
            proxy_override: None,
        })
    }

    pub fn enable_system_proxy(_port: u16) -> Result<SystemProxySnapshot, String> {
        snapshot_system_proxy()
    }

    pub fn restore_system_proxy(_snapshot: &SystemProxySnapshot) -> Result<(), String> {
        Ok(())
    }
}

pub use imp::{enable_system_proxy, restore_system_proxy, snapshot_system_proxy};
