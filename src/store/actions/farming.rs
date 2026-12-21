//! Native card-farming store actions (moving Steam running probes off the UI thread).

use nsh_core::prelude::*;

use crate::accounts::{is_steam_running as probe_steam_running, open_steam_community_url};
use crate::farming::{FarmingStrategy, SteamWebSession};

use super::super::getters::notices;
use super::super::prefs::persist_prefs;
use super::super::state::{
    FarmingBusyState, FarmingLogsState, FarmingSnapshotState, FarmingStoppingState,
    accel_config_sig, accel_running_sig, ensure_engine, ensure_farmer, farming_busy_sig,
    farming_logs_sig, farming_settings_sig, farming_snapshot_sig, farming_stopping_sig,
    steam_env_sig, test_mode_sig,
};
use super::{poll_farming_snapshot, poll_steam_running_state};

const STEAM_BADGES_SYNC_URL: &str = "https://steamcommunity.com/my/badges/";

pub(super) fn sync_farmer_config() {
    let settings = farming_settings_sig().get_untracked().0;
    let steam_dir = steam_env_sig().get_untracked().0.steam_path;
    let upstream_proxy = accel_config_sig().get_untracked().0.upstream_proxy;
    let farmer = ensure_farmer();
    farmer.sync_config(settings, steam_dir, upstream_proxy);
    farming_snapshot_sig().set(FarmingSnapshotState(farmer.snapshot()));
}

/// Adopts a passively captured `(steamLoginSecure, sessionid)` from the local proxy.
/// Returns `true` when the session changed or recovered from an expired state.
pub(super) fn adopt_captured_steam_session(secure: String, sid: String) -> bool {
    let was_expired = farming_snapshot_sig().with_untracked(|s| s.0.session_expired);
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
    if changed || was_expired {
        farming_snapshot_sig().update(|snap| {
            snap.0.session_expired = false;
            snap.0.last_error = None;
        });
        sync_farmer_config();
        persist_prefs();
        return true;
    }
    false
}

/// Saves a user-pasted `steamLoginSecure` or full `Cookie:` header and scans badges immediately.
pub fn save_manual_farming_session(raw_input: &str) -> Result<(), String> {
    let parsed = SteamWebSession::from_user_input(raw_input, "");
    if !parsed.is_configured() {
        return Err("未识别到有效的 steamLoginSecure，请粘贴完整 Cookie 或令牌值".to_owned());
    }
    farming_settings_sig().update(|s| {
        s.0.session = parsed;
    });
    farming_snapshot_sig().update(|snap| {
        snap.0.session_expired = false;
        snap.0.last_error = None;
    });
    sync_farmer_config();
    persist_prefs();
    notices().notify_ok("已保存 Steam 社区会话，正在扫描待掉卡队列…");
    if !test_mode_sig().get_untracked().0 {
        scan_farming_badges();
    }
    Ok(())
}

/// Actively triggers Steam's built-in authenticated browser to open the Badges page so Baozi's
/// local proxy captures `steamLoginSecure` within ~1 second without manual browsing.
pub fn trigger_steam_session_sync() {
    if let Some((secure, sid)) = ensure_engine().take_captured_steam_session()
        && adopt_captured_steam_session(secure, sid)
    {
        notices().notify_ok("已同步捕获到的 Steam 社区会话，正在刷新队列…");
        if !test_mode_sig().get_untracked().0 {
            scan_farming_badges();
        }
        return;
    }

    if test_mode_sig().get_untracked().0 {
        notices().notify_info("已触发 Steam 徽章页会话同步");
        return;
    }

    if !accel_running_sig().get_untracked().0 {
        notices().notify_warn(
            "请先在「网络」页开启 Steam 加速，再点击一键同步（或点击「粘贴 Cookie」手动配置）",
        );
        return;
    }

    let env = steam_env_sig().get_untracked().0;
    spawn(async move {
        let live = blocking(probe_steam_running).await.unwrap_or(false);
        steam_env_sig().update(|e| e.0.steam_running = live);
        if !live {
            notices().notify_warn("请先启动并登录本地 Steam 客户端后再同步会话");
            return;
        }
        let open_res = blocking(move || open_steam_community_url(&env, STEAM_BADGES_SYNC_URL))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        match open_res {
            Ok(()) => notices().notify_info(
                "已在 Steam 客户端打开徽章页，等待页面加载后将自动捕获会话并刷新队列…",
            ),
            Err(err) => notices().notify_bad(err),
        }
    });
}

pub fn scan_farming_badges() {
    if farming_busy_sig().get_untracked().0 {
        return;
    }
    if let Some((secure, sid)) = ensure_engine().take_captured_steam_session() {
        let _ = adopt_captured_steam_session(secure, sid);
    }
    if !farming_settings_sig().with_untracked(|s| s.0.session.is_configured()) {
        poll_steam_running_state();
        notices().notify_info(
            "尚未捕获到 Steam 社区会话：点击「一键同步会话」或在「网络」开启加速后打开 Steam 徽章页即可自动同步",
        );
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
                let blacklist =
                    farming_settings_sig().with_untracked(|s| s.0.blacklist_app_ids.clone());
                let eligible_games = scan
                    .games
                    .iter()
                    .filter(|g| !blacklist.contains(&g.app_id))
                    .count();
                let cards = crate::farming::count_eligible_remaining_cards(&scan.games, &blacklist);
                notices().notify_ok(format!(
                    "扫描完成：发现 {} 款待掉卡游戏，共剩余 {} 张卡片",
                    eligible_games, cards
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
    if test_mode_sig().get_untracked().0 {
        let steam_running = steam_env_sig().with_untracked(|e| e.0.steam_running);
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
        return;
    }

    farming_busy_sig().set(FarmingBusyState(true));
    spawn(async move {
        let live = blocking(probe_steam_running).await.unwrap_or(false);
        steam_env_sig().update(|e| e.0.steam_running = live);
        if !live {
            farming_busy_sig().set(FarmingBusyState(false));
            notices().notify_warn("请先启动并登录本地 Steam 客户端后再开始挂卡");
            return;
        }

        sync_farmer_config();
        let farmer = ensure_farmer();
        let start_res = blocking(move || farmer.start())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        farming_busy_sig().set(FarmingBusyState(false));
        match start_res {
            Ok(()) => {
                poll_farming_snapshot();
                notices().notify_ok("原生自动挂卡已启动，将自动检测掉卡并轮换游戏");
            }
            Err(err) => notices().notify_warn(err),
        }
    });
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
        if super::super::state::farming_summary_dialog_sig()
            .get_untracked()
            .0
            .is_none()
        {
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
