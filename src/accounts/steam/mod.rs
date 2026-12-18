//! Steam installation detection, local account enumeration, persona state
//! configuration, and fast account switching.

mod env;
mod process;
#[cfg(test)]
mod tests;
mod vdf_ops;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use env::detect_steam_env;
pub use process::{
    is_steam_running, login_new_account, open_steam_community_url, parse_launch_args,
    switch_account,
};
pub use vdf_ops::{
    load_accounts, remove_account_from_vdf, update_localconfig_persona_state, update_loginusers_vdf,
};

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
