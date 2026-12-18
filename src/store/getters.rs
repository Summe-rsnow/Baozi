//! Pure reactive getters and simple UI state setters for Baozi's store.

use bento::shell::{CloseBehavior, NoticeCenter, ThemeMode};
use bento::updater::UpdateStatus;
use nsh_core::element::ImageSrc;

use crate::accelerator::{AcceleratorConfig, CertStatus, ProxyMode, ProxyStats, SteamGroupId};
use crate::accounts::SteamAccount;
use crate::farming::{FarmingLogEntry, FarmingSettings, FarmingSnapshot};
use crate::scripts::UserScript;

use super::prefs::persist_prefs;
use super::state::{
    AccountOrderState, AccountsQueryState, ActiveRouteState, CloseBehaviorState, ExtensionsTab,
    ExtensionsTabState, FarmingSubTab, FarmingSubTabState, LastLoggedInAccountState, Route,
    ScriptsQueryState, SteamAccountsState, ThemeModeState, accel_busy_sig, accel_config_sig,
    accel_running_sig, account_avatars_sig, account_order_sig, accounts_busy_sig,
    accounts_query_sig, cert_status_sig, close_behavior_sig, farming_busy_sig, farming_logs_sig,
    farming_settings_sig, farming_snapshot_sig, farming_stopping_sig, farming_sub_tab_sig,
    last_logged_in_account_sig, proxy_stats_sig, route_history_sig, route_sig, scripts_query_sig,
    scripts_sig, steam_accounts_sig, steam_env_sig, steam_path_override_sig, theme_mode_sig,
    update_status_sig,
};

pub fn notices() -> NoticeCenter {
    NoticeCenter::global()
}

pub fn active_route() -> Route {
    route_sig().get().0
}

pub fn active_route_untracked() -> Route {
    route_sig().get_untracked().0
}

pub fn set_route(route: Route) {
    let current = route_sig().get_untracked().0;
    if current != route {
        route_history_sig().update(|h| {
            h.0.push(current);
            if h.0.len() > 32 {
                h.0.remove(0);
            }
        });
        route_sig().set(ActiveRouteState(route));
    }
}

pub fn navigate_back() -> bool {
    let mut popped = None;
    route_history_sig().update(|h| {
        popped = h.0.pop();
    });
    if let Some(prev) = popped {
        route_sig().set(ActiveRouteState(prev));
        return true;
    }
    if active_route_untracked() == Route::Extensions
        && extensions_tab_untracked() == ExtensionsTab::Farming
        && farming_sub_tab_sig().get_untracked().0 == FarmingSubTab::Logs
    {
        set_farming_sub_tab(FarmingSubTab::Queue);
        return true;
    }
    false
}

pub fn extensions_tab() -> ExtensionsTab {
    super::state::extensions_tab_sig().get().0
}

pub fn extensions_tab_untracked() -> ExtensionsTab {
    super::state::extensions_tab_sig().get_untracked().0
}

pub fn set_extensions_tab(tab: ExtensionsTab) {
    super::state::extensions_tab_sig().set(ExtensionsTabState(tab));
}

pub fn farming_sub_tab() -> FarmingSubTab {
    farming_sub_tab_sig().get().0
}

pub fn set_farming_sub_tab(tab: FarmingSubTab) {
    farming_sub_tab_sig().set(FarmingSubTabState(tab));
}

pub fn theme_mode() -> ThemeMode {
    theme_mode_sig().get().0
}

pub fn set_theme_mode(mode: ThemeMode) {
    theme_mode_sig().set(ThemeModeState(mode));
    mode.apply();
    persist_prefs();
}

pub fn close_behavior() -> CloseBehavior {
    close_behavior_sig().get().0
}

pub fn close_behavior_untracked() -> CloseBehavior {
    close_behavior_sig().get_untracked().0
}

pub fn set_close_behavior(behavior: CloseBehavior) {
    close_behavior_sig().set(CloseBehaviorState(behavior));
    persist_prefs();
}

pub fn update_status() -> UpdateStatus {
    update_status_sig().get()
}

// --- Accelerator Getters ---

pub fn accel_config() -> AcceleratorConfig {
    accel_config_sig().get().0
}

pub fn proxy_mode() -> ProxyMode {
    accel_config_sig().with(|c| c.0.mode)
}

pub fn proxy_stats() -> ProxyStats {
    proxy_stats_sig().get().0
}

pub fn is_accel_running() -> bool {
    accel_running_sig().get().0
}

pub fn is_accel_busy() -> bool {
    accel_busy_sig().get().0
}

pub fn cert_status() -> CertStatus {
    cert_status_sig().get().0
}

pub fn enabled_rule_groups_count() -> usize {
    accel_config_sig().with(|c| {
        SteamGroupId::all()
            .iter()
            .filter(|&&g| c.0.rules.iter().any(|r| r.group == g && r.enabled))
            .count()
    })
}

pub fn is_steam_group_enabled(group: SteamGroupId) -> bool {
    accel_config_sig().with(|c| c.0.rules.iter().any(|r| r.group == group && r.enabled))
}

pub fn are_all_steam_groups_enabled() -> bool {
    enabled_rule_groups_count() == SteamGroupId::all().len()
}

