//! Local Steam installation directory, executable path, and registry detection.

use std::path::{Path, PathBuf};

use super::SteamEnvironment;
use super::process::is_steam_running;

/// Detects the local Steam environment (install directory, executable, auto-login user, running state).
pub fn detect_steam_env(override_path: Option<&Path>) -> SteamEnvironment {
    let (mut steam_path, mut steam_exe, auto_login_user) = read_steam_registry_info();

    if let Some(custom) = override_path.filter(|p| !p.as_os_str().is_empty()) {
        let p = custom.to_path_buf();
        steam_path = Some(p.clone());
        steam_exe = Some(p.join(steam_exe_name()));
    }

    if steam_path.is_none() {
        steam_path = find_fallback_steam_path();
    }

    if steam_exe.as_ref().is_none_or(|p| !p.exists())
        && let Some(ref dir) = steam_path
    {
        let candidate = dir.join(steam_exe_name());
        if candidate.exists() || steam_exe.is_none() {
            steam_exe = Some(candidate);
        }
    }

    let steam_running = is_steam_running();

    SteamEnvironment {
        steam_path,
        steam_exe,
        auto_login_user,
        steam_running,
    }
}

pub(super) fn steam_exe_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "steam.exe"
    }
    #[cfg(not(target_os = "windows"))]
    {
        "steam"
    }
}

#[cfg(target_os = "windows")]
fn read_steam_registry_info() -> (Option<PathBuf>, Option<PathBuf>, Option<String>) {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let mut steam_path: Option<PathBuf> = None;
    let mut steam_exe: Option<PathBuf> = None;
    let mut auto_login_user: Option<String> = None;

    if let Ok(key) = hkcu.open_subkey("Software\\Valve\\Steam") {
        if let Ok(path) = key.get_value::<String, _>("SteamPath") {
            let trimmed = path.trim();
            if !trimmed.is_empty() {
                steam_path = Some(PathBuf::from(trimmed.replace('/', "\\")));
            }
        }
        if let Ok(exe) = key.get_value::<String, _>("SteamExe") {
            let trimmed = exe.trim();
            if !trimmed.is_empty() {
                steam_exe = Some(PathBuf::from(trimmed.replace('/', "\\")));
            }
        }
        if let Ok(user) = key.get_value::<String, _>("AutoLoginUser") {
            let trimmed = user.trim();
            if !trimmed.is_empty() {
                auto_login_user = Some(trimmed.to_string());
            }
        }
    }

    if steam_path.is_none() {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        for subkey in [
            "SOFTWARE\\WOW6432Node\\Valve\\Steam",
            "SOFTWARE\\Valve\\Steam",
        ] {
            if let Ok(key) = hklm.open_subkey(subkey)
                && let Ok(path) = key.get_value::<String, _>("InstallPath")
            {
                let trimmed = path.trim();
                if !trimmed.is_empty() {
                    steam_path = Some(PathBuf::from(trimmed.replace('/', "\\")));
                    break;
                }
            }
        }
    }

    (steam_path, steam_exe, auto_login_user)
}

#[cfg(not(target_os = "windows"))]
fn read_steam_registry_info() -> (Option<PathBuf>, Option<PathBuf>, Option<String>) {
    (None, None, None)
}

fn find_fallback_steam_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let candidates: Vec<PathBuf> = vec![
        PathBuf::from(r"C:\Program Files (x86)\Steam"),
        PathBuf::from(r"C:\Program Files\Steam"),
        PathBuf::from(r"D:\Steam"),
        PathBuf::from(r"D:\Program Files (x86)\Steam"),
        PathBuf::from(r"E:\Steam"),
    ];

    #[cfg(not(target_os = "windows"))]
    let candidates: Vec<PathBuf> = {
        let mut list = Vec::new();
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(home);
            list.push(h.join(".local/share/Steam"));
            list.push(h.join(".steam/steam"));
            list.push(h.join("Library/Application Support/Steam"));
        }
        list
    };

    candidates
        .into_iter()
        .find(|p| p.join("config").exists() || p.exists())
}
