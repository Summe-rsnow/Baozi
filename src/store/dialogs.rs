//! Modal dialog state getters, setters, test seeders, and Escape-key dismissal.

use crate::accounts::SteamAccount;
use crate::farming::{FarmingSessionSummary, FarmingSnapshot};
use crate::scripts::UserScript;

use super::state::{
    AboutOpenState, AccountEditorState, ConfirmDeleteScriptState, ConfirmRemoveAccountState,
    FarmingManualAppDialogState, FarmingSnapshotState, FarmingSummaryDialogState,
    ScriptEditorState, ScriptEditorTarget, about_open_sig, account_editor_sig,
    confirm_delete_script_sig, confirm_remove_account_sig, farming_manual_app_dialog_sig,
    farming_snapshot_sig, farming_summary_dialog_sig, script_editor_sig,
};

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
pub fn seed_farming_snapshot_for_test(snapshot: FarmingSnapshot) {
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
