//! Windows HKCU Internet Settings System Proxy snapshot, apply, and guaranteed restore.

use serde::{Deserialize, Serialize};

/// Snapshot of Windows HKCU Internet Settings proxy registry values for safe restoration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemProxySnapshot {
    pub proxy_enable: u32,
    pub proxy_server: Option<String>,
    pub proxy_override: Option<String>,
}

const DEFAULT_PROXY_OVERRIDE: &str = "localhost;127.*;10.*;172.16.*;192.168.*;<local>";

#[cfg(target_os = "windows")]
mod imp {
    use super::{SystemProxySnapshot, DEFAULT_PROXY_OVERRIDE};
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
    use winreg::RegKey;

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
