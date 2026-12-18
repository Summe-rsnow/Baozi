//! Async and synchronous command actions mutating Baozi's reactive store and
//! coordinating with `accelerator`, `scripts`, `accounts`, and `farming` backends.

mod accel;
mod accounts;
mod farming;
mod scripts;

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use nsh_core::prelude::*;

use crate::accounts::is_steam_running as probe_steam_running;

use super::getters::{active_route_untracked, notices};
use super::prefs::persist_prefs;
use super::state::{
    AccelRunningState, FarmingLogsState, FarmingSnapshotState, FarmingSummaryDialogState,
    ProxyStatsState, Route, accel_running_sig, ensure_engine, ensure_farmer, farming_logs_sig,
    farming_settings_sig, farming_snapshot_sig, farming_summary_dialog_sig, proxy_stats_sig,
    steam_env_sig, test_mode_sig, update_status_sig,
};

pub use accel::{
    cleanup_stale_hosts_manual, install_root_ca, open_cert_directory, refresh_cert_status,
    restore_hosts_permissions_manual, set_all_steam_groups_enabled, set_proxy_mode,
    start_accelerator, stop_accelerator, toggle_accelerator, toggle_steam_group, uninstall_root_ca,
    update_accel_advanced_settings,
};
pub use accounts::{
    login_new_steam_account, open_steam_directory, refresh_steam_accounts, remove_steam_account,
    reorder_steam_account, save_account_override, switch_steam_account,
    switch_steam_account_with_state, update_steam_path_override,
};
pub use farming::{
    add_manual_farming_app, clear_farming_logs, remove_manual_farming_app, scan_farming_badges,
    start_farming, stop_farming, toggle_farming_blacklist, update_farming_settings,
};
pub use scripts::{
    delete_script, save_script_from_source_with_name, set_global_script_injection, toggle_script,
};

static POLL_TICK: AtomicU64 = AtomicU64::new(0);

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

pub(super) fn poll_steam_running_state() {
    spawn(async move {
        if let Ok(running) = blocking(probe_steam_running).await
            && steam_env_sig().with_untracked(|e| e.0.steam_running != running)
        {
            steam_env_sig().update(|e| e.0.steam_running = running);
        }
    });
}

pub(super) fn poll_proxy_snapshot() {
    let engine = ensure_engine();
    let stats = engine.stats();
    if accel_running_sig().get_untracked().0 != stats.running {
        accel_running_sig().set(AccelRunningState(stats.running));
    }
    if proxy_stats_sig().with_untracked(|cur| cur.0 != stats) {
        proxy_stats_sig().set(ProxyStatsState(stats));
    }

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
            farming::sync_farmer_config();
            persist_prefs();
            scan_farming_badges();
        }
    }
}

pub(super) fn poll_farming_snapshot() {
    let farmer = ensure_farmer();
    let snap = farmer.snapshot();
    if farming_snapshot_sig().with_untracked(|cur| cur.0 != snap) {
        farming_snapshot_sig().set(FarmingSnapshotState(snap));
    }
    let logs = farmer.recent_logs();
    if farming_logs_sig().with_untracked(|cur| cur.0 != logs) {
        farming_logs_sig().set(FarmingLogsState(logs));
    }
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

/// Triggers an asynchronous GitHub Releases check using Bento's shared updater controller.
pub fn check_for_updates() {
    bento::updater::trigger_update_check(update_status_sig(), crate::APP_META, None);
}

/// Refreshes the active route's data (`app.refresh` desktop shortcut).
pub fn refresh_current_view() {
    let test_mode = test_mode_sig().get_untracked().0;
    match active_route_untracked() {
        Route::Accounts => {
            if test_mode {
                notices().notify_info("已刷新账号列表");
            } else {
                refresh_steam_accounts();
                notices().notify_info("正在刷新本地 Steam 账号…");
            }
        }
        Route::Accelerator => {
            if test_mode {
                notices().notify_info("已刷新网络加速状态");
            } else {
                refresh_cert_status();
                poll_proxy_snapshot();
                notices().notify_info("已刷新网络加速与证书状态");
            }
        }
        Route::Extensions => match super::getters::extensions_tab_untracked() {
            super::state::ExtensionsTab::Scripts => {
                notices().notify_info("已刷新脚本列表");
            }
            super::state::ExtensionsTab::Farming => {
                if test_mode {
                    poll_farming_snapshot();
                    notices().notify_info("已刷新挂卡队列");
                } else {
                    scan_farming_badges();
                }
            }
        },
        Route::Settings => {
            if !test_mode {
                refresh_cert_status();
            }
            notices().notify_info("已刷新设置状态");
        }
    }
}
