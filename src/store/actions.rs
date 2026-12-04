//! Async and synchronous command actions mutating Baozi's reactive store and
//! coordinating with `accelerator`, `scripts`, `accounts`, and `farming` backends.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bento::shell::open_directory;
use bento::updater::{UpdateStatus, check_latest_release};
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use crate::accelerator::{
    ProxyMode, SteamGroupId, cert_dir, cleanup_stale_hosts_on_startup,
    restore_system_hosts_permissions,
};
use crate::accounts::{
    PersonaState, SteamAccount, detect_steam_env, is_steam_running as probe_steam_running,
    load_accounts, login_new_account, remove_account_from_vdf, switch_account,
};
use crate::farming::FarmingStrategy;
use crate::scripts::{apply_custom_name_to_source, parse_userscript};

use super::{
    AccelBusyState, AccountAvatarsState, AccountOrderState, AccountsBusyState, CertStatusState,
    FarmingBusyState, FarmingLogsState, FarmingSnapshotState, FarmingStoppingState,
    FarmingSummaryDialogState, LastLoggedInAccountState, ProxyStatsState, SteamAccountsState,
    SteamEnvState, SteamPathOverrideState, UpdateStatusState, accel_busy_sig, accel_config_sig,
    account_avatars_sig, account_order_sig, account_overrides_sig, accounts_busy_sig,
    cert_status_sig, ensure_engine, ensure_farmer, farming_busy_sig, farming_logs_sig,
    farming_settings_sig, farming_snapshot_sig, farming_stopping_sig, farming_summary_dialog_sig,
    last_logged_in_account_sig, notices, persist_prefs, proxy_stats_sig, scripts_sig,
    steam_accounts_sig, steam_env_sig, steam_path_override_sig, test_mode_sig, update_status_sig,
};

static POLL_TICK: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Background Pollers & Quit Cleanup
// ---------------------------------------------------------------------------

/// Starts periodic polling for live proxy metrics/logs, Steam client running
/// state, passive Steam session sync, and native card farmer progress.
pub fn start_background_pollers() {
    if test_mode_sig().get_untracked().0 {
        return;
    }
    let task = set_interval(Duration::from_millis(1200), || {
        let tick = POLL_TICK.fetch_add(1, Ordering::Relaxed);
        poll_proxy_snapshot();
        poll_farming_snapshot();
        if tick.is_multiple_of(3) {
            poll_steam_running_state();
        }
    });
    cleanup(move || task.cancel());
}

fn poll_steam_running_state() {
    spawn(async move {
        if let Ok(running) = blocking(probe_steam_running).await
            && steam_env_sig().with_untracked(|e| e.0.steam_running != running)
        {
            steam_env_sig().update(|e| e.0.steam_running = running);
        }
    });
}

fn poll_proxy_snapshot() {
    let engine = ensure_engine();
    let stats = engine.stats();
    proxy_stats_sig().set(ProxyStatsState(stats));

    // Passively adopt Steam Community login cookies observed on proxied requests.
    if let Some((secure, sid)) = engine.take_captured_steam_session() {
        let mut changed = false;
        farming_settings_sig().update(|s| {
            if s.0.session.steam_login_secure != secure
                || (!sid.is_empty() && s.0.session.session_id != sid)
            {
                s.0.session.steam_login_secure = secure.clone();
                if !sid.is_empty() {
                    s.0.session.session_id = sid.clone();
                }
                changed = true;
            }
        });
        if changed {
            sync_farmer_config();
            persist_prefs();
            scan_farming_badges();
        }
    }
}

fn poll_farming_snapshot() {
    let farmer = ensure_farmer();
    farming_snapshot_sig().set(FarmingSnapshotState(farmer.snapshot()));
    farming_logs_sig().set(FarmingLogsState(farmer.recent_logs()));
    if let Some(summary) = farmer.take_completed_summary()
        && summary.cards_dropped > 0
    {
        farming_summary_dialog_sig().set(FarmingSummaryDialogState(Some(summary)));
    }
}

/// Deterministically stops the Steam accelerator (restoring Hosts / System Proxy)
/// and all local game-idling workers on application exit.
pub fn stop_all_services_on_quit() {
    let engine = ensure_engine();
    if let Err(err) = engine.stop() {
        log::warn!("error stopping accelerator during quit: {err}");
    }
    ensure_farmer().stop();
}

