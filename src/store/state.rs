//! Private surface-global reactive state wrappers for Baozi's store (zero `pub Signal`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use bento::shell::{CloseBehavior, ThemeMode};
use bento::updater::UpdateStatus;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use crate::accelerator::{AcceleratorConfig, AcceleratorEngine, CertStatus, ProxyStats};
use crate::accounts::{AccountMetaOverride, SteamAccount, SteamEnvironment};
use crate::farming::{
    CardFarmer, FarmingLogEntry, FarmingSessionSummary, FarmingSettings, FarmingSnapshot,
};
use crate::scripts::UserScript;

static HANDLE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Primary sidebar navigation routes (ordered: Accounts -> Extensions -> Settings).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    Accounts,
    Extensions,
    Settings,
}

/// Top-level sub-tabs inside the unified Extensions route (`ISSUE-005`: Scripts & Farming).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExtensionsTab {
    #[default]
    Scripts,
    Farming,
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

#[derive(Default, Clone, PartialEq)]
pub(super) struct TestModeState(pub bool);

#[derive(Default, Clone, PartialEq)]
pub(super) struct PrefsCorruptState(pub bool);

#[derive(Default, Clone, PartialEq)]
pub(super) struct ActiveRouteState(pub Route);

#[derive(Default, Clone, PartialEq)]
pub(super) struct RouteHistoryState(pub Vec<Route>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct ExtensionsTabState(pub ExtensionsTab);

#[derive(Default, Clone, PartialEq)]
pub(super) struct FarmingSubTabState(pub FarmingSubTab);

#[derive(Default, Clone, PartialEq)]
pub(super) struct ThemeModeState(pub ThemeMode);

#[derive(Clone, PartialEq)]
pub(super) struct CloseBehaviorState(pub CloseBehavior);

impl Default for CloseBehaviorState {
    fn default() -> Self {
        Self(CloseBehavior::Tray)
    }
}

#[derive(Default, Clone)]
pub(super) struct EngineHandleState {
    pub id: u64,
    pub engine: Option<AcceleratorEngine>,
}

impl PartialEq for EngineHandleState {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

#[derive(Default, Clone)]
pub(super) struct FarmerHandleState {
    pub id: u64,
    pub farmer: Option<CardFarmer>,
}

impl PartialEq for FarmerHandleState {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

#[derive(Default, Clone, PartialEq)]
pub(super) struct AccelConfigState(pub AcceleratorConfig);

#[derive(Default, Clone, PartialEq)]
pub(super) struct AccelRunningState(pub bool);

#[derive(Default, Clone, PartialEq)]
pub(super) struct ProxyStatsState(pub ProxyStats);

#[derive(Clone, PartialEq)]
pub(super) struct CertStatusState(pub CertStatus);

impl Default for CertStatusState {
    fn default() -> Self {
        Self(CertStatus::Missing)
    }
}

#[derive(Default, Clone, PartialEq)]
pub(super) struct AccelBusyState(pub bool);

#[derive(Default, Clone, PartialEq)]
pub(super) struct ScriptsState(pub Vec<UserScript>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct ScriptsQueryState(pub String);

#[derive(Default, Clone, PartialEq)]
pub(super) struct SteamPathOverrideState(pub String);

#[derive(Default, Clone, PartialEq)]
pub(super) struct SteamEnvState(pub SteamEnvironment);

#[derive(Default, Clone, PartialEq)]
pub(super) struct SteamAccountsState(pub Vec<SteamAccount>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct AccountAvatarsState(pub HashMap<String, ImageSrc>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct AccountOverridesState(pub HashMap<String, AccountMetaOverride>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct AccountOrderState(pub Vec<String>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct LastLoggedInAccountState(pub Option<String>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct AccountsQueryState(pub String);

#[derive(Default, Clone, PartialEq)]
pub(super) struct AccountsBusyState(pub bool);

#[derive(Default, Clone, PartialEq)]
pub(super) struct FarmingSettingsState(pub FarmingSettings);

#[derive(Default, Clone, PartialEq)]
pub(super) struct FarmingSnapshotState(pub FarmingSnapshot);

#[derive(Default, Clone, PartialEq)]
pub(super) struct FarmingLogsState(pub Vec<FarmingLogEntry>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct FarmingBusyState(pub bool);

#[derive(Default, Clone, PartialEq)]
pub(super) struct FarmingStoppingState(pub bool);

#[derive(Default, Clone, PartialEq)]
pub(super) struct AboutOpenState(pub bool);

#[derive(Default, Clone, PartialEq)]
pub(super) struct ScriptEditorState(pub Option<ScriptEditorTarget>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct ConfirmDeleteScriptState(pub Option<String>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct AccountEditorState(pub Option<SteamAccount>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct ConfirmRemoveAccountState(pub Option<SteamAccount>);

#[derive(Default, Clone, PartialEq)]
pub(super) struct FarmingManualAppDialogState(pub bool);

#[derive(Default, Clone, PartialEq)]
pub(super) struct FarmingSessionDialogState(pub bool);

#[derive(Default, Clone, PartialEq)]
pub(super) struct FarmingSummaryDialogState(pub Option<FarmingSessionSummary>);

pub(super) fn test_mode_sig() -> Signal<TestModeState> {
    global::<TestModeState>()
}
pub(super) fn prefs_corrupt_sig() -> Signal<PrefsCorruptState> {
    global::<PrefsCorruptState>()
}
pub(super) fn route_sig() -> Signal<ActiveRouteState> {
    global::<ActiveRouteState>()
}
pub(super) fn route_history_sig() -> Signal<RouteHistoryState> {
    global::<RouteHistoryState>()
}
pub(super) fn extensions_tab_sig() -> Signal<ExtensionsTabState> {
    global::<ExtensionsTabState>()
}

pub(super) fn farming_sub_tab_sig() -> Signal<FarmingSubTabState> {
    global::<FarmingSubTabState>()
}
pub(super) fn theme_mode_sig() -> Signal<ThemeModeState> {
    global::<ThemeModeState>()
}
pub(super) fn close_behavior_sig() -> Signal<CloseBehaviorState> {
    global::<CloseBehaviorState>()
}
pub(super) fn update_status_sig() -> Signal<UpdateStatus> {
    global::<UpdateStatus>()
}
pub(super) fn engine_sig() -> Signal<EngineHandleState> {
    global::<EngineHandleState>()
}
pub(super) fn farmer_sig() -> Signal<FarmerHandleState> {
    global::<FarmerHandleState>()
}
pub(super) fn accel_config_sig() -> Signal<AccelConfigState> {
    global::<AccelConfigState>()
}
pub(super) fn accel_running_sig() -> Signal<AccelRunningState> {
    global::<AccelRunningState>()
}
pub(super) fn proxy_stats_sig() -> Signal<ProxyStatsState> {
    global::<ProxyStatsState>()
}
pub(super) fn cert_status_sig() -> Signal<CertStatusState> {
    global::<CertStatusState>()
}
pub(super) fn accel_busy_sig() -> Signal<AccelBusyState> {
    global::<AccelBusyState>()
}
pub(super) fn scripts_sig() -> Signal<ScriptsState> {
    global::<ScriptsState>()
}
pub(super) fn scripts_query_sig() -> Signal<ScriptsQueryState> {
    global::<ScriptsQueryState>()
}
pub(super) fn steam_path_override_sig() -> Signal<SteamPathOverrideState> {
    global::<SteamPathOverrideState>()
}
pub(super) fn steam_env_sig() -> Signal<SteamEnvState> {
    global::<SteamEnvState>()
}
pub(super) fn steam_accounts_sig() -> Signal<SteamAccountsState> {
    global::<SteamAccountsState>()
}
pub(super) fn account_avatars_sig() -> Signal<AccountAvatarsState> {
    global::<AccountAvatarsState>()
}
pub(super) fn account_overrides_sig() -> Signal<AccountOverridesState> {
    global::<AccountOverridesState>()
}
pub(super) fn account_order_sig() -> Signal<AccountOrderState> {
    global::<AccountOrderState>()
}
pub(super) fn last_logged_in_account_sig() -> Signal<LastLoggedInAccountState> {
    global::<LastLoggedInAccountState>()
}
pub(super) fn accounts_query_sig() -> Signal<AccountsQueryState> {
    global::<AccountsQueryState>()
}
pub(super) fn accounts_busy_sig() -> Signal<AccountsBusyState> {
    global::<AccountsBusyState>()
}
pub(super) fn farming_settings_sig() -> Signal<FarmingSettingsState> {
    global::<FarmingSettingsState>()
}
pub(super) fn farming_snapshot_sig() -> Signal<FarmingSnapshotState> {
    global::<FarmingSnapshotState>()
}
pub(super) fn farming_logs_sig() -> Signal<FarmingLogsState> {
    global::<FarmingLogsState>()
}
pub(super) fn farming_busy_sig() -> Signal<FarmingBusyState> {
    global::<FarmingBusyState>()
}
pub(super) fn farming_stopping_sig() -> Signal<FarmingStoppingState> {
    global::<FarmingStoppingState>()
}
pub(super) fn about_open_sig() -> Signal<AboutOpenState> {
    global::<AboutOpenState>()
}
pub(super) fn script_editor_sig() -> Signal<ScriptEditorState> {
    global::<ScriptEditorState>()
}
pub(super) fn confirm_delete_script_sig() -> Signal<ConfirmDeleteScriptState> {
    global::<ConfirmDeleteScriptState>()
}
pub(super) fn account_editor_sig() -> Signal<AccountEditorState> {
    global::<AccountEditorState>()
}
pub(super) fn confirm_remove_account_sig() -> Signal<ConfirmRemoveAccountState> {
    global::<ConfirmRemoveAccountState>()
}
pub(super) fn farming_manual_app_dialog_sig() -> Signal<FarmingManualAppDialogState> {
    global::<FarmingManualAppDialogState>()
}
pub(super) fn farming_session_dialog_sig() -> Signal<FarmingSessionDialogState> {
    global::<FarmingSessionDialogState>()
}
pub(super) fn farming_summary_dialog_sig() -> Signal<FarmingSummaryDialogState> {
    global::<FarmingSummaryDialogState>()
}

pub(super) fn ensure_engine() -> AcceleratorEngine {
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

pub(super) fn ensure_farmer() -> CardFarmer {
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
