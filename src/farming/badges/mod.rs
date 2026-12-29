//! Steam Community Badges fetcher & HTML parser for Baozi's native card farmer.
//!
//! Fetches `steamcommunity.com/profiles/<steamid64>/badges/?l=english&p=N` directly
//! through Baozi's built-in DoH + Akamai domain fronting so card drop scanning works
//! out-of-the-box in mainland China with zero external proxy or ASF dependency.

mod http;
mod parser;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

pub use http::{
    fetch_card_drop_games, fetch_card_drop_games_cancellable, fetch_single_game_drops_cancellable,
};
pub use parser::{parse_badges_html, parse_gamecard_html};

pub(crate) const SCAN_CANCELLED_ERR: &str = "扫描已取消";

/// Steam Community web authentication cookies used solely to read the user's own badges page.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SteamWebSession {
    pub steam_login_secure: String,
    pub session_id: String,
}

impl std::fmt::Debug for SteamWebSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SteamWebSession")
            .field("configured", &self.is_configured())
            .field("has_session_id", &(!self.session_id.trim().is_empty()))
            .field("steam_id64", &self.steam_id64())
            .finish()
    }
}

impl SteamWebSession {
    pub fn is_configured(&self) -> bool {
        !self.steam_login_secure.trim().is_empty()
    }

    /// Extracts the 64-bit SteamID from the prefix of `steamLoginSecure` (`<steamid64>||...` or `%7C%7C`).
    pub fn steam_id64(&self) -> Option<String> {
        let raw = self.steam_login_secure.trim();
        let prefix = raw
            .split("%7C%7C")
            .next()
            .or_else(|| raw.split("%7c%7c").next())
            .or_else(|| raw.split("||").next())
            .unwrap_or("");
        let digits: String = prefix.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.len() == 17 && digits.starts_with("7656119") {
            Some(digits)
        } else {
            None
        }
    }

    /// Parses either raw `steamLoginSecure` + `sessionid` fields OR a full pasted `Cookie:` string.
    pub fn from_user_input(raw_secure_or_cookie: &str, raw_session_id: &str) -> Self {
        let trimmed = raw_secure_or_cookie.trim();
        let mut secure = String::new();
        let mut sid = raw_session_id.trim().to_string();

        if trimmed.contains('=') && (trimmed.contains(';') || trimmed.contains("steamLoginSecure="))
        {
            let cleaned = trimmed
                .strip_prefix("Cookie:")
                .or_else(|| trimmed.strip_prefix("cookie:"))
                .unwrap_or(trimmed);
            for part in cleaned.split(';') {
                let Some((k, v)) = part.trim().split_once('=') else {
                    continue;
                };
                match k.trim() {
                    "steamLoginSecure" => secure = v.trim().to_string(),
                    "sessionid" if sid.is_empty() => sid = v.trim().to_string(),
                    _ => {}
                }
            }
        } else {
            secure = trimmed.to_string();
        }

        Self {
            steam_login_secure: secure,
            session_id: sid,
        }
    }

    pub(crate) fn cookie_header(&self) -> String {
        if self.session_id.trim().is_empty() {
            format!("steamLoginSecure={}", self.steam_login_secure.trim())
        } else {
            format!(
                "sessionid={}; steamLoginSecure={}",
                self.session_id.trim(),
                self.steam_login_secure.trim()
            )
        }
    }
}

/// A single Steam game with remaining trading card drops (or manually added for idling).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BadgeGame {
    pub app_id: u32,
    pub name: String,
    pub cards_remaining: u32,
    pub hours_played: f32,
    #[serde(default)]
    pub manual: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BadgePageParsed {
    pub games: Vec<BadgeGame>,
    pub max_page: u32,
    pub login_required: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BadgeScanResult {
    pub games: Vec<BadgeGame>,
    pub pages_scanned: u32,
    pub total_pages: u32,
}

/// Parsed result of a single-game `/profiles/<id64>/gamecards/<appid>/?l=english` page.
#[derive(Debug, Clone, PartialEq)]
pub struct GameCardPageParsed {
    pub app_id: u32,
    pub name: Option<String>,
    /// `Some(n)` when Steam explicitly states `n` drops remaining (`Some(0)` for "No card drops remaining");
    /// `None` when the page did not contain a recognizable drop-status marker (e.g. error/rate-limit page).
    pub cards_remaining: Option<u32>,
    pub hours_played: Option<f32>,
    pub login_required: bool,
}