// ---------------------------------------------------------------------------
// Steam Accelerator Actions
// ---------------------------------------------------------------------------

pub fn toggle_accelerator() {
    if proxy_stats_sig().get_untracked().0.running {
        stop_accelerator();
    } else {
        start_accelerator();
    }
}

pub fn start_accelerator() {
    if accel_busy_sig().get_untracked().0 {
        return;
    }
    let cfg = accel_config_sig().get_untracked().0;
    let scripts = if cfg.enable_script_injection {
        scripts_sig().get_untracked().0
    } else {
        Vec::new()
    };
    let engine = ensure_engine();

    accel_busy_sig().set(AccelBusyState(true));
    spawn(async move {
        let res = blocking(move || engine.start(cfg, scripts))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        accel_busy_sig().set(AccelBusyState(false));
        poll_proxy_snapshot();
        match res {
            Ok(()) => notices().notify_ok("Steam 加速已启动"),
            Err(err) => notices().notify_bad(format!("启动加速失败：{err}")),
        }
    });
}

pub fn stop_accelerator() {
    if accel_busy_sig().get_untracked().0 {
        return;
    }
    let engine = ensure_engine();
    accel_busy_sig().set(AccelBusyState(true));
    spawn(async move {
        let res = blocking(move || engine.stop())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        accel_busy_sig().set(AccelBusyState(false));
        poll_proxy_snapshot();
        match res {
            Ok(()) => notices().notify_info("Steam 加速已停止，网络配置已恢复"),
            Err(err) => notices().notify_bad(format!("停止加速时出现异常：{err}")),
        }
    });
}

pub fn set_proxy_mode(mode: ProxyMode) {
    let was_running = proxy_stats_sig().get_untracked().0.running;
    accel_config_sig().update(|c| c.0.mode = mode);
    persist_prefs();
    let label = match mode {
        ProxyMode::Hosts443 => "Hosts 代理模式",
        ProxyMode::SystemProxy => "系统代理模式",
    };
    if was_running {
        notices().notify_info(format!("已切换至{label}，重启加速后生效"));
    } else {
        notices().notify_info(format!("已切换至{label}"));
    }
}

pub fn toggle_steam_group(group: SteamGroupId, enabled: bool) {
    accel_config_sig().update(|c| c.0.set_group_enabled(group, enabled));
    persist_prefs();
}

pub fn set_all_steam_groups_enabled(enabled: bool) {
    accel_config_sig().update(|c| {
        for rule in &mut c.0.rules {
            rule.enabled = enabled;
        }
    });
    persist_prefs();
}

pub fn refresh_cert_status() {
    if test_mode_sig().get_untracked().0 {
        return;
    }
    let engine = ensure_engine();
    spawn(async move {
        let status = blocking(move || engine.cert_status()).await;
        if let Ok(st) = status {
            cert_status_sig().set(CertStatusState(st));
        }
    });
}

pub fn install_root_ca() {
    if accel_busy_sig().get_untracked().0 {
        return;
    }
    let engine = ensure_engine();
    accel_busy_sig().set(AccelBusyState(true));
    spawn(async move {
        let res = blocking(move || engine.ensure_and_install_ca())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        accel_busy_sig().set(AccelBusyState(false));
        match res {
            Ok(status) => {
                cert_status_sig().set(CertStatusState(status));
                notices().notify_ok("Baozi 根证书已生成并安装到系统受信任根证书库");
            }
            Err(err) => notices().notify_bad(format!("安装根证书失败：{err}")),
        }
    });
}

pub fn uninstall_root_ca() {
    if accel_busy_sig().get_untracked().0 {
        return;
    }
    let engine = ensure_engine();
    accel_busy_sig().set(AccelBusyState(true));
    spawn(async move {
        let engine_for_status = engine.clone();
        let res = blocking(move || engine.uninstall_ca())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        let status = blocking(move || engine_for_status.cert_status()).await.ok();
        accel_busy_sig().set(AccelBusyState(false));
        if let Some(st) = status {
            cert_status_sig().set(CertStatusState(st));
        }
        match res {
            Ok(()) => notices().notify_info("已从系统受信任根证书库卸载 Baozi 根证书"),
            Err(err) => notices().notify_bad(format!("卸载根证书失败：{err}")),
        }
    });
}

