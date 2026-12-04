//! Centralized reactive store for Baozi.
//!
//! All reactive `Signal`s stay strictly private to this module (zero `pub Signal`).
//! Views, dialogs, and shell read state via pure getter functions and trigger
//! mutations via command functions in this module and [`actions`].

mod actions;

pub use actions::{
    add_manual_farming_app, check_for_updates, cleanup_stale_hosts_manual, clear_farming_logs,
    delete_script, install_root_ca, login_new_steam_account, open_cert_directory,
    open_steam_directory, refresh_cert_status, refresh_steam_accounts, remove_manual_farming_app,
    remove_steam_account, reorder_steam_account, restore_hosts_permissions_manual,
    save_account_override, save_script_from_source_with_name,
    scan_farming_badges, set_all_steam_groups_enabled, set_global_script_injection, set_proxy_mode,
    start_accelerator, start_background_pollers, start_farming, stop_accelerator,
    stop_all_services_on_quit, stop_farming, switch_steam_account, switch_steam_account_with_state,
    toggle_accelerator, toggle_farming_blacklist, toggle_script, toggle_steam_group,
    uninstall_root_ca, update_accel_advanced_settings, update_farming_settings,
    update_steam_path_override,
};

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use bento::shell::{CloseBehavior, NoticeCenter, ThemeMode};
use bento::updater::UpdateStatus;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;
use nsh_core::storage::Storage;
use serde::{Deserialize, Serialize};

use crate::accelerator::{
    AcceleratorConfig, AcceleratorEngine, CertStatus, ProxyMode, ProxyStats, SteamGroupId,
};
use crate::accounts::{AccountMetaOverride, SteamAccount, SteamEnvironment};
use crate::farming::{
    CardFarmer, FarmingLogEntry, FarmingSessionSummary, FarmingSettings, FarmingSnapshot,
};
use crate::scripts::{UserScript, built_in_steam_scripts};

const PREFS_STORAGE_KEY: &str = "baozi.prefs.v1";

static HANDLE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Primary sidebar navigation routes (ordered: Accounts -> Accelerator -> Scripts -> Farming -> Settings).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    Accounts,
    Accelerator,
    Scripts,
    Farming,
    Settings,
}

/// Sub-tabs inside the native Steam Card Farming view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FarmingSubTab {
    #[default]
    Queue,
    Logs,
}

/// Target payload for the New/Import/Preview/Edit Userscript modal dialog.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptEditorTarget {
    New,
    Import,
    Preview(Box<UserScript>),
    Edit(Box<UserScript>),
}

/// Persisted user preferences and configurations stored in NSH `Storage`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct BaoziPrefs {
    pub theme_mode: ThemeMode,
    pub close_behavior: CloseBehavior,
    pub accelerator_config: AcceleratorConfig,
    pub scripts: Vec<UserScript>,
    pub steam_path_override: String,
    pub account_overrides: HashMap<String, AccountMetaOverride>,
    pub account_order: Vec<String>,
    pub last_logged_in_steam_id64: Option<String>,
    pub farming_settings: FarmingSettings,
}

