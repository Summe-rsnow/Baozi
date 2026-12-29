//! Preferences persistence, DPAPI Steam session cookie encryption, and store bootstrap.

use std::collections::HashMap;

use base64::Engine;
use bento::shell::{CloseBehavior, ThemeMode};
use nsh_core::storage::Storage;
use serde::{Deserialize, Serialize};

use crate::accelerator::AcceleratorConfig;
use crate::accounts::AccountMetaOverride;
use crate::farming::{FarmingSettings, SteamWebSession};
use crate::scripts::{UserScript, built_in_steam_scripts};

use super::actions::{
    refresh_cert_status, refresh_steam_accounts, start_accelerator, start_farming,
};
use super::getters::notices;
use super::keymap::{desktop_keymap, load_persisted_keymap};
use super::state::{
    AccelConfigState, AccountOrderState, AccountOverridesState, CloseBehaviorState,
    FarmingSettingsState, FarmingSnapshotState, LastLoggedInAccountState, PrefsCorruptState,
    RouteHistoryState, ScriptsState, SteamPathOverrideState, TestModeState, ThemeModeState,
    accel_config_sig, account_order_sig, account_overrides_sig, close_behavior_sig, ensure_engine,
    ensure_farmer, farming_settings_sig, farming_snapshot_sig, last_logged_in_account_sig,
    prefs_corrupt_sig, route_history_sig, scripts_sig, steam_path_override_sig, test_mode_sig,
    theme_mode_sig,
};

const PREFS_STORAGE_KEY: &str = "baozi.prefs.v1";
const PREFS_CORRUPT_BACKUP_KEY: &str = "baozi.prefs.v1.corrupt";
const DPAPI_PREFIX: &str = "dpapi:v1:";
const DPAPI_ENTROPY: &[u8] = b"com.xcmm.baozi.steam.session.v1";

/// Persisted user preferences and configurations stored in NSH `Storage`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct BaoziPrefs {
    pub theme_mode: ThemeMode,
    pub close_behavior: CloseBehavior,
    pub accelerator_config: AcceleratorConfig,
    pub scripts: Vec<UserScript>,
    pub steam_path_override: String,
    pub account_overrides: HashMap<String, AccountMetaOverride>,
    pub account_order: Vec<String>,
    pub last_logged_in_steam_id64: Option<String>,
    pub farming_settings: FarmingSettings,
}

impl Default for BaoziPrefs {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            close_behavior: CloseBehavior::Tray,
            accelerator_config: AcceleratorConfig::default_steam_preset(),
            scripts: built_in_steam_scripts(),
            steam_path_override: String::new(),
            account_overrides: HashMap::new(),
            account_order: Vec::new(),
            last_logged_in_steam_id64: None,
            farming_settings: FarmingSettings::default(),
        }
    }
}

/// Keeps built-in Steam acceleration rules synced to the current default preset while preserving
/// each Steam group's enabled/disabled toggle chosen by the user.
pub(super) fn migrate_builtin_accel_rules(cfg: &mut AcceleratorConfig) {
    let mut defaults = AcceleratorConfig::default_steam_preset();
    for rule in &mut defaults.rules {
        if let Some(saved) = cfg.rules.iter().find(|r| r.group == rule.group) {
            rule.enabled = saved.enabled;
        }
    }
    cfg.rules = defaults.rules;
}

/// Ensures built-in scripts stay synced to Baozi's canonical read-only presets while
/// preserving each built-in script's user `enabled` toggle and all custom scripts.
pub(super) fn merge_scripts_with_builtins(saved: Vec<UserScript>) -> Vec<UserScript> {
    let builtins = built_in_steam_scripts();
    if saved.is_empty() {
        return builtins;
    }
    let mut out = Vec::new();
    for mut preset in builtins {
        if let Some(existing) = saved.iter().find(|s| s.id == preset.id) {
            preset.enabled = existing.enabled;
        }
        preset.built_in = true;
        out.push(preset);
    }
    for script in saved {
        if !script.built_in && !out.iter().any(|s| s.id == script.id) {
            out.push(script);
        }
    }
    out
}

pub(super) fn protect_steam_session(session: &SteamWebSession) -> SteamWebSession {
    SteamWebSession {
        steam_login_secure: protect_secret(&session.steam_login_secure),
        session_id: protect_secret(&session.session_id),
    }
}

