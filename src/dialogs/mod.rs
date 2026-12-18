//! Modal dialog overlays for Baozi:
//! - [`about_dialog_overlay`]: Shared `bento::updater::about_dialog`
//! - [`script_editor_overlay`]: View / Edit / Create / Import `.user.js` userscripts
//! - [`confirm_delete_script_overlay`]: Destructive confirmation for deleting custom scripts
//! - [`account_editor_overlay`]: Edit Steam account remark, preferred persona state & launch args
//! - [`confirm_remove_account_overlay`]: Destructive confirmation for removing login record
//! - [`farming_manual_app_dialog_overlay`]: Add custom Steam AppIDs for direct local idling
//! - [`farming_summary_dialog_overlay`]: Post-session summary modal when dropped cards > 0

mod accounts;
mod farming;
mod script_editor;

pub use accounts::{account_editor_overlay, confirm_remove_account_overlay};
pub use farming::{
    farming_manual_app_dialog_overlay, farming_session_dialog_overlay,
    farming_summary_dialog_overlay,
};
pub use script_editor::{confirm_delete_script_overlay, script_editor_overlay};

use nsh_core::prelude::*;

use crate::store;
use crate::ui::{TextRole, text_color_role};

/// Shared Bento About & GitHub Releases update checker dialog.
pub fn about_dialog_overlay() -> impl IntoElement {
    when(store::about_open, || {
        bento::updater::about_dialog(
            crate::APP_META,
            store::update_status,
            store::check_for_updates,
            || store::set_about_open(false),
        )
    })
}

pub(crate) fn field_label(label: &'static str) -> impl IntoElement {
    text(label)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || text_color_role(TextRole::Secondary))
}