impl Default for BaoziPrefs {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            close_behavior: CloseBehavior::Tray,
            accelerator_config: AcceleratorConfig::default_steam_preset(),
            scripts: built_in_steam_scripts(),
            steam_path_override: String::new(),
            account_overrides: HashMap::new(),
            account_order: Vec::new(),
            last_logged_in_steam_id64: None,
            farming_settings: FarmingSettings::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Private surface-global state wrappers (zero `pub Signal` exposure)
// ---------------------------------------------------------------------------

#[derive(Default, Clone, PartialEq)]
struct TestModeState(bool);

#[derive(Default, Clone, PartialEq)]
struct ActiveRouteState(Route);

#[derive(Default, Clone, PartialEq)]
struct FarmingSubTabState(FarmingSubTab);

#[derive(Default, Clone, PartialEq)]
struct ThemeModeState(ThemeMode);

#[derive(Clone, PartialEq)]
struct CloseBehaviorState(CloseBehavior);

impl Default for CloseBehaviorState {
    fn default() -> Self {
        Self(CloseBehavior::Tray)
    }
}

#[derive(Default, Clone, PartialEq)]
struct UpdateStatusState(UpdateStatus);

#[derive(Default, Clone)]
struct EngineHandleState {
    id: u64,
    engine: Option<AcceleratorEngine>,
}

impl PartialEq for EngineHandleState {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

#[derive(Default, Clone)]
struct FarmerHandleState {
    id: u64,
    farmer: Option<CardFarmer>,
}

impl PartialEq for FarmerHandleState {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

#[derive(Default, Clone, PartialEq)]
struct AccelConfigState(AcceleratorConfig);

#[derive(Default, Clone, PartialEq)]
struct ProxyStatsState(ProxyStats);

#[derive(Clone, PartialEq)]
struct CertStatusState(CertStatus);

impl Default for CertStatusState {
    fn default() -> Self {
        Self(CertStatus::Missing)
    }
}

#[derive(Default, Clone, PartialEq)]
struct AccelBusyState(bool);

#[derive(Default, Clone, PartialEq)]
struct ScriptsState(Vec<UserScript>);

#[derive(Default, Clone, PartialEq)]
struct ScriptsQueryState(String);

#[derive(Default, Clone, PartialEq)]
struct SteamPathOverrideState(String);

#[derive(Default, Clone, PartialEq)]
struct SteamEnvState(SteamEnvironment);

#[derive(Default, Clone, PartialEq)]
struct SteamAccountsState(Vec<SteamAccount>);

#[derive(Default, Clone, PartialEq)]
struct AccountAvatarsState(HashMap<String, ImageSrc>);

#[derive(Default, Clone, PartialEq)]
struct AccountOverridesState(HashMap<String, AccountMetaOverride>);

#[derive(Default, Clone, PartialEq)]
struct AccountOrderState(Vec<String>);

#[derive(Default, Clone, PartialEq)]
struct LastLoggedInAccountState(Option<String>);

#[derive(Default, Clone, PartialEq)]
struct AccountsQueryState(String);

#[derive(Default, Clone, PartialEq)]
struct AccountsBusyState(bool);

#[derive(Default, Clone, PartialEq)]
struct FarmingSettingsState(FarmingSettings);

#[derive(Default, Clone, PartialEq)]
struct FarmingSnapshotState(FarmingSnapshot);

#[derive(Default, Clone, PartialEq)]
struct FarmingLogsState(Vec<FarmingLogEntry>);

#[derive(Default, Clone, PartialEq)]
struct FarmingBusyState(bool);

#[derive(Default, Clone, PartialEq)]
struct FarmingStoppingState(bool);

// Dialog target signals
#[derive(Default, Clone, PartialEq)]
struct AboutOpenState(bool);

#[derive(Default, Clone, PartialEq)]
struct ScriptEditorState(Option<ScriptEditorTarget>);

#[derive(Default, Clone, PartialEq)]
struct ConfirmDeleteScriptState(Option<String>);

#[derive(Default, Clone, PartialEq)]
struct AccountEditorState(Option<SteamAccount>);

#[derive(Default, Clone, PartialEq)]
struct ConfirmRemoveAccountState(Option<SteamAccount>);

#[derive(Default, Clone, PartialEq)]
struct FarmingManualAppDialogState(bool);

#[derive(Default, Clone, PartialEq)]
struct FarmingSummaryDialogState(Option<FarmingSessionSummary>);

// Private signal accessors for `store` and child module `store::actions`
fn test_mode_sig() -> Signal<TestModeState> {
    global::<TestModeState>()
}
fn route_sig() -> Signal<ActiveRouteState> {
    global::<ActiveRouteState>()
}
fn farming_sub_tab_sig() -> Signal<FarmingSubTabState> {
    global::<FarmingSubTabState>()
}
fn theme_mode_sig() -> Signal<ThemeModeState> {
    global::<ThemeModeState>()
}
fn close_behavior_sig() -> Signal<CloseBehaviorState> {
    global::<CloseBehaviorState>()
}
fn update_status_sig() -> Signal<UpdateStatusState> {
    global::<UpdateStatusState>()
}
fn engine_sig() -> Signal<EngineHandleState> {
    global::<EngineHandleState>()
}
fn farmer_sig() -> Signal<FarmerHandleState> {
    global::<FarmerHandleState>()
}
fn accel_config_sig() -> Signal<AccelConfigState> {
    global::<AccelConfigState>()
}
fn proxy_stats_sig() -> Signal<ProxyStatsState> {
    global::<ProxyStatsState>()
}
fn cert_status_sig() -> Signal<CertStatusState> {
    global::<CertStatusState>()
}
fn accel_busy_sig() -> Signal<AccelBusyState> {
    global::<AccelBusyState>()
}
fn scripts_sig() -> Signal<ScriptsState> {
    global::<ScriptsState>()
}
fn scripts_query_sig() -> Signal<ScriptsQueryState> {
    global::<ScriptsQueryState>()
}
fn steam_path_override_sig() -> Signal<SteamPathOverrideState> {
    global::<SteamPathOverrideState>()
}
fn steam_env_sig() -> Signal<SteamEnvState> {
    global::<SteamEnvState>()
}
fn steam_accounts_sig() -> Signal<SteamAccountsState> {
    global::<SteamAccountsState>()
}
fn account_avatars_sig() -> Signal<AccountAvatarsState> {
    global::<AccountAvatarsState>()
}
fn account_overrides_sig() -> Signal<AccountOverridesState> {
    global::<AccountOverridesState>()
}
fn account_order_sig() -> Signal<AccountOrderState> {
    global::<AccountOrderState>()
}
fn last_logged_in_account_sig() -> Signal<LastLoggedInAccountState> {
    global::<LastLoggedInAccountState>()
}
fn accounts_query_sig() -> Signal<AccountsQueryState> {
    global::<AccountsQueryState>()
}
fn accounts_busy_sig() -> Signal<AccountsBusyState> {
    global::<AccountsBusyState>()
}
fn farming_settings_sig() -> Signal<FarmingSettingsState> {
    global::<FarmingSettingsState>()
}
fn farming_snapshot_sig() -> Signal<FarmingSnapshotState> {
    global::<FarmingSnapshotState>()
}
fn farming_logs_sig() -> Signal<FarmingLogsState> {
    global::<FarmingLogsState>()
}
fn farming_busy_sig() -> Signal<FarmingBusyState> {
    global::<FarmingBusyState>()
}
fn farming_stopping_sig() -> Signal<FarmingStoppingState> {
    global::<FarmingStoppingState>()
}
fn about_open_sig() -> Signal<AboutOpenState> {
    global::<AboutOpenState>()
}
fn script_editor_sig() -> Signal<ScriptEditorState> {
    global::<ScriptEditorState>()
}
fn confirm_delete_script_sig() -> Signal<ConfirmDeleteScriptState> {
    global::<ConfirmDeleteScriptState>()
}
fn account_editor_sig() -> Signal<AccountEditorState> {
    global::<AccountEditorState>()
}
fn confirm_remove_account_sig() -> Signal<ConfirmRemoveAccountState> {
    global::<ConfirmRemoveAccountState>()
}
fn farming_manual_app_dialog_sig() -> Signal<FarmingManualAppDialogState> {
    global::<FarmingManualAppDialogState>()
}
fn farming_summary_dialog_sig() -> Signal<FarmingSummaryDialogState> {
    global::<FarmingSummaryDialogState>()
}

fn ensure_engine() -> AcceleratorEngine {
    let sig = engine_sig();
    if let Some(existing) = sig.with_untracked(|s| s.engine.clone()) {
        return existing;
    }
    let engine = AcceleratorEngine::new();
    let id = HANDLE_SEQ.fetch_add(1, Ordering::Relaxed);
    sig.set(EngineHandleState {
        id,
        engine: Some(engine.clone()),
    });
    engine
}

fn ensure_farmer() -> CardFarmer {
    let sig = farmer_sig();
    if let Some(existing) = sig.with_untracked(|s| s.farmer.clone()) {
        return existing;
    }
    let farmer = CardFarmer::new();
    let id = HANDLE_SEQ.fetch_add(1, Ordering::Relaxed);
    sig.set(FarmerHandleState {
        id,
        farmer: Some(farmer.clone()),
    });
    farmer
}

/// Keeps built-in Steam acceleration rules synced to the current default preset while preserving
/// each Steam group's enabled/disabled toggle chosen by the user.
fn migrate_builtin_accel_rules(cfg: &mut AcceleratorConfig) {
    let mut defaults = AcceleratorConfig::default_steam_preset();
    for rule in &mut defaults.rules {
        if let Some(saved) = cfg.rules.iter().find(|r| r.group == rule.group) {
            rule.enabled = saved.enabled;
        }
    }
    cfg.rules = defaults.rules;
}

/// Ensures built-in scripts stay synced to Baozi's canonical read-only presets while
/// preserving each built-in script's user `enabled` toggle and all custom scripts.
fn merge_scripts_with_builtins(saved: Vec<UserScript>) -> Vec<UserScript> {
    let builtins = built_in_steam_scripts();
    if saved.is_empty() {
        return builtins;
    }
    let mut out = Vec::new();
    for mut preset in builtins {
        if let Some(existing) = saved.iter().find(|s| s.id == preset.id) {
            preset.enabled = existing.enabled;
        }
        preset.built_in = true;
        out.push(preset);
    }
    for script in saved {
        if !script.built_in && !out.iter().any(|s| s.id == script.id) {
            out.push(script);
        }
    }
    out
}

/// Persists current preferences and configs into NSH `Storage`.
fn persist_prefs() {
    if test_mode_sig().get_untracked().0 {
        return;
    }
    let prefs = BaoziPrefs {
        theme_mode: theme_mode_sig().get_untracked().0,
        close_behavior: close_behavior_sig().get_untracked().0,
        accelerator_config: accel_config_sig().get_untracked().0,
        scripts: scripts_sig().get_untracked().0,
        steam_path_override: steam_path_override_sig().get_untracked().0,
        account_overrides: account_overrides_sig().get_untracked().0,
        account_order: account_order_sig().get_untracked().0,
        last_logged_in_steam_id64: last_logged_in_account_sig().get_untracked().0,
        farming_settings: farming_settings_sig().get_untracked().0,
    };
    if let Ok(json) = serde_json::to_string(&prefs) {
        let _ = Storage::set_item(PREFS_STORAGE_KEY, json);
    }
}

/// Initializes Baozi's reactive store. When `test_mode` is true, skips OS registry,
/// Hosts cleanup, certutil, Steam disk probes, and background auto-starts.
pub fn load(test_mode: bool) {
    test_mode_sig().set(TestModeState(test_mode));
    let _ = ensure_engine();
    let farmer = ensure_farmer();

    let prefs = if test_mode {
        BaoziPrefs::default()
    } else {
        Storage::get_item(PREFS_STORAGE_KEY)
            .and_then(|raw| serde_json::from_str::<BaoziPrefs>(&raw).ok())
            .unwrap_or_default()
    };

    let merged_scripts = merge_scripts_with_builtins(prefs.scripts);

    let mut accel_cfg = prefs.accelerator_config.clone();
    migrate_builtin_accel_rules(&mut accel_cfg);

    theme_mode_sig().set(ThemeModeState(prefs.theme_mode));
    prefs.theme_mode.apply();
    close_behavior_sig().set(CloseBehaviorState(prefs.close_behavior));
    accel_config_sig().set(AccelConfigState(accel_cfg.clone()));
    scripts_sig().set(ScriptsState(merged_scripts));
    steam_path_override_sig().set(SteamPathOverrideState(prefs.steam_path_override));
    account_overrides_sig().set(AccountOverridesState(prefs.account_overrides));
    account_order_sig().set(AccountOrderState(prefs.account_order));
    last_logged_in_account_sig().set(LastLoggedInAccountState(prefs.last_logged_in_steam_id64));
    farming_settings_sig().set(FarmingSettingsState(prefs.farming_settings.clone()));
    farmer.sync_config(
        prefs.farming_settings.clone(),
        None,
        accel_cfg.doh_url.clone(),
    );
    farming_snapshot_sig().set(FarmingSnapshotState(farmer.snapshot()));

    if test_mode {
        bento::shell::init_autostart_for_test(false);
        return;
    }

    bento::shell::init_autostart("com.xcmm.baozi", Some("Baozi"));

    // Clean up any stale Baozi Hosts block left from a previous crash.
    match crate::accelerator::cleanup_stale_hosts_on_startup() {
        Ok(true) => {
            notices().notify_warn("检测到上次异常退出残留的 Hosts 规则，已自动清理恢复");
        }
        Ok(false) => {}
        Err(err) => {
            log::warn!("failed to clean stale hosts on startup: {err}");
        }
    }

    refresh_cert_status();
    refresh_steam_accounts();

    if prefs.accelerator_config.auto_start_on_launch {
        start_accelerator();
    }
    if prefs.farming_settings.auto_start_on_launch {
        start_farming();
    }
}

// ---------------------------------------------------------------------------
// Public reactive getters & simple UI state setters
// ---------------------------------------------------------------------------

pub fn notices() -> NoticeCenter {
    NoticeCenter::global()
}

pub fn active_route() -> Route {
    route_sig().get().0
}

pub fn set_route(route: Route) {
    route_sig().set(ActiveRouteState(route));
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
    update_status_sig().get().0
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
    proxy_stats_sig().with(|s| s.0.running)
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
    accel_config_sig().with(|c| {
        c.0.rules
            .iter()
            .any(|r| r.group == group && r.enabled)
    })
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

// --- Modal Dialog Getters & Setters ---

pub fn about_open() -> bool {
    about_open_sig().get().0
}

pub fn set_about_open(open: bool) {
    about_open_sig().set(AboutOpenState(open));
}

pub fn script_editor_target() -> Option<ScriptEditorTarget> {
    script_editor_sig().get().0
}

pub fn open_new_script_dialog() {
    script_editor_sig().set(ScriptEditorState(Some(ScriptEditorTarget::New)));
}

pub fn open_import_script_dialog() {
    script_editor_sig().set(ScriptEditorState(Some(ScriptEditorTarget::Import)));
}

pub fn open_preview_script_dialog(script: UserScript) {
    script_editor_sig().set(ScriptEditorState(Some(ScriptEditorTarget::Preview(Box::new(
        script,
    )))));
}

pub fn open_edit_script_dialog(script: UserScript) {
    if script.built_in {
        open_preview_script_dialog(script);
        return;
    }
    script_editor_sig().set(ScriptEditorState(Some(ScriptEditorTarget::Edit(Box::new(
        script,
    )))));
}

pub fn close_script_editor() {
    script_editor_sig().set(ScriptEditorState(None));
}

pub fn confirm_delete_script_target() -> Option<String> {
    confirm_delete_script_sig().get().0
}

pub fn request_delete_script(id: String) {
    confirm_delete_script_sig().set(ConfirmDeleteScriptState(Some(id)));
}

pub fn close_delete_script_confirm() {
    confirm_delete_script_sig().set(ConfirmDeleteScriptState(None));
}

pub fn account_editor_target() -> Option<SteamAccount> {
    account_editor_sig().get().0
}

pub fn open_account_editor(account: SteamAccount) {
    account_editor_sig().set(AccountEditorState(Some(account)));
}

pub fn close_account_editor() {
    account_editor_sig().set(AccountEditorState(None));
}

pub fn confirm_remove_account_target() -> Option<SteamAccount> {
    confirm_remove_account_sig().get().0
}

pub fn confirm_remove_account_target_untracked() -> Option<SteamAccount> {
    confirm_remove_account_sig().get_untracked().0
}

pub fn request_remove_account(account: SteamAccount) {
    confirm_remove_account_sig().set(ConfirmRemoveAccountState(Some(account)));
}

pub fn close_remove_account_confirm() {
    confirm_remove_account_sig().set(ConfirmRemoveAccountState(None));
}

pub fn farming_manual_app_dialog_open() -> bool {
    farming_manual_app_dialog_sig().get().0
}

pub fn set_farming_manual_app_dialog_open(open: bool) {
    farming_manual_app_dialog_sig().set(FarmingManualAppDialogState(open));
}

pub fn farming_summary_target() -> Option<FarmingSessionSummary> {
    farming_summary_dialog_sig().get().0
}

pub fn close_farming_summary_dialog() {
    farming_summary_dialog_sig().set(FarmingSummaryDialogState(None));
}

/// Seeds a completed farming summary directly in test mode for headless UI verification.
#[doc(hidden)]
pub fn seed_farming_summary_for_test(summary: FarmingSessionSummary) {
    if summary.cards_dropped > 0 {
        farming_summary_dialog_sig().set(FarmingSummaryDialogState(Some(summary)));
    }
}

/// Seeds a live farming snapshot directly in test mode for headless UI verification.
#[doc(hidden)]
pub fn seed_farming_snapshot_for_test(snapshot: crate::farming::FarmingSnapshot) {
    farming_snapshot_sig().set(FarmingSnapshotState(snapshot));
}

pub fn any_dialog_open() -> bool {
    about_open()
        || script_editor_target().is_some()
        || confirm_delete_script_target().is_some()
        || account_editor_target().is_some()
        || confirm_remove_account_target().is_some()
        || farming_manual_app_dialog_open()
        || farming_summary_target().is_some()
}

/// Closes whichever modal dialog is currently topmost (wired to Escape shortcut).
pub fn dismiss_top_dialog() -> bool {
    if farming_summary_dialog_sig().get_untracked().0.is_some() {
        close_farming_summary_dialog();
        return true;
    }
    if farming_manual_app_dialog_sig().get_untracked().0 {
        set_farming_manual_app_dialog_open(false);
        return true;
    }
    if confirm_remove_account_sig().get_untracked().0.is_some() {
        close_remove_account_confirm();
        return true;
    }
    if account_editor_sig().get_untracked().0.is_some() {
        close_account_editor();
        return true;
    }
    if confirm_delete_script_sig().get_untracked().0.is_some() {
        close_delete_script_confirm();
        return true;
    }
    if script_editor_sig().get_untracked().0.is_some() {
        close_script_editor();
        return true;
    }
    if about_open_sig().get_untracked().0 {
        set_about_open(false);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_scripts_keeps_builtin_readonly_and_preserves_toggles_and_custom_scripts() {
        let mut edited = built_in_steam_scripts();
        edited[0].enabled = false;
        edited[0].source.push_str("\n// user-edited-line");

        // Retired legacy built-in script must be cleaned up automatically
        let retired_builtin = crate::scripts::parse_userscript(
            "// ==UserScript==\n// @name Legacy Builtin\n// @match *://store.steampowered.com/*\n// ==/UserScript==\nconsole.log(0);",
            Some("builtin-steamdb-links".to_owned()),
            true,
        )
        .expect("parse retired builtin");
        edited.push(retired_builtin);

        let custom = crate::scripts::parse_userscript(
            "// ==UserScript==\n// @name Custom Test\n// @match *://steamcommunity.com/*\n// ==/UserScript==\nconsole.log(1);",
            Some("custom-test-1".to_owned()),
            false,
        )
        .expect("parse custom");
        edited.push(custom);

        let merged = merge_scripts_with_builtins(edited);
        assert_eq!(merged.len(), 4);
        assert!(!merged[0].enabled);
        assert!(merged[0].built_in);
        assert!(
            !merged[0].source.contains("// user-edited-line"),
            "built-in script source must stay read-only and synced to canonical preset"
        );
        assert!(!merged.iter().any(|s| s.id == "builtin-steamdb-links"));
        assert!(merged.iter().any(|s| s.id == "custom-test-1" && !s.built_in));
    }

    #[test]
    fn merge_scripts_auto_upgrades_outdated_builtin_versions_preserving_toggle() {
        let mut outdated = built_in_steam_scripts();
        let queue = outdated
            .iter_mut()
            .find(|s| s.id == "builtin-auto-discovery-queue")
            .expect("queue preset");
        queue.version = "0.2".to_string();
        queue.enabled = false;
        queue.source = "// legacy-v0.2-code".to_string();

        let merged = merge_scripts_with_builtins(outdated);
        let upgraded = merged
            .iter()
            .find(|s| s.id == "builtin-auto-discovery-queue")
            .expect("upgraded queue preset");
        assert_eq!(upgraded.version, "1.0.0");
        assert!(!upgraded.enabled, "user disabled toggle must be preserved across upgrades");
        assert!(!upgraded.source.contains("legacy-v0.2-code"));
        assert!(upgraded.source.contains("Promise.all"));
    }

    #[test]
    fn migrate_builtin_accel_rules_adds_akamai_fronting_preserving_toggles() {
        let mut cfg = AcceleratorConfig::default_steam_preset();
        cfg.rules[0].enabled = false;
        cfg.rules[0].forward_domain = None;
        cfg.rules[0].sni_override = Some(String::new());
        cfg.rules[1].forward_domain = None;
        cfg.rules[1].sni_override = None;

        migrate_builtin_accel_rules(&mut cfg);

        assert!(!cfg.rules[0].enabled);
        assert_eq!(
            cfg.rules[0].forward_domain.as_deref(),
            Some(crate::accelerator::config::DEFAULT_STEAM_FRONT_DOMAIN)
        );
        assert_eq!(
            cfg.rules[1].forward_domain.as_deref(),
            Some(crate::accelerator::config::DEFAULT_STEAM_FRONT_DOMAIN)
        );
    }
}
