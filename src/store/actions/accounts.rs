//! Steam local account refresh, reorder, override, switch, and removal actions.

use std::collections::HashMap;
use std::path::PathBuf;

use bento::shell::open_directory;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use crate::accounts::{
    PersonaState, SteamAccount, detect_steam_env, load_accounts, login_new_account,
    remove_account_from_vdf, switch_account,
};

use super::super::getters::notices;
use super::super::prefs::persist_prefs;
use super::super::state::{
    AccountAvatarsState, AccountOrderState, AccountsBusyState, LastLoggedInAccountState,
    SteamAccountsState, SteamEnvState, SteamPathOverrideState, account_avatars_sig,
    account_order_sig, account_overrides_sig, accounts_busy_sig, last_logged_in_account_sig,
    steam_accounts_sig, steam_env_sig, steam_path_override_sig, test_mode_sig,
};
use super::farming::sync_farmer_config;

pub fn refresh_steam_accounts() {
    if test_mode_sig().get_untracked().0 {
        return;
    }
    let override_str = steam_path_override_sig().get_untracked().0;
    let overrides = account_overrides_sig().get_untracked().0;
    let custom_order = account_order_sig().get_untracked().0;

    accounts_busy_sig().set(AccountsBusyState(true));
    spawn(async move {
        let result = blocking(move || {
            let override_path =
                (!override_str.trim().is_empty()).then(|| PathBuf::from(override_str));
            let env = detect_steam_env(override_path.as_deref());
            let (accounts, accounts_err) = match env.steam_path.as_deref() {
                Some(path) => match load_accounts(path, &overrides, &custom_order) {
                    Ok(list) => (list, None),
                    Err(e) => (Vec::new(), Some(e)),
                },
                None => (Vec::new(), None),
            };
            let mut avatars: HashMap<String, ImageSrc> = HashMap::new();
            if let Some(steam_dir) = env.steam_path.as_deref() {
                for acc in &accounts {
                    let avatar_file = acc.avatar_path(steam_dir);
                    if let Ok(bytes) = std::fs::read(&avatar_file)
                        && !bytes.is_empty()
                    {
                        let src =
                            crate::ui::png_data_uri(&bytes).size(size(px(184.0), px(184.0)));
                        avatars.insert(acc.steam_id64.clone(), src);
                    }
                }
            }
            (env, accounts, avatars, accounts_err)
        })
        .await;

        accounts_busy_sig().set(AccountsBusyState(false));
        if let Ok((env, accounts, avatars, accounts_err)) = result {
            if let Some(recent_id) = accounts
                .iter()
                .find(|a| a.most_recent)
                .map(|a| a.steam_id64.clone())
            {
                let current = last_logged_in_account_sig().get_untracked().0;
                if current.as_deref() != Some(recent_id.as_str()) {
                    last_logged_in_account_sig().set(LastLoggedInAccountState(Some(recent_id)));
                    persist_prefs();
                }
            }
            steam_env_sig().set(SteamEnvState(env));
            steam_accounts_sig().set(SteamAccountsState(accounts));
            account_avatars_sig().set(AccountAvatarsState(avatars));
            sync_farmer_config();
            if let Some(err) = accounts_err {
                log::warn!("load_accounts warning: {err}");
            }
        }
    });
}

pub fn update_steam_path_override(path: String) {
    steam_path_override_sig().set(SteamPathOverrideState(path.trim().to_owned()));
    persist_prefs();
    refresh_steam_accounts();
    notices().notify_ok("已更新自定义 Steam 路径配置");
}

pub fn open_steam_directory() {
    if let Some(path) = steam_env_sig().get_untracked().0.steam_path {
        if let Err(err) = open_directory(&path) {
            notices().notify_bad(format!("打开 Steam 目录失败：{err}"));
        }
    } else {
        notices().notify_warn("尚未检测到本地 Steam 安装目录");
    }
}

/// Moves account `from_steam_id64` to the current display slot of `to_steam_id64`
/// and persists the custom account order.
pub fn reorder_steam_account(from_steam_id64: &str, to_steam_id64: &str) {
    if from_steam_id64 == to_steam_id64 {
        return;
    }
    let mut new_order: Option<Vec<String>> = None;
    steam_accounts_sig().update(|list| {
        let Some(from_idx) = list.0.iter().position(|a| a.steam_id64 == from_steam_id64) else {
            return;
        };
        let Some(to_idx) = list.0.iter().position(|a| a.steam_id64 == to_steam_id64) else {
            return;
        };
        if from_idx == to_idx {
            return;
        }
        let item = list.0.remove(from_idx);
        list.0.insert(to_idx, item);
        new_order = Some(list.0.iter().map(|a| a.steam_id64.clone()).collect());
    });
    if let Some(order) = new_order {
        account_order_sig().set(AccountOrderState(order));
        persist_prefs();
    }
}