/// Returns `(decrypted_session, migrated_from_plaintext)`.
pub(super) fn unprotect_steam_session(session: &SteamWebSession) -> (SteamWebSession, bool) {
    let (secure, m1) = unprotect_secret(&session.steam_login_secure);
    let (sid, m2) = unprotect_secret(&session.session_id);
    (
        SteamWebSession {
            steam_login_secure: secure,
            session_id: sid,
        },
        m1 || m2,
    )
}

pub(super) fn protect_upstream_proxy(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with(DPAPI_PREFIX) {
        return trimmed.to_owned();
    }
    let has_creds = trimmed.contains('@')
        || crate::accelerator::UpstreamProxy::parse(trimmed)
            .ok()
            .flatten()
            .is_some_and(|p| p.username.is_some() || p.password.is_some());
    if has_creds {
        protect_secret(trimmed)
    } else {
        trimmed.to_owned()
    }
}

/// Returns `(decrypted_upstream_proxy, migrated_from_plaintext_creds)`.
pub(super) fn unprotect_upstream_proxy(stored: &str) -> (String, bool) {
    let trimmed = stored.trim();
    if trimmed.is_empty() {
        return (String::new(), false);
    }
    if trimmed.starts_with(DPAPI_PREFIX) {
        return unprotect_secret(trimmed);
    }
    let has_creds = trimmed.contains('@')
        || crate::accelerator::UpstreamProxy::parse(trimmed)
            .ok()
            .flatten()
            .is_some_and(|p| p.username.is_some() || p.password.is_some());
    (trimmed.to_owned(), has_creds)
}

pub(super) fn protect_secret(plain: &str) -> String {
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with(DPAPI_PREFIX) {
        return trimmed.to_owned();
    }
    match dpapi_protect(trimmed.as_bytes()) {
        Ok(cipher) => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&cipher);
            format!("{DPAPI_PREFIX}{b64}")
        }
        Err(err) => {
            log::warn!("failed to encrypt Steam session secret for persistence: {err}");
            String::new()
        }
    }
}

pub(super) fn unprotect_secret(stored: &str) -> (String, bool) {
    let trimmed = stored.trim();
    if trimmed.is_empty() {
        return (String::new(), false);
    }
    if let Some(b64) = trimmed.strip_prefix(DPAPI_PREFIX) {
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) else {
            log::warn!("corrupt base64 in persisted DPAPI Steam session cookie");
            return (String::new(), false);
        };
        match dpapi_unprotect(&bytes) {
            Ok(plain) => match String::from_utf8(plain) {
                Ok(text) => (text, false),
                Err(_) => {
                    log::warn!("non-UTF-8 Steam session cookie after DPAPI decrypt");
                    (String::new(), false)
                }
            },
            Err(err) => {
                log::warn!("failed to decrypt persisted DPAPI Steam session cookie: {err}");
                (String::new(), false)
            }
        }
    } else {
        // Legacy plaintext entry from <=1.0.3: accept once in memory and re-encrypt on startup.
        (trimmed.to_owned(), true)
    }
}

#[cfg(target_os = "windows")]
fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[repr(C)]
    struct CryptoapiBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            p_data_in: *const CryptoapiBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const CryptoapiBlob,
            pv_reserved: *const c_void,
            p_prompt_struct: *const c_void,
            dw_flags: u32,
            p_data_out: *mut CryptoapiBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    let data_in = CryptoapiBlob {
        cb_data: u32::try_from(plain.len()).map_err(|_| "Secret too large for DPAPI")?,
        pb_data: plain.as_ptr() as *mut u8,
    };
    let entropy = CryptoapiBlob {
        cb_data: DPAPI_ENTROPY.len() as u32,
        pb_data: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut data_out = CryptoapiBlob {
        cb_data: 0,
        pb_data: null_mut(),
    };

    let ok = unsafe {
        CryptProtectData(
            &data_in,
            null(),
            &entropy,
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut data_out,
        )
    };
    if ok == 0 {
        return Err(format!(
            "CryptProtectData failed: {}",
            std::io::Error::last_os_error()
        ));
    }

    let out = if data_out.pb_data.is_null() || data_out.cb_data == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(data_out.pb_data, data_out.cb_data as usize) }.to_vec()
    };
    if !data_out.pb_data.is_null() {
        unsafe {
            let _ = LocalFree(data_out.pb_data as *mut c_void);
        }
    }
    Ok(out)
}

