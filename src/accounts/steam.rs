//! Steam installation detection, local account enumeration, persona state
//! configuration, and fast account switching.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::vdf::{
    VdfValue, ensure_section_ci, get_ci, get_mut_ci, get_str_ci, parse_vdf, remove_ci,
    serialize_vdf, set_ci, write_file_with_backup,
};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Base offset separating SteamID64 and 32-bit Steam AccountID.
pub const STEAM_ID64_BASE: u64 = 76_561_197_960_265_728;

/// Steam login persona status (`EPersonaState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum PersonaState {
    Offline = 0,
    #[default]
    Online = 1,
    Busy = 2,
    Away = 3,
    Invisible = 7,
}

impl PersonaState {
    /// Human-readable Chinese label for UI selectors and status pills.
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::Offline => "离线",
            Self::Online => "在线",
            Self::Busy => "忙碌",
            Self::Away => "离开",
            Self::Invisible => "隐身",
        }
    }

    /// Numeric Steam `EPersonaState` code.
    pub fn code(&self) -> u8 {
        *self as u8
    }

    /// Converts a Steam `EPersonaState` integer into [`PersonaState`].
    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Self::Offline,
            1 => Self::Online,
            2 => Self::Busy,
            3 => Self::Away,
            7 => Self::Invisible,
            _ => Self::Online,
        }
    }

    /// Returns all supported persona states in UI display order.
    pub fn all() -> &'static [PersonaState] {
        &[
            Self::Online,
            Self::Invisible,
            Self::Away,
            Self::Busy,
            Self::Offline,
        ]
    }
}

/// Baozi-managed per-account metadata overrides persisted outside Steam's VDF files.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AccountMetaOverride {
    pub remark: String,
    pub custom_launch_args: String,
    pub preferred_state: PersonaState,
}

/// A Steam account discovered from `<steam_path>/config/loginusers.vdf`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SteamAccount {
    pub steam_id64: String,
    pub account_id32: u64,
    pub account_name: String,
    pub persona_name: String,
    pub remember_password: bool,
    pub most_recent: bool,
    pub wants_offline_mode: bool,
    pub timestamp: i64,
    pub remark: String,
    pub custom_launch_args: String,
    pub preferred_state: PersonaState,
}

impl SteamAccount {
    /// Expected local Steam avatar cache path for this account.
    pub fn avatar_path(&self, steam_path: &Path) -> PathBuf {
        steam_path
            .join("config")
            .join("avatarcache")
            .join(format!("{}.png", self.steam_id64))
    }
}

/// Detected local Steam client installation and runtime environment.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SteamEnvironment {
    pub steam_path: Option<PathBuf>,
    pub steam_exe: Option<PathBuf>,
    pub auto_login_user: Option<String>,
    pub steam_running: bool,
}

/// Converts a 64-bit SteamID string to its 32-bit AccountID (`id64 - 76561197960265728`).
pub fn steam_id64_to_account_id32(steam_id64: &str) -> Option<u64> {
    let id64 = steam_id64.trim().parse::<u64>().ok()?;
    id64.checked_sub(STEAM_ID64_BASE)
}

/// Converts a 32-bit Steam AccountID to its 64-bit SteamID string.
pub fn account_id32_to_steam_id64(id32: u64) -> String {
    STEAM_ID64_BASE.saturating_add(id32).to_string()
}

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

fn steam_exe_name() -> &'static str {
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

    candidates.into_iter().find(|p| p.join("config").exists() || p.exists())
}

