//! Modal dialog state getters, setters, test seeders, focus restoration, and Escape-key dismissal.

use std::cell::RefCell;

use nsh_core::prelude::ElementRef;

use crate::accounts::SteamAccount;
use crate::farming::{FarmingLogEntry, FarmingSessionSummary, FarmingSnapshot};
use crate::scripts::UserScript;

thread_local! {
    static DIALOG_RETURN_FOCUS: RefCell<Option<ElementRef>> = const { RefCell::new(None) };
}

pub fn set_dialog_return_focus(el: Option<ElementRef>) {
    DIALOG_RETURN_FOCUS.with(|slot| *slot.borrow_mut() = el);
}

fn restore_dialog_return_focus() {
    let target = DIALOG_RETURN_FOCUS.with(|slot| slot.borrow_mut().take());
    if let Some(el) = target {
        el.focus();
    }
}

use super::state::{
    AboutOpenState, AccountEditorState, ConfirmDeleteScriptState, ConfirmRemoveAccountState,
    FarmingLogsState, FarmingManualAppDialogState, FarmingSessionDialogState, FarmingSnapshotState,
    FarmingSummaryDialogState, ScriptEditorState, ScriptEditorTarget, about_open_sig,
    account_editor_sig, confirm_delete_script_sig, confirm_remove_account_sig, farming_logs_sig,
    farming_manual_app_dialog_sig, farming_session_dialog_sig, farming_snapshot_sig,
    farming_summary_dialog_sig, script_editor_sig,
};

pub fn about_open() -> bool {
    about_open_sig().get().0
}

pub fn set_about_open(open: bool) {
    about_open_sig().set(AboutOpenState(open));
    if !open && !any_dialog_open() {
        restore_dialog_return_focus();
    }
}

pub fn script_editor_target() -> Option<ScriptEditorTarget> {
    script_editor_sig().get().0
}

pub fn open_new_script_dialog() {
    script_editor_sig().set(ScriptEditorState(Some(ScriptEditorTarget::New)));
}

pub fn open_new_script_dialog_from(trigger: ElementRef) {
    set_dialog_return_focus(Some(trigger));
    open_new_script_dialog();
}

pub fn open_import_script_dialog() {
    script_editor_sig().set(ScriptEditorState(Some(ScriptEditorTarget::Import)));
}

pub fn open_preview_script_dialog(script: UserScript) {
    script_editor_sig().set(ScriptEditorState(Some(ScriptEditorTarget::Preview(
        Box::new(script),
    ))));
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
    if !any_dialog_open() {
        restore_dialog_return_focus();
    }
}

pub fn confirm_delete_script_target() -> Option<String> {
    confirm_delete_script_sig().get().0
}

pub fn request_delete_script(id: String) {
    confirm_delete_script_sig().set(ConfirmDeleteScriptState(Some(id)));
}

pub fn close_delete_script_confirm() {
    confirm_delete_script_sig().set(ConfirmDeleteScriptState(None));
    if !any_dialog_open() {
        restore_dialog_return_focus();
    }
}

pub fn account_editor_target() -> Option<SteamAccount> {
    account_editor_sig().get().0
}

pub fn open_account_editor(account: SteamAccount) {
    account_editor_sig().set(AccountEditorState(Some(account)));
}

pub fn close_account_editor() {
    account_editor_sig().set(AccountEditorState(None));
    if !any_dialog_open() {
        restore_dialog_return_focus();
    }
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
    if !any_dialog_open() {
        restore_dialog_return_focus();
    }
}

pub fn farming_manual_app_dialog_open() -> bool {
    farming_manual_app_dialog_sig().get().0
}

pub fn set_farming_manual_app_dialog_open(open: bool) {
    farming_manual_app_dialog_sig().set(FarmingManualAppDialogState(open));
    if !open && !any_dialog_open() {
        restore_dialog_return_focus();
    }
}

pub fn open_farming_manual_app_dialog_from(trigger: ElementRef) {
    set_dialog_return_focus(Some(trigger));
    set_farming_manual_app_dialog_open(true);
}

pub fn farming_session_dialog_open() -> bool {
    farming_session_dialog_sig().get().0
}

pub fn set_farming_session_dialog_open(open: bool) {
    farming_session_dialog_sig().set(FarmingSessionDialogState(open));
    if !open && !any_dialog_open() {
        restore_dialog_return_focus();
    }
}

pub fn open_farming_session_dialog_from(trigger: ElementRef) {
    set_dialog_return_focus(Some(trigger));
    set_farming_session_dialog_open(true);
}

pub fn farming_summary_target() -> Option<FarmingSessionSummary> {
    farming_summary_dialog_sig().get().0
}

pub fn close_farming_summary_dialog() {
    farming_summary_dialog_sig().set(FarmingSummaryDialogState(None));
    if !any_dialog_open() {
        restore_dialog_return_focus();
    }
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

/// Seeds farming log entries directly in test mode for headless `list()` scroll/reuse tests.
#[doc(hidden)]
pub fn seed_farming_logs_for_test(logs: Vec<FarmingLogEntry>) {
    farming_logs_sig().set(FarmingLogsState(logs));
}

pub fn any_dialog_open() -> bool {
    about_open()
        || script_editor_target().is_some()
        || confirm_delete_script_target().is_some()
        || account_editor_target().is_some()
        || confirm_remove_account_target().is_some()
        || farming_manual_app_dialog_open()
        || farming_session_dialog_open()
        || farming_summary_target().is_some()
}

/// Closes whichever modal dialog is currently topmost (wired to Escape shortcut).
pub fn dismiss_top_dialog() -> bool {
    if farming_summary_dialog_sig().get_untracked().0.is_some() {
        close_farming_summary_dialog();
        return true;
    }
    if farming_session_dialog_sig().get_untracked().0 {
        set_farming_session_dialog_open(false);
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
