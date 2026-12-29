//! Passive Steam Community cookie capture helpers (values are never logged).

use std::sync::Mutex;

use http::{HeaderMap, header};

pub(super) fn is_steam_community_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("steamcommunity.com")
        || host.eq_ignore_ascii_case("www.steamcommunity.com")
}

fn is_valid_steam_login_secure(val: &str) -> bool {
    let trimmed = val.trim();
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("deleted") && trimmed.len() >= 16
}

pub(crate) fn capture_steam_session_from_headers(
    slot: &Mutex<Option<(String, String)>>,
    headers: &HeaderMap,
) {
    let mut secure = None;
    let mut session_id = String::new();
    for cookie_val in headers.get_all(header::COOKIE) {
        let Ok(cookie_header) = cookie_val.to_str() else {
            continue;
        };
        for part in cookie_header.split(';') {
            let Some((k, v)) = part.trim().split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            if key == "steamLoginSecure" && is_valid_steam_login_secure(val) {
                secure = Some(val.to_string());
            } else if key == "sessionid" && !val.is_empty() && !val.eq_ignore_ascii_case("deleted")
            {
                session_id = val.to_string();
            }
        }
    }
    if let Some(sec) = secure
        && let Ok(mut guard) = slot.lock()
    {
        let merged_sid = if !session_id.is_empty() {
            session_id
        } else {
            guard.as_ref().map(|(_, s)| s.clone()).unwrap_or_default()
        };
        *guard = Some((sec, merged_sid));
    }
}

pub(crate) fn capture_steam_session_from_set_cookies(
    slot: &Mutex<Option<(String, String)>>,
    headers: &HeaderMap,
) {
    let mut secure = None;
    let mut session_id = String::new();
    for set_cookie in headers.get_all(header::SET_COOKIE) {
        let Ok(raw) = set_cookie.to_str() else {
            continue;
        };
        let Some(first_pair) = raw.split(';').next() else {
            continue;
        };
        let Some((k, v)) = first_pair.trim().split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key == "steamLoginSecure" && is_valid_steam_login_secure(val) {
            secure = Some(val.to_string());
        } else if key == "sessionid" && !val.is_empty() && !val.eq_ignore_ascii_case("deleted") {
            session_id = val.to_string();
        }
    }
    if let Some(sec) = secure
        && let Ok(mut guard) = slot.lock()
    {
        let merged_sid = if !session_id.is_empty() {
            session_id
        } else {
            guard.as_ref().map(|(_, s)| s.clone()).unwrap_or_default()
        };
        *guard = Some((sec, merged_sid));
    }
}