/// Checks whether `steam.exe` (or `steam` on Unix) is currently running.
pub fn is_steam_running() -> bool {
    #[cfg(target_os = "windows")]
    {
        let output = Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq steam.exe", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match output {
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
                text.contains("steam.exe")
            }
            Err(_) => false,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        Command::new("pgrep")
            .args(["-x", "steam"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}

/// Reads `<steam_path>/config/loginusers.vdf`, merges `overrides`, and sorts accounts by
/// user-defined `custom_order` first, falling back to `most_recent desc -> timestamp desc`.
pub fn load_accounts(
    steam_path: &Path,
    overrides: &HashMap<String, AccountMetaOverride>,
    custom_order: &[String],
) -> Result<Vec<SteamAccount>, String> {
    let vdf_path = steam_path.join("config").join("loginusers.vdf");
    let raw = fs::read_to_string(&vdf_path)
        .map_err(|e| format!("读取 loginusers.vdf 失败 ({}): {}", vdf_path.display(), e))?;
    let root = parse_vdf(&raw)?;

    let Some(users_sec) = get_ci(&root, "users").and_then(VdfValue::as_section) else {
        return Ok(Vec::new());
    };

    let mut accounts = Vec::with_capacity(users_sec.len());
    for (steam_id64, val) in users_sec {
        let Some(fields) = val.as_section() else {
            continue;
        };
        let account_id32 = steam_id64_to_account_id32(steam_id64).unwrap_or(0);
        let account_name = get_str_ci(fields, "AccountName").unwrap_or("").to_string();
        let persona_raw = get_str_ci(fields, "PersonaName").unwrap_or("");
        let persona_name = if persona_raw.is_empty() {
            account_name.clone()
        } else {
            persona_raw.to_string()
        };
        let remember_password = get_str_ci(fields, "RememberPassword") == Some("1");
        let most_recent = get_str_ci(fields, "MostRecent") == Some("1");
        let wants_offline_mode = get_str_ci(fields, "WantsOfflineMode") == Some("1");
        let timestamp = get_str_ci(fields, "Timestamp")
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(0);

        let (remark, custom_launch_args, preferred_state) =
            if let Some(ov) = overrides.get(steam_id64) {
                (
                    ov.remark.clone(),
                    ov.custom_launch_args.clone(),
                    ov.preferred_state,
                )
            } else {
                let default_state = if wants_offline_mode {
                    PersonaState::Offline
                } else {
                    PersonaState::Online
                };
                (String::new(), String::new(), default_state)
            };

        accounts.push(SteamAccount {
            steam_id64: steam_id64.clone(),
            account_id32,
            account_name,
            persona_name,
            remember_password,
            most_recent,
            wants_offline_mode,
            timestamp,
            remark,
            custom_launch_args,
            preferred_state,
        });
    }

    let order_pos: HashMap<&str, usize> = custom_order
        .iter()
        .enumerate()
        .map(|(idx, id)| (id.as_str(), idx))
        .collect();

    accounts.sort_by(|a, b| {
        let pos_a = order_pos.get(a.steam_id64.as_str()).copied().unwrap_or(usize::MAX);
        let pos_b = order_pos.get(b.steam_id64.as_str()).copied().unwrap_or(usize::MAX);
        pos_a
            .cmp(&pos_b)
            .then_with(|| b.most_recent.cmp(&a.most_recent))
            .then_with(|| b.timestamp.cmp(&a.timestamp))
            .then_with(|| a.account_name.cmp(&b.account_name))
    });

    Ok(accounts)
}

/// Updates `<steam_path>/config/loginusers.vdf` (creating `.bak` backup first) so
/// `target_steam_id64` becomes the active auto-login account with the chosen `state`.
pub fn update_loginusers_vdf(
    steam_path: &Path,
    target_steam_id64: &str,
    state: PersonaState,
) -> Result<(), String> {
    let vdf_path = steam_path.join("config").join("loginusers.vdf");
    let raw = fs::read_to_string(&vdf_path)
        .map_err(|e| format!("读取 loginusers.vdf 失败 ({}): {}", vdf_path.display(), e))?;
    let mut root = parse_vdf(&raw)?;

    let users_sec = get_mut_ci(&mut root, "users")
        .and_then(VdfValue::as_section_mut)
        .ok_or_else(|| "loginusers.vdf 中缺少 users 节点".to_string())?;

    let mut found = false;
    let offline_flag = if state == PersonaState::Offline {
        "1"
    } else {
        "0"
    };

    for (steam_id, value) in users_sec.iter_mut() {
        let Some(fields) = value.as_section_mut() else {
            continue;
        };
        if steam_id.eq_ignore_ascii_case(target_steam_id64) {
            found = true;
            set_ci(fields, "MostRecent", VdfValue::Str("1".into()));
            set_ci(fields, "RememberPassword", VdfValue::Str("1".into()));
            set_ci(fields, "AllowAutoLogin", VdfValue::Str("1".into()));
            set_ci(fields, "WantsOfflineMode", VdfValue::Str(offline_flag.into()));
            set_ci(
                fields,
                "SkipOfflineModeWarning",
                VdfValue::Str(offline_flag.into()),
            );
        } else {
            set_ci(fields, "MostRecent", VdfValue::Str("0".into()));
        }
    }

    if !found {
        return Err(format!(
            "在 loginusers.vdf 中未找到目标账号 {}",
            target_steam_id64
        ));
    }

    let serialized = serialize_vdf(&root);
    write_file_with_backup(&vdf_path, &serialized)
}

/// Updates `<steam_path>/userdata/<account_id32>/config/localconfig.vdf` (creating `.bak`
/// backup first) to set `ePersonaState` in both modern `WebStorage` JSON keys
/// (`user_state_<id32>`, `FriendStoreLocalPrefs_<id32>`) and legacy `friends -> PersonaStateDesired`.
///
/// Returns `Ok(true)` if the file existed and was updated, or `Ok(false)` if absent.
pub fn update_localconfig_persona_state(
    steam_path: &Path,
    account_id32: u64,
    state: PersonaState,
) -> Result<bool, String> {
    let vdf_path = steam_path
        .join("userdata")
        .join(account_id32.to_string())
        .join("config")
        .join("localconfig.vdf");

    if !vdf_path.exists() {
        return Ok(false);
    }

    let raw = fs::read_to_string(&vdf_path)
        .map_err(|e| format!("读取 localconfig.vdf 失败 ({}): {}", vdf_path.display(), e))?;
    let mut root = parse_vdf(&raw)?;

    let store = ensure_section_ci(&mut root, "UserLocalConfigStore");
    let code = state.code();

    // 1. Update modern WebStorage JSON keys
    {
        let web_storage = ensure_section_ci(store, "WebStorage");
        let user_state_key = format!("user_state_{}", account_id32);
        let friend_prefs_key = format!("FriendStoreLocalPrefs_{}", account_id32);

        let mut updated_any_json = false;
        for key in [&user_state_key, &friend_prefs_key] {
            if let Some(existing) = get_str_ci(web_storage, key).map(str::to_string) {
                let updated_json = patch_persona_state_json(&existing, code);
                set_ci(web_storage, key.as_str(), VdfValue::Str(updated_json));
                updated_any_json = true;
            }
        }

        if !updated_any_json {
            let created = serde_json::json!({ "ePersonaState": code }).to_string();
            set_ci(web_storage, user_state_key, VdfValue::Str(created));
        }
    }

    // 2. Update legacy friends -> PersonaStateDesired
    {
        let friends = ensure_section_ci(store, "friends");
        set_ci(
            friends,
            "PersonaStateDesired",
            VdfValue::Str(code.to_string()),
        );
    }

    let serialized = serialize_vdf(&root);
    write_file_with_backup(&vdf_path, &serialized)?;
    Ok(true)
}

fn patch_persona_state_json(existing: &str, code: u8) -> String {
    match serde_json::from_str::<serde_json::Value>(existing) {
        Ok(serde_json::Value::Object(mut map)) => {
            map.insert("ePersonaState".to_string(), serde_json::json!(code));
            serde_json::Value::Object(map).to_string()
        }
        _ => serde_json::json!({ "ePersonaState": code }).to_string(),
    }
}

#[cfg(target_os = "windows")]
fn write_steam_autologin_registry(account_name: &str) -> Result<(), String> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey("Software\\Valve\\Steam")
        .map_err(|e| format!("打开 Steam 注册表键失败: {}", e))?;
    key.set_value("AutoLoginUser", &account_name)
        .map_err(|e| format!("写入 AutoLoginUser 注册表失败: {}", e))?;
    key.set_value("RememberPassword", &1u32)
        .map_err(|e| format!("写入 RememberPassword 注册表失败: {}", e))?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn write_steam_autologin_registry(_account_name: &str) -> Result<(), String> {
    Ok(())
}

/// Gracefully shuts down running Steam (`steam.exe -shutdown`), waiting briefly before
/// falling back to force termination if needed.
fn stop_steam_process(steam_exe: &Path) -> Result<(), String> {
    if !is_steam_running() {
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        if steam_exe.exists() {
            let _ = Command::new(steam_exe)
                .arg("-shutdown")
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }

        // Wait up to 5 seconds for graceful shutdown
        for _ in 0..25 {
            thread::sleep(Duration::from_millis(200));
            if !is_steam_running() {
                return Ok(());
            }
        }

        // Fallback to taskkill
        let status = Command::new("taskkill")
            .args(["/F", "/IM", "steam.exe"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("结束 Steam 进程失败: {}", e))?;

        let _ = Command::new("taskkill")
            .args(["/F", "/IM", "steamwebhelper.exe"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        // Brief settle wait so file handles are released
        for _ in 0..10 {
            thread::sleep(Duration::from_millis(150));
            if !is_steam_running() {
                return Ok(());
            }
        }

        if !status.status.success() && is_steam_running() {
            return Err("无法结束正在运行的 Steam 进程，请手动退出 Steam 后重试".to_string());
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if steam_exe.exists() {
            let _ = Command::new(steam_exe).arg("-shutdown").spawn();
        }
        for _ in 0..25 {
            thread::sleep(Duration::from_millis(200));
            if !is_steam_running() {
                return Ok(());
            }
        }
        let _ = Command::new("pkill").args(["-9", "steam"]).output();
    }

    Ok(())
}

/// Splits a shell-style launch arguments string into individual arguments, supporting
/// double-quoted segments.
pub fn parse_launch_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
            }
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            '\\' if in_quotes && chars.peek() == Some(&'"') => {
                chars.next();
                current.push('"');
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

/// Switches the active Steam account to `account` with the desired [`PersonaState`] and
/// extra launch arguments.
///
/// Flow:
/// 1. Gracefully stops running Steam (preventing it from overwriting VDF files on exit).
/// 2. Backs up and updates `config/loginusers.vdf`.
/// 3. Backs up and updates `userdata/<account_id32>/config/localconfig.vdf` (if present).
/// 4. Updates Windows Registry `HKCU\Software\Valve\Steam` (`AutoLoginUser`, `RememberPassword`).
/// 5. Launches `steam.exe` with combined `account.custom_launch_args` + `extra_args`.
pub fn switch_account(
    env: &SteamEnvironment,
    account: &SteamAccount,
    state: PersonaState,
    extra_args: &str,
) -> Result<(), String> {
    let steam_path = env
        .steam_path
        .as_ref()
        .ok_or_else(|| "未检测到 Steam 安装目录，请先在设置中指定路径".to_string())?;
    let steam_exe = env
        .steam_exe
        .clone()
        .unwrap_or_else(|| steam_path.join(steam_exe_name()));

    if !steam_exe.exists() {
        return Err(format!("未找到 Steam 可执行文件: {}", steam_exe.display()));
    }

    // Stop Steam before modifying VDFs so Steam does not overwrite our edits on exit.
    stop_steam_process(&steam_exe)?;

    update_loginusers_vdf(steam_path, &account.steam_id64, state)?;

    if account.account_id32 > 0 {
        let _ = update_localconfig_persona_state(steam_path, account.account_id32, state)?;
    }

    write_steam_autologin_registry(&account.account_name)?;

    let mut args = parse_launch_args(&account.custom_launch_args);
    args.extend(parse_launch_args(extra_args));

    Command::new(&steam_exe)
        .args(&args)
        .spawn()
        .map_err(|e| format!("启动 Steam 失败 ({}): {}", steam_exe.display(), e))?;

    Ok(())
}

/// Clears `AutoLoginUser`, restarts Steam if running, and launches Steam so the user can sign
/// into a new account.
pub fn login_new_account(env: &SteamEnvironment) -> Result<(), String> {
    let steam_path = env
        .steam_path
        .as_ref()
        .ok_or_else(|| "未检测到 Steam 安装目录，请先在设置中指定路径".to_string())?;
    let steam_exe = env
        .steam_exe
        .clone()
        .unwrap_or_else(|| steam_path.join(steam_exe_name()));

    if !steam_exe.exists() {
        return Err(format!("未找到 Steam 可执行文件: {}", steam_exe.display()));
    }

    stop_steam_process(&steam_exe)?;
    write_steam_autologin_registry("")?;

    Command::new(&steam_exe)
        .spawn()
        .map_err(|e| format!("启动 Steam 失败 ({}): {}", steam_exe.display(), e))?;

    Ok(())
}

/// Removes an account entry from `<steam_path>/config/loginusers.vdf` (always creating a `.bak`
/// backup first).
pub fn remove_account_from_vdf(steam_path: &Path, steam_id64: &str) -> Result<(), String> {
    let vdf_path = steam_path.join("config").join("loginusers.vdf");
    let raw = fs::read_to_string(&vdf_path)
        .map_err(|e| format!("读取 loginusers.vdf 失败 ({}): {}", vdf_path.display(), e))?;
    let mut root = parse_vdf(&raw)?;

    let users_sec = get_mut_ci(&mut root, "users")
        .and_then(VdfValue::as_section_mut)
        .ok_or_else(|| "loginusers.vdf 中缺少 users 节点".to_string())?;

    if remove_ci(users_sec, steam_id64).is_none() {
        return Err(format!(
            "在 loginusers.vdf 中未找到待移除的账号 {}",
            steam_id64
        ));
    }

    let serialized = serialize_vdf(&root);
    write_file_with_backup(&vdf_path, &serialized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::vdf::backup_path_for;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_steam_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("baozi_steam_test_{}_{}", tag, nanos));
        fs::create_dir_all(dir.join("config")).unwrap();
        dir
    }

    const SAMPLE_LOGINUSERS: &str = r#"
"users"
{
	"76561198000000010"
	{
		"AccountName"		"charlie"
		"PersonaName"		"Charlie"
		"RememberPassword"		"1"
		"WantsOfflineMode"		"0"
		"SkipOfflineModeWarning"		"0"
		"AllowAutoLogin"		"1"
		"MostRecent"		"0"
		"Timestamp"		"1710000100"
	}
	"76561198000000020"
	{
		"AccountName"		"alice"
		"PersonaName"		"Alice"
		"RememberPassword"		"1"
		"WantsOfflineMode"		"1"
		"SkipOfflineModeWarning"		"1"
		"AllowAutoLogin"		"1"
		"MostRecent"		"1"
		"Timestamp"		"1710000050"
	}
	"76561198000000030"
	{
		"AccountName"		"bob"
		"PersonaName"		"Bob"
		"RememberPassword"		"0"
		"WantsOfflineMode"		"0"
		"MostRecent"		"0"
		"Timestamp"		"1710000200"
	}
}
"#;

    #[test]
    fn steam_id_conversions_and_persona_state() {
        let id64 = "76561198000000020";
        let id32 = steam_id64_to_account_id32(id64).unwrap();
        assert_eq!(id32, 39_734_292);
        assert_eq!(account_id32_to_steam_id64(id32), id64);
        assert_eq!(steam_id64_to_account_id32("12345"), None);
        assert_eq!(steam_id64_to_account_id32("not-a-number"), None);

        assert_eq!(PersonaState::from_code(0), PersonaState::Offline);
        assert_eq!(PersonaState::from_code(7), PersonaState::Invisible);
        assert_eq!(PersonaState::from_code(99), PersonaState::Online);
        assert_eq!(PersonaState::Invisible.label_zh(), "隐身");
        assert_eq!(PersonaState::all().len(), 5);
    }

    #[test]
    fn load_accounts_merges_overrides_and_respects_custom_drag_order() {
        let dir = make_temp_steam_dir("load_sort");
        fs::write(dir.join("config").join("loginusers.vdf"), SAMPLE_LOGINUSERS).unwrap();

        let mut overrides = HashMap::new();
        overrides.insert(
            "76561198000000010".to_string(),
            AccountMetaOverride {
                remark: "大号".into(),
                custom_launch_args: "-silent".into(),
                preferred_state: PersonaState::Invisible,
            },
        );

        // Without custom order: MostRecent alice first, then bob (newer), then charlie
        let default_accounts = load_accounts(&dir, &overrides, &[]).unwrap();
        assert_eq!(default_accounts.len(), 3);
        assert_eq!(default_accounts[0].account_name, "alice");
        assert!(default_accounts[0].most_recent);

        // With user custom drag order: charlie -> bob -> alice
        let custom_order = vec![
            "76561198000000010".to_string(),
            "76561198000000030".to_string(),
            "76561198000000020".to_string(),
        ];
        let accounts = load_accounts(&dir, &overrides, &custom_order).unwrap();
        assert_eq!(accounts.len(), 3);
        assert_eq!(accounts[0].account_name, "charlie");
        assert_eq!(accounts[0].remark, "大号");
        assert_eq!(accounts[0].preferred_state, PersonaState::Invisible);
        assert_eq!(accounts[1].account_name, "bob");
        assert_eq!(accounts[2].account_name, "alice");
        assert!(accounts[2].most_recent);
        assert_eq!(accounts[2].preferred_state, PersonaState::Offline);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_loginusers_and_remove_account_write_backups() {
        let dir = make_temp_steam_dir("update_remove");
        let vdf_path = dir.join("config").join("loginusers.vdf");
        fs::write(&vdf_path, SAMPLE_LOGINUSERS).unwrap();

        update_loginusers_vdf(&dir, "76561198000000030", PersonaState::Offline).unwrap();
        assert!(backup_path_for(&vdf_path).exists());

        let accounts = load_accounts(&dir, &HashMap::new(), &[]).unwrap();
        let bob = accounts.iter().find(|a| a.account_name == "bob").unwrap();
        assert!(bob.most_recent);
        assert!(bob.remember_password);
        assert!(bob.wants_offline_mode);

        let alice = accounts.iter().find(|a| a.account_name == "alice").unwrap();
        assert!(!alice.most_recent);

        // Switch bob back to Online
        update_loginusers_vdf(&dir, "76561198000000030", PersonaState::Online).unwrap();
        let accounts = load_accounts(&dir, &HashMap::new(), &[]).unwrap();
        let bob = accounts.iter().find(|a| a.account_name == "bob").unwrap();
        assert!(!bob.wants_offline_mode);

        // Remove charlie
        remove_account_from_vdf(&dir, "76561198000000010").unwrap();
        let accounts = load_accounts(&dir, &HashMap::new(), &[]).unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(accounts.iter().all(|a| a.account_name != "charlie"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_localconfig_updates_webstorage_json_and_legacy_friends() {
        let dir = make_temp_steam_dir("localconfig");
        let id32 = 39_734_292u64;
        let cfg_dir = dir.join("userdata").join(id32.to_string()).join("config");
        fs::create_dir_all(&cfg_dir).unwrap();
        let localconfig_path = cfg_dir.join("localconfig.vdf");

        let sample = format!(
            r#"
"UserLocalConfigStore"
{{
	"WebStorage"
	{{
		"user_state_{id32}"		"{{\"ePersonaState\":1,\"otherFlag\":true}}"
		"FriendStoreLocalPrefs_{id32}"		"{{\"ePersonaState\":1,\"bSignIntoFriends\":true}}"
	}}
	"friends"
	{{
		"PersonaStateDesired"		"1"
		"AutoSignIntoFriends"		"1"
	}}
}}
"#
        );
        fs::write(&localconfig_path, sample).unwrap();

        let updated = update_localconfig_persona_state(&dir, id32, PersonaState::Invisible).unwrap();
        assert!(updated);
        assert!(backup_path_for(&localconfig_path).exists());

        let reparsed = parse_vdf(&fs::read_to_string(&localconfig_path).unwrap()).unwrap();
        let store = get_ci(&reparsed, "UserLocalConfigStore").unwrap();
        let web = store.get_ci("WebStorage").unwrap();

        let user_state: serde_json::Value =
            serde_json::from_str(web.get_str_ci(&format!("user_state_{id32}")).unwrap()).unwrap();
        assert_eq!(user_state["ePersonaState"], 7);
        assert_eq!(user_state["otherFlag"], true);

        let friend_prefs: serde_json::Value = serde_json::from_str(
            web.get_str_ci(&format!("FriendStoreLocalPrefs_{id32}"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(friend_prefs["ePersonaState"], 7);
        assert_eq!(friend_prefs["bSignIntoFriends"], true);

        let friends = store.get_ci("friends").unwrap();
        assert_eq!(friends.get_str_ci("PersonaStateDesired"), Some("7"));
        assert_eq!(friends.get_str_ci("AutoSignIntoFriends"), Some("1"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_launch_args_handles_quotes() {
        let parsed = parse_launch_args(r#"-silent -console "+exec autoexec.cfg" -applaunch 730"#);
        assert_eq!(
            parsed,
            vec!["-silent", "-console", "+exec autoexec.cfg", "-applaunch", "730"]
        );
    }
}