pub fn are_some_steam_groups_enabled() -> bool {
    let count = enabled_rule_groups_count();
    count > 0 && count < SteamGroupId::all().len()
}

// --- Scripts Getters ---

pub fn global_script_injection_enabled() -> bool {
    accel_config_sig().with(|c| c.0.enable_script_injection)
}

pub fn scripts_list() -> Vec<UserScript> {
    scripts_sig().get().0
}

pub fn enabled_scripts_count() -> usize {
    scripts_sig().with(|s| s.0.iter().filter(|item| item.enabled).count())
}

pub fn scripts_query() -> String {
    scripts_query_sig().get().0
}

pub fn set_scripts_query(query: &str) {
    scripts_query_sig().set(ScriptsQueryState(query.to_owned()));
}

pub fn filtered_scripts() -> Vec<UserScript> {
    let q = scripts_query().trim().to_ascii_lowercase();
    scripts_sig().with(|s| {
        if q.is_empty() {
            return s.0.clone();
        }
        s.0.iter()
            .filter(|item| {
                item.name.to_ascii_lowercase().contains(&q)
                    || item.description.to_ascii_lowercase().contains(&q)
                    || item.author.to_ascii_lowercase().contains(&q)
                    || item
                        .matches
                        .iter()
                        .any(|m| m.to_ascii_lowercase().contains(&q))
            })
            .cloned()
            .collect()
    })
}

// --- Steam Accounts Getters ---

pub fn steam_path_override() -> String {
    steam_path_override_sig().get().0
}

pub fn is_steam_running() -> bool {
    steam_env_sig().with(|e| e.0.steam_running)
}

pub fn steam_accounts_count() -> usize {
    steam_accounts_sig().with(|a| a.0.len())
}

pub fn account_avatar_src(steam_id64: &str) -> Option<ImageSrc> {
    account_avatars_sig().with(|m| m.0.get(steam_id64).cloned())
}

pub fn accounts_query() -> String {
    accounts_query_sig().get().0
}

pub fn set_accounts_query(query: &str) {
    accounts_query_sig().set(AccountsQueryState(query.to_owned()));
}

pub fn is_accounts_busy() -> bool {
    accounts_busy_sig().get().0
}

pub fn filtered_steam_accounts() -> Vec<SteamAccount> {
    let q = accounts_query().trim().to_ascii_lowercase();
    steam_accounts_sig().with(|a| {
        if q.is_empty() {
            return a.0.clone();
        }
        a.0.iter()
            .filter(|acc| {
                acc.persona_name.to_ascii_lowercase().contains(&q)
                    || acc.account_name.to_ascii_lowercase().contains(&q)
                    || acc.steam_id64.contains(&q)
                    || acc.remark.to_ascii_lowercase().contains(&q)
            })
            .cloned()
            .collect()
    })
}

/// Returns the SteamID64 of the last logged-in account, preferring Baozi's recorded switch
/// history when present in the current account list and falling back to Steam's `MostRecent`.
pub fn last_logged_in_steam_id64() -> Option<String> {
    let recorded = last_logged_in_account_sig().get().0;
    steam_accounts_sig().with(|a| {
        if let Some(ref id) = recorded
            && a.0.iter().any(|acc| acc.steam_id64 == *id)
        {
            return Some(id.clone());
        }
        a.0.iter()
            .find(|acc| acc.most_recent)
            .map(|acc| acc.steam_id64.clone())
    })
}

/// Returns `true` when `steam_id64` is the last logged-in Steam account.
pub fn is_last_logged_in_account(steam_id64: &str) -> bool {
    last_logged_in_steam_id64().as_deref() == Some(steam_id64)
}

/// Seeds Steam accounts directly in test mode for headless UI verification.
#[doc(hidden)]
pub fn seed_steam_accounts_for_test(accounts: Vec<SteamAccount>, last_logged_in: Option<String>) {
    let order = accounts.iter().map(|a| a.steam_id64.clone()).collect();
    account_order_sig().set(AccountOrderState(order));
    last_logged_in_account_sig().set(LastLoggedInAccountState(last_logged_in));
    steam_accounts_sig().set(SteamAccountsState(accounts));
}

// --- Native Card Farming Getters ---

pub fn farming_settings() -> FarmingSettings {
    farming_settings_sig().get().0
}

pub fn farming_snapshot() -> FarmingSnapshot {
    farming_snapshot_sig().get().0
}

pub fn is_farming_running() -> bool {
    farming_snapshot_sig().with(|s| s.0.running)
}

pub fn is_farming_busy() -> bool {
    farming_busy_sig().get().0
}

pub fn is_farming_stopping() -> bool {
    farming_stopping_sig().get().0
}

pub fn farming_log_count() -> usize {
    farming_logs_sig().with(|l| l.0.len())
}

pub fn farming_log_ids() -> Vec<u64> {
    farming_logs_sig().with(|l| l.0.iter().map(|line| line.id).collect())
}

pub fn farming_log_at(index: usize) -> Option<FarmingLogEntry> {
    farming_logs_sig().with(|l| l.0.get(index).cloned())
}