pub fn save_account_override(
    steam_id64: String,
    remark: String,
    custom_launch_args: String,
    preferred_state: PersonaState,
) {
    account_overrides_sig().update(|map| {
        let entry = map.0.entry(steam_id64.clone()).or_default();
        entry.remark = remark.trim().to_owned();
        entry.custom_launch_args = custom_launch_args.trim().to_owned();
        entry.preferred_state = preferred_state;
    });
    steam_accounts_sig().update(|list| {
        if let Some(acc) = list.0.iter_mut().find(|a| a.steam_id64 == steam_id64) {
            acc.remark = remark.trim().to_owned();
            acc.custom_launch_args = custom_launch_args.trim().to_owned();
            acc.preferred_state = preferred_state;
        }
    });
    persist_prefs();
    notices().notify_ok("已保存账号备注与启动参数");
}

pub fn switch_steam_account(account: SteamAccount) {
    let state = account.preferred_state;
    switch_steam_account_with_state(account, state);
}

pub fn switch_steam_account_with_state(account: SteamAccount, state: PersonaState) {
    let env = steam_env_sig().get_untracked().0;
    let target_id = account.steam_id64.clone();
    let label = if account.persona_name.is_empty() {
        account.account_name.clone()
    } else {
        account.persona_name.clone()
    };

    accounts_busy_sig().set(AccountsBusyState(true));
    spawn(async move {
        let res = blocking(move || switch_account(&env, &account, state, ""))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        accounts_busy_sig().set(AccountsBusyState(false));
        match res {
            Ok(()) => {
                last_logged_in_account_sig().set(LastLoggedInAccountState(Some(target_id.clone())));
                steam_accounts_sig().update(|list| {
                    for acc in &mut list.0 {
                        acc.most_recent = acc.steam_id64 == target_id;
                    }
                });
                persist_prefs();
                notices().notify_ok(format!(
                    "正在切换到 Steam 账号：{label}（{}）",
                    state.label_zh()
                ));
                refresh_steam_accounts();
            }
            Err(err) => notices().notify_bad(format!("切换账号失败：{err}")),
        }
    });
}

pub fn login_new_steam_account() {
    let env = steam_env_sig().get_untracked().0;
    accounts_busy_sig().set(AccountsBusyState(true));
    spawn(async move {
        let res = blocking(move || login_new_account(&env))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        accounts_busy_sig().set(AccountsBusyState(false));
        match res {
            Ok(()) => {
                notices().notify_info("已清除自动登录并启动 Steam，请在新窗口中登录账号");
                refresh_steam_accounts();
            }
            Err(err) => notices().notify_bad(format!("启动 Steam 登录失败：{err}")),
        }
    });
}

pub fn remove_steam_account(account: SteamAccount) {
    let steam_id64 = account.steam_id64.clone();
    let display = if account.persona_name.is_empty() {
        account.account_name.clone()
    } else {
        account.persona_name.clone()
    };

    // NOTE: This action is invoked from the confirmation dialog's `on_confirm` handler right after
    // `close_remove_account_confirm()`, which tears down the dialog's reactive owner on the next
    // flush. Executing small local VDF removal synchronously avoids orphaned async cancellation.
    if !test_mode_sig().get_untracked().0 {
        let Some(steam_path) = steam_env_sig().get_untracked().0.steam_path else {
            notices().notify_bad("未检测到 Steam 目录，无法移除登录记录");
            return;
        };
        if let Err(err) = remove_account_from_vdf(&steam_path, &steam_id64) {
            notices().notify_bad(format!("移除账号记录失败：{err}"));
            return;
        }
    }

    steam_accounts_sig().update(|list| {
        list.0.retain(|a| a.steam_id64 != steam_id64);
    });
    account_avatars_sig().update(|map| {
        map.0.remove(&steam_id64);
    });
    account_overrides_sig().update(|map| {
        map.0.remove(&steam_id64);
    });
    account_order_sig().update(|order| {
        order.0.retain(|id| id != &steam_id64);
    });
    if last_logged_in_account_sig().get_untracked().0.as_deref() == Some(steam_id64.as_str()) {
        last_logged_in_account_sig().set(LastLoggedInAccountState(None));
    }
    accounts_busy_sig().set(AccountsBusyState(false));
    persist_prefs();
    notices().notify_info(format!("已从 loginusers.vdf 移除账号记录：{display}"));
}