pub fn open_cert_directory() {
    let dir = cert_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Err(err) = open_directory(&dir) {
        notices().notify_bad(format!("打开证书目录失败：{err}"));
    }
}

pub fn cleanup_stale_hosts_manual() {
    spawn(async move {
        let res = blocking(cleanup_stale_hosts_on_startup)
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        match res {
            Ok(true) => notices().notify_ok("已清理系统 Hosts 中的 Baozi 残留条目"),
            Ok(false) => notices().notify_info("系统 Hosts 干净，未发现 Baozi 残留条目"),
            Err(err) => notices().notify_bad(format!("清理 Hosts 失败：{err}")),
        }
    });
}

pub fn restore_hosts_permissions_manual() {
    spawn(async move {
        let res = blocking(restore_system_hosts_permissions)
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        match res {
            Ok(()) => notices().notify_ok("已恢复系统 Hosts 文件默认权限"),
            Err(err) => notices().notify_bad(format!("恢复 Hosts 权限失败：{err}")),
        }
    });
}

pub fn update_accel_advanced_settings(
    port: u16,
    doh_url: String,
    enable_http80_redirect: bool,
    auto_start_on_launch: bool,
) -> Result<(), String> {
    if port == 0 {
        return Err("系统代理端口必须位于 1 - 65535 之间".to_owned());
    }
    let trimmed_doh = doh_url.trim().to_owned();
    if trimmed_doh.is_empty() {
        return Err("DoH 解析地址不能为空".to_owned());
    }
    accel_config_sig().update(|c| {
        c.0.system_proxy_port = port;
        c.0.doh_url = trimmed_doh;
        c.0.enable_http80_redirect = enable_http80_redirect;
        c.0.auto_start_on_launch = auto_start_on_launch;
    });
    persist_prefs();
    notices().notify_ok("已保存 Steam 代理高级设置");
    Ok(())
}

// ---------------------------------------------------------------------------
// Userscripts Actions
// ---------------------------------------------------------------------------

fn sync_running_scripts() {
    let enabled = accel_config_sig().with_untracked(|c| c.0.enable_script_injection);
    let scripts = scripts_sig().get_untracked().0;
    ensure_engine().update_scripts(enabled, scripts);
}

pub fn set_global_script_injection(enabled: bool) {
    accel_config_sig().update(|c| c.0.enable_script_injection = enabled);
    sync_running_scripts();
    persist_prefs();
    notices().notify_info(if enabled {
        "已开启全局脚本注入（刷新 Steam 页面即可生效）"
    } else {
        "已关闭全局脚本注入"
    });
}

pub fn toggle_script(id: &str, enabled: bool) {
    let target = id.to_owned();
    scripts_sig().update(|list| {
        if let Some(script) = list.0.iter_mut().find(|s| s.id == target) {
            script.enabled = enabled;
        }
    });
    sync_running_scripts();
    persist_prefs();
}

pub fn save_script_from_source_with_name(
    source: &str,
    custom_name: Option<&str>,
    existing_id: Option<String>,
    built_in: bool,
) -> Result<(), String> {
    let targets_builtin = built_in
        || existing_id.as_deref().is_some_and(|id| {
            scripts_sig()
                .with_untracked(|list| list.0.iter().any(|s| s.id == id && s.built_in))
        });
    if targets_builtin {
        return Err("内置预设脚本仅支持只读预览；如需自定义修改，请复制源码后新建脚本".to_owned());
    }

    let effective_source = match custom_name {
        Some(name) if !name.trim().is_empty() => apply_custom_name_to_source(source, name),
        _ => source.to_string(),
    };
    let mut parsed = parse_userscript(&effective_source, existing_id.clone(), false)?;
    let mut updated = false;
    scripts_sig().update(|list| {
        if let Some(id) = existing_id.as_deref()
            && let Some(slot) = list.0.iter_mut().find(|s| s.id == id)
        {
            parsed.enabled = slot.enabled;
            *slot = parsed.clone();
            updated = true;
            return;
        }
        if let Some(slot) = list.0.iter_mut().find(|s| s.id == parsed.id) {
            parsed.enabled = slot.enabled;
            *slot = parsed.clone();
            updated = true;
        } else {
            list.0.push(parsed.clone());
        }
    });
    sync_running_scripts();
    persist_prefs();
    notices().notify_ok(if updated {
        format!("已更新脚本：{}", parsed.name)
    } else {
        format!("已添加脚本：{}", parsed.name)
    });
    Ok(())
}