#[cfg(target_os = "windows")]
fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[repr(C)]
    struct CryptoapiBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptUnprotectData(
            p_data_in: *const CryptoapiBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const CryptoapiBlob,
            pv_reserved: *const c_void,
            p_prompt_struct: *const c_void,
            dw_flags: u32,
            p_data_out: *mut CryptoapiBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    let data_in = CryptoapiBlob {
        cb_data: u32::try_from(cipher.len()).map_err(|_| "Ciphertext too large for DPAPI")?,
        pb_data: cipher.as_ptr() as *mut u8,
    };
    let entropy = CryptoapiBlob {
        cb_data: DPAPI_ENTROPY.len() as u32,
        pb_data: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut data_out = CryptoapiBlob {
        cb_data: 0,
        pb_data: null_mut(),
    };

    let ok = unsafe {
        CryptUnprotectData(
            &data_in,
            null_mut(),
            &entropy,
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut data_out,
        )
    };
    if ok == 0 {
        return Err(format!(
            "CryptUnprotectData failed: {}",
            std::io::Error::last_os_error()
        ));
    }

    let out = if data_out.pb_data.is_null() || data_out.cb_data == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(data_out.pb_data, data_out.cb_data as usize) }.to_vec()
    };
    if !data_out.pb_data.is_null() {
        unsafe {
            let _ = LocalFree(data_out.pb_data as *mut c_void);
        }
    }
    Ok(out)
}

#[cfg(not(target_os = "windows"))]
fn dpapi_protect(_plain: &[u8]) -> Result<Vec<u8>, String> {
    Err("Windows DPAPI is not available on this platform".to_string())
}

#[cfg(not(target_os = "windows"))]
fn dpapi_unprotect(_cipher: &[u8]) -> Result<Vec<u8>, String> {
    Err("Windows DPAPI is not available on this platform".to_string())
}

/// Persists current preferences and configs into NSH `Storage`, encrypting Steam cookies
/// and upstream proxy credentials via DPAPI. Refuses to overwrite a corrupted prefs blob.
pub(super) fn persist_prefs() {
    if test_mode_sig().get_untracked().0 {
        return;
    }
    if prefs_corrupt_sig().get_untracked().0 {
        log::warn!("skipping prefs save to avoid overwriting backed-up corrupt prefs");
        return;
    }
    let mut accelerator_config = accel_config_sig().get_untracked().0;
    accelerator_config.upstream_proxy = protect_upstream_proxy(&accelerator_config.upstream_proxy);
    let mut farming_settings = farming_settings_sig().get_untracked().0;
    farming_settings.session = protect_steam_session(&farming_settings.session);

    let prefs = BaoziPrefs {
        theme_mode: theme_mode_sig().get_untracked().0,
        close_behavior: close_behavior_sig().get_untracked().0,
        accelerator_config,
        scripts: scripts_sig().get_untracked().0,
        steam_path_override: steam_path_override_sig().get_untracked().0,
        account_overrides: account_overrides_sig().get_untracked().0,
        account_order: account_order_sig().get_untracked().0,
        last_logged_in_steam_id64: last_logged_in_account_sig().get_untracked().0,
        farming_settings,
    };

    match serde_json::to_string(&prefs) {
        Ok(json) => {
            if let Err(err) = Storage::set_item(PREFS_STORAGE_KEY, json) {
                log::error!("failed to persist Baozi preferences: {err}");
                notices().notify_bad(format!("保存本地配置失败：{err}"));
            }
        }
        Err(err) => {
            log::error!("failed to serialize Baozi preferences: {err}");
            notices().notify_bad(format!("序列化本地配置失败：{err}"));
        }
    }
}

pub(super) fn decode_prefs_with_recovery(
    raw: Option<String>,
) -> (BaoziPrefs, bool, Option<String>) {
    match raw {
        None => (BaoziPrefs::default(), false, None),
        Some(text) => match serde_json::from_str::<BaoziPrefs>(&text) {
            Ok(parsed) => (parsed, false, None),
            Err(err) => {
                log::error!("corrupt Baozi preferences JSON; preserving backup: {err}");
                (BaoziPrefs::default(), true, Some(text))
            }
        },
    }
}

