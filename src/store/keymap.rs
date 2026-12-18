//! Desktop Keymap registry, persistence (`baozi.keymap.v1`), and recording state for Baozi.

use bento::keymap::{
    DesktopKeymap, KeymapAction, KeymapRebindError, KeymapRegistry, KeymapScope, PersistedKeymap,
    actions,
};
use nsh_core::prelude::*;
use nsh_core::storage::Storage;

use super::getters::notices;
use super::state::test_mode_sig;

const KEYMAP_STORAGE_KEY: &str = "baozi.keymap.v1";

/// Builds Baozi's canonical desktop command registry (`NO F11`, `Alt+Enter` fullscreen).
pub fn build_baozi_keymap_registry() -> KeymapRegistry {
    KeymapRegistry::new(vec![
        KeymapAction::new(
            actions::APP_SETTINGS,
            KeymapScope::Global,
            "打开设置",
            "Open Settings",
            Some("mod+,"),
        ),
        KeymapAction::new(
            actions::APP_REFRESH,
            KeymapScope::Global,
            "刷新当前视图",
            "Refresh Current View",
            Some("mod+r"),
        ),
        KeymapAction::new(
            actions::NAVIGATION_BACK,
            KeymapScope::Global,
            "返回上一页",
            "Navigate Back",
            Some("alt+left"),
        ),
        KeymapAction::new(
            actions::WINDOW_FULLSCREEN,
            KeymapScope::Global,
            "切换全屏",
            "Toggle Fullscreen",
            Some("alt+enter"),
        ),
    ])
}

#[derive(Clone, Copy)]
struct DesktopKeymapSlot(DesktopKeymap);

impl Default for DesktopKeymapSlot {
    fn default() -> Self {
        Self(DesktopKeymap::new(build_baozi_keymap_registry()))
    }
}

/// Returns the surface-global [`DesktopKeymap`] controller for Baozi.
pub fn desktop_keymap() -> DesktopKeymap {
    global::<DesktopKeymapSlot>().with_untracked(|slot| slot.0)
}

pub(super) fn load_persisted_keymap() {
    let Some(raw) = Storage::get_item(KEYMAP_STORAGE_KEY) else {
        return;
    };
    match PersistedKeymap::from_json_str(&raw) {
        Ok(persisted) => desktop_keymap().apply_persisted(&persisted),
        Err(err) => log::warn!("Failed to parse persisted Baozi keymap: {err}"),
    }
}

fn persist_keymap() {
    if test_mode_sig().get_untracked().0 {
        return;
    }
    match desktop_keymap().to_persisted().to_json_string() {
        Ok(json) => {
            if let Err(err) = Storage::set_item(KEYMAP_STORAGE_KEY, json) {
                log::warn!("Failed to persist Baozi keymap: {err}");
            }
        }
        Err(err) => log::warn!("Failed to serialize Baozi keymap: {err}"),
    }
}

/// Persists the current desktop keymap overrides to local storage.
pub fn persist_desktop_keymap() {
    persist_keymap();
}

/// Returns the active platform-formatted shortcut label for `action_id` (reactively tracked).
pub fn desktop_keymap_label(action_id: &str) -> Option<String> {
    desktop_keymap().display_label(action_id)
}

/// Validates and rebinds `action_id` to `new_shortcut`, persisting overrides on success.
pub fn rebind_desktop_shortcut(
    action_id: &str,
    new_shortcut: &str,
) -> Result<(), KeymapRebindError> {
    desktop_keymap().rebind(action_id, new_shortcut)?;
    persist_keymap();
    Ok(())
}

/// Unbinds any conflicting overlapping-scope actions, binds `action_id`, and persists.
pub fn replace_desktop_shortcut_conflicts(
    action_id: &str,
    new_shortcut: &str,
) -> Result<Vec<String>, KeymapRebindError> {
    let displaced = desktop_keymap().rebind_replacing_conflicts(action_id, new_shortcut)?;
    persist_keymap();
    Ok(displaced)
}

/// Explicitly unbinds `action_id` and persists.
pub fn unbind_desktop_shortcut(action_id: &str) -> Result<(), KeymapRebindError> {
    desktop_keymap().unbind(action_id)?;
    persist_keymap();
    Ok(())
}

/// Restores `action_id` to its default shortcut and persists.
pub fn reset_desktop_shortcut(action_id: &str) -> Result<(), KeymapRebindError> {
    desktop_keymap().reset_action(action_id)?;
    persist_keymap();
    Ok(())
}

/// Restores all desktop shortcuts to defaults and persists.
pub fn reset_all_desktop_shortcuts() {
    desktop_keymap().reset_all();
    persist_keymap();
    notices().notify_info("已恢复全部应用内快捷键默认设置");
}

/// Marks whether a shortcut-recording input is active (suspends bound commands while recording).
pub fn set_keymap_recording(recording: bool) {
    desktop_keymap().set_recording(recording);
}

/// Reactively returns `true` when shortcut recording is active.
pub fn is_keymap_recording() -> bool {
    desktop_keymap().is_recording()
}
