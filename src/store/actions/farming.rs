//! Native card-farming store actions (moving Steam running probes off the UI thread).

use nsh_core::prelude::*;

use crate::accounts::is_steam_running as probe_steam_running;
use crate::farming::FarmingStrategy;

use super::super::getters::notices;
use super::super::prefs::persist_prefs;
use super::super::state::{
    FarmingBusyState, FarmingLogsState, FarmingSnapshotState, FarmingStoppingState,
    accel_config_sig, ensure_farmer, farming_busy_sig, farming_logs_sig, farming_settings_sig,
    farming_snapshot_sig, farming_stopping_sig, steam_env_sig, test_mode_sig,
};
use super::{poll_farming_snapshot, poll_steam_running_state};

pub(super) fn sync_farmer_config() {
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
        notices().notify_info(
            "开启加速后打开 Steam 即可自动同步待掉卡列表，或直接点「添加游戏」输入 AppID",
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