/// Initializes Baozi's reactive store. When `test_mode` is true, skips OS registry,
/// Hosts cleanup, certutil, Steam disk probes, and background auto-starts.
pub fn load(test_mode: bool) {
    test_mode_sig().set(TestModeState(test_mode));
    prefs_corrupt_sig().set(PrefsCorruptState(false));
    let _ = ensure_engine();
    let farmer = ensure_farmer();

    let (mut prefs, prefs_corrupt, corrupt_raw) = if test_mode {
        (BaoziPrefs::default(), false, None)
    } else {
        decode_prefs_with_recovery(Storage::get_item(PREFS_STORAGE_KEY))
    };
    if prefs_corrupt {
        prefs_corrupt_sig().set(PrefsCorruptState(true));
        if let Some(raw) = corrupt_raw
            && let Err(err) = Storage::set_item(PREFS_CORRUPT_BACKUP_KEY, raw)
        {
            log::error!("failed to back up corrupt Baozi preferences: {err}");
        }
        notices()
            .notify_bad("本地配置文件已损坏，已保留原始备份并暂停覆盖写入，请检查或重置后重启");
    }

    let (decrypted_proxy, migrated_proxy) =
        unprotect_upstream_proxy(&prefs.accelerator_config.upstream_proxy);
    prefs.accelerator_config.upstream_proxy = decrypted_proxy;

    let (decrypted_session, migrated_cookies) =
        unprotect_steam_session(&prefs.farming_settings.session);
    prefs.farming_settings.session = decrypted_session;

    let merged_scripts = merge_scripts_with_builtins(prefs.scripts);

    let mut accel_cfg = prefs.accelerator_config.clone();
    migrate_builtin_accel_rules(&mut accel_cfg);

    theme_mode_sig().set(ThemeModeState(prefs.theme_mode));
    prefs.theme_mode.apply();
    close_behavior_sig().set(CloseBehaviorState(prefs.close_behavior));
    accel_config_sig().set(AccelConfigState(accel_cfg.clone()));
    scripts_sig().set(ScriptsState(merged_scripts));
    steam_path_override_sig().set(SteamPathOverrideState(prefs.steam_path_override));
    account_overrides_sig().set(AccountOverridesState(prefs.account_overrides));
    account_order_sig().set(AccountOrderState(prefs.account_order));
    last_logged_in_account_sig().set(LastLoggedInAccountState(prefs.last_logged_in_steam_id64));
    farming_settings_sig().set(FarmingSettingsState(prefs.farming_settings.clone()));
    farmer.sync_config(
        prefs.farming_settings.clone(),
        None,
        accel_cfg.upstream_proxy.clone(),
    );
    farming_snapshot_sig().set(FarmingSnapshotState(farmer.snapshot()));

    route_history_sig().set(RouteHistoryState::default());

    if test_mode {
        desktop_keymap().reset_all();
        desktop_keymap().set_recording(false);
        bento::shell::init_autostart_for_test(false);
        return;
    }

    load_persisted_keymap();

    if (migrated_cookies || migrated_proxy) && !prefs_corrupt {
        persist_prefs();
    }

    bento::shell::init_autostart("com.xcmm.baozi", Some("Baozi"));

    // Clean up any stale Baozi Hosts block left from a previous crash.
    match crate::accelerator::cleanup_stale_hosts_on_startup() {
        Ok(true) => {
            notices().notify_warn("检测到上次异常退出残留的 Hosts 规则，已自动清理恢复");
        }
        Ok(false) => {}
        Err(err) => {
            log::warn!("failed to clean stale hosts on startup: {err}");
        }
    }

    // Restore any stale Windows System Proxy snapshot left from a previous crash.
    match crate::accelerator::cleanup_stale_sysproxy_on_startup() {
        Ok(true) => {
            notices().notify_warn("检测到上次异常退出残留的系统代理设置，已自动恢复");
        }
        Ok(false) => {}
        Err(err) => {
            log::warn!("failed to restore stale system proxy on startup: {err}");
        }
    }

    refresh_cert_status();
    refresh_steam_accounts();

    if accel_cfg.auto_start_on_launch && !accel_cfg.upstream_proxy.trim().is_empty() {
        start_accelerator();
    }
    if prefs.farming_settings.auto_start_on_launch {
        start_farming();
    }
}
