//! Centralized reactive store for Baozi.
//!
//! All reactive `Signal`s stay strictly private to this module (zero `pub Signal`).
//! Views, dialogs, and shell read state via pure getter functions and trigger
//! mutations via command functions in [`getters`], [`dialogs`], and [`actions`].

mod actions;
mod dialogs;
mod getters;
mod keymap;
mod prefs;
mod state;
#[cfg(test)]
mod tests;

pub use actions::{
    add_manual_farming_app, check_for_updates, cleanup_stale_hosts_manual, clear_farming_logs,
    delete_script, install_root_ca, login_new_steam_account, open_cert_directory,
    open_steam_directory, refresh_cert_status, refresh_current_view, refresh_steam_accounts,
    remove_manual_farming_app, remove_steam_account, reorder_steam_account,
    restore_hosts_permissions_manual, save_account_override, save_manual_farming_session,
    save_script_from_source_with_name, scan_farming_badges, set_all_steam_groups_enabled,
    set_global_script_injection, set_proxy_mode, start_accelerator, start_background_pollers,
    start_farming, stop_accelerator, stop_all_services_on_quit, stop_farming, switch_steam_account,
    switch_steam_account_with_state, toggle_accelerator, toggle_farming_blacklist, toggle_script,
    toggle_steam_group, trigger_steam_session_sync, uninstall_root_ca,
    update_accel_advanced_settings, update_farming_settings, update_steam_path_override,
};
pub use dialogs::{
    about_open, account_editor_target, any_dialog_open, close_account_editor,
    close_delete_script_confirm, close_farming_summary_dialog, close_remove_account_confirm,
    close_script_editor, confirm_delete_script_target, confirm_remove_account_target,
    confirm_remove_account_target_untracked, dismiss_top_dialog, farming_manual_app_dialog_open,
    farming_session_dialog_open, farming_summary_target, open_account_editor,
    open_edit_script_dialog, open_farming_manual_app_dialog_from, open_farming_session_dialog_from,
    open_import_script_dialog, open_new_script_dialog, open_new_script_dialog_from,
    open_preview_script_dialog, request_delete_script, request_remove_account,
    script_editor_target, seed_farming_logs_for_test, seed_farming_snapshot_for_test,
    seed_farming_summary_for_test, set_about_open, set_dialog_return_focus,
    set_farming_manual_app_dialog_open, set_farming_session_dialog_open,
};
pub use getters::{
    accel_config, account_avatar_src, accounts_query, active_route, active_route_untracked,
    are_all_steam_groups_enabled, are_some_steam_groups_enabled, cert_status, close_behavior,
    close_behavior_untracked, enabled_rule_groups_count, enabled_scripts_count, extensions_tab,
    extensions_tab_untracked, farming_log_at, farming_log_count, farming_log_ids, farming_settings,
    farming_snapshot, farming_sub_tab, filtered_scripts, filtered_steam_accounts,
    global_script_injection_enabled, is_accel_busy, is_accel_running, is_accounts_busy,
    is_farming_busy, is_farming_running, is_farming_stopping, is_last_logged_in_account,
    is_steam_group_enabled, is_steam_running, last_logged_in_steam_id64, navigate_back, notices,
    proxy_mode, proxy_stats, scripts_list, scripts_query, seed_steam_accounts_for_test,
    set_accounts_query, set_close_behavior, set_extensions_tab, set_farming_sub_tab, set_route,
    set_scripts_query, set_theme_mode, steam_accounts_count, steam_path_override, theme_mode,
    update_status,
};
pub use keymap::{
    build_baozi_keymap_registry, desktop_keymap, desktop_keymap_label, is_keymap_recording,
    persist_desktop_keymap, rebind_desktop_shortcut, replace_desktop_shortcut_conflicts,
    reset_all_desktop_shortcuts, reset_desktop_shortcut, set_keymap_recording,
    unbind_desktop_shortcut,
};
pub use prefs::load;
pub use state::{ExtensionsTab, FarmingSubTab, Route, ScriptEditorTarget};
