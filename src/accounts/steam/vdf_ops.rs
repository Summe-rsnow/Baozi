//! Steam `loginusers.vdf` / `localconfig.vdf` / Windows registry mutations.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::accounts::vdf::{
    VdfValue, ensure_section_ci, get_ci, get_mut_ci, get_str_ci, parse_vdf, remove_ci,
    serialize_vdf, set_ci, write_file_with_backup,
};

use super::{AccountMetaOverride, PersonaState, SteamAccount, steam_id64_to_account_id32};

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
        let pos_a = order_pos
            .get(a.steam_id64.as_str())
            .copied()
            .unwrap_or(usize::MAX);
        let pos_b = order_pos
            .get(b.steam_id64.as_str())
            .copied()
            .unwrap_or(usize::MAX);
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
            set_ci(
                fields,
                "WantsOfflineMode",
                VdfValue::Str(offline_flag.into()),
            );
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
pub(super) fn write_steam_autologin_registry(account_name: &str) -> Result<(), String> {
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
pub(super) fn write_steam_autologin_registry(_account_name: &str) -> Result<(), String> {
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