pub fn delete_script(id: &str) {
    let target = id.to_owned();
    scripts_sig().update(|list| {
        list.0.retain(|s| !(s.id == target && !s.built_in));
    });
    sync_running_scripts();
    persist_prefs();
    notices().notify_info("已删除自定义脚本");
}

// ---------------------------------------------------------------------------
// Steam Accounts Actions
// ---------------------------------------------------------------------------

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
            let override_path = (!override_str.trim().is_empty()).then(|| PathBuf::from(override_str));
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
                        let src = crate::ui::png_data_uri(&bytes)
                            .size(size(px(184.0), px(184.0)));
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
                notices().notify_ok(format!("正在切换到 Steam 账号：{label}（{}）", state.label_zh()));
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
    // flush. Calling `spawn(...)` here would attach the task to the dying dialog owner and cancel
    // it mid-flight, leaving `accounts_busy_sig` stuck at `true` (translucent disabled wash) and
    // never removing the account. Removing a single entry from local `loginusers.vdf` is tiny
    // local file I/O (<1ms), so execute it directly and update in-memory state atomically.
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

// ---------------------------------------------------------------------------
// Native Local Steam Card Farming Actions (Zero ASF Dependency)
// ---------------------------------------------------------------------------

fn sync_farmer_config() {
    let settings = farming_settings_sig().get_untracked().0;
    let steam_dir = steam_env_sig().get_untracked().0.steam_path;
    let doh_url = accel_config_sig().get_untracked().0.doh_url;
    let farmer = ensure_farmer();
    farmer.sync_config(settings, steam_dir, doh_url);
    farming_snapshot_sig().set(FarmingSnapshotState(farmer.snapshot()));
}

pub fn scan_farming_badges() {
    if farming_busy_sig().get_untracked().0 {
        return;
    }
    if !farming_settings_sig().with_untracked(|s| s.0.session.is_configured()) {
        poll_steam_running_state();
        notices().notify_info("开启加速后打开 Steam 即可自动同步待掉卡列表，或直接点「添加游戏」输入 AppID");
        return;
    }
    sync_farmer_config();
    let farmer = ensure_farmer();
    farming_busy_sig().set(FarmingBusyState(true));
    spawn(async move {
        let farmer_bg = farmer.clone();
        let res = blocking(move || farmer_bg.scan_badges_blocking())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        farming_busy_sig().set(FarmingBusyState(false));
        poll_farming_snapshot();
        match res {
            Ok(scan) => {
                let blacklist = farming_settings_sig().with_untracked(|s| s.0.blacklist_app_ids.clone());
                let eligible_games = scan
                    .games
                    .iter()
                    .filter(|g| !blacklist.contains(&g.app_id))
                    .count();
                let cards = crate::farming::count_eligible_remaining_cards(&scan.games, &blacklist);
                notices().notify_ok(format!(
                    "扫描完成：发现 {} 款待掉卡游戏，共剩余 {} 张卡片",
                    eligible_games,
                    cards
                ));
            }
            Err(err) => notices().notify_bad(err),
        }
    });
}

pub fn start_farming() {
    if farming_busy_sig().get_untracked().0 {
        return;
    }
    let steam_running = if test_mode_sig().get_untracked().0 {
        steam_env_sig().with_untracked(|e| e.0.steam_running)
    } else {
        let live = probe_steam_running();
        steam_env_sig().update(|e| e.0.steam_running = live);
        live
    };
    if !steam_running {
        notices().notify_warn("请先启动并登录本地 Steam 客户端后再开始挂卡");
        return;
    }

    sync_farmer_config();
    let farmer = ensure_farmer();
    match farmer.start() {
        Ok(()) => {
            poll_farming_snapshot();
            notices().notify_ok("原生自动挂卡已启动，将自动检测掉卡并轮换游戏");
        }
        Err(err) => notices().notify_warn(err),
    }
}

pub fn stop_farming() {
    if farming_stopping_sig().get_untracked().0 {
        return;
    }
    let farmer = ensure_farmer();
    farming_stopping_sig().set(FarmingStoppingState(true));
    spawn(async move {
        let farmer_bg = farmer.clone();
        let _ = blocking(move || farmer_bg.stop()).await;
        farming_stopping_sig().set(FarmingStoppingState(false));
        poll_farming_snapshot();
        if farming_summary_dialog_sig().get_untracked().0.is_none() {
            notices().notify_info("已停止全部本地挂卡进程");
        }
    });
}

pub fn add_manual_farming_app(raw_input: &str) -> Result<(), String> {
    let mut added = Vec::new();
    for token in raw_input.split([',', '，', ';', ' ', '\n', '\t']) {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            continue;
        }
        let app_id = trimmed
            .parse::<u32>()
            .ok()
            .filter(|&id| id > 0)
            .ok_or_else(|| format!("无效的 Steam AppID：`{trimmed}`"))?;
        if !added.contains(&app_id) {
            added.push(app_id);
        }
    }
    if added.is_empty() {
        return Err("请输入至少一个有效的数字 AppID（例如 730）".to_owned());
    }
    farming_settings_sig().update(|s| {
        for &id in &added {
            if !s.0.manual_app_ids.contains(&id) {
                s.0.manual_app_ids.push(id);
            }
            s.0.blacklist_app_ids.retain(|&b| b != id);
        }
    });
    sync_farmer_config();
    persist_prefs();
    notices().notify_ok(format!("已添加 {} 个手动挂机 AppID", added.len()));
    Ok(())
}

pub fn remove_manual_farming_app(app_id: u32) {
    farming_settings_sig().update(|s| {
        s.0.manual_app_ids.retain(|&id| id != app_id);
    });
    sync_farmer_config();
    persist_prefs();
    notices().notify_info(format!("已移除手动挂机 AppID {app_id}"));
}

pub fn toggle_farming_blacklist(app_id: u32) {
    let mut blacklisted = false;
    farming_settings_sig().update(|s| {
        if let Some(pos) = s.0.blacklist_app_ids.iter().position(|&id| id == app_id) {
            s.0.blacklist_app_ids.remove(pos);
            blacklisted = false;
        } else {
            s.0.blacklist_app_ids.push(app_id);
            blacklisted = true;
        }
    });
    sync_farmer_config();
    persist_prefs();
    notices().notify_info(if blacklisted {
        format!("已将 AppID {app_id} 加入挂卡黑名单（自动跳过）")
    } else {
        format!("已将 AppID {app_id} 移出挂卡黑名单")
    });
}

pub fn update_farming_settings(
    strategy: FarmingStrategy,
    max_concurrent: usize,
    check_interval_secs: u64,
    auto_start_on_launch: bool,
) {
    farming_settings_sig().update(|s| {
        s.0.strategy = strategy;
        s.0.max_concurrent = max_concurrent.clamp(1, 30);
        s.0.check_interval_secs = check_interval_secs.clamp(60, 1800);
        s.0.auto_start_on_launch = auto_start_on_launch;
    });
    sync_farmer_config();
    persist_prefs();
    notices().notify_ok("已保存原生挂卡策略设置");
}

pub fn clear_farming_logs() {
    ensure_farmer().clear_logs();
    farming_logs_sig().set(FarmingLogsState(Vec::new()));
}

// ---------------------------------------------------------------------------
// App Update Checker (Bento Updater)
// ---------------------------------------------------------------------------

pub fn check_for_updates() {
    if matches!(update_status_sig().get_untracked().0, UpdateStatus::Checking) {
        return;
    }
    update_status_sig().set(UpdateStatusState(UpdateStatus::Checking));
    spawn(async move {
        let result = check_latest_release(crate::APP_META, None).await;
        update_status_sig().set(UpdateStatusState(UpdateStatus::from(result)));
    });
}
