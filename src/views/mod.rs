//! Feature views for Baozi:
//! - [`accelerator_view`]: Steam service accordion accelerator
//! - [`accounts_view`]: Portrait avatar Steam account grid (drag-to-reorder)
//! - [`scripts_view`]: Clean grouped Steam userscript list
//! - [`farming_view`]: Native local Steam card farming (zero ASF / .NET dependency)
//! - [`settings_view`]: General, proxy, Steam, and About preferences

pub mod accelerator;
pub mod accounts;
pub mod farming;
pub mod scripts;
pub mod settings;

pub use accelerator::accelerator_view;
pub use accounts::accounts_view;
pub use farming::farming_view;
pub use scripts::scripts_view;
pub use settings::settings_view;

use chrono::{Local, TimeZone};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::ui::card;

/// Two-column setting row with title/description on the left and a control on the right.
pub fn setting_row(
    title: &'static str,
    description: &'static str,
    control: impl IntoElement,
) -> impl IntoElement {
    view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .py_1()
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    text(title)
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(description)
                        .text_xs()
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(view().flex_shrink_0().child(control))
}

/// Convenience wrapper for a grouped section card with title and optional right action.
pub fn section_card(
    title: &'static str,
    right: impl IntoElement,
    body: impl IntoElement,
) -> impl IntoElement {
    card()
        .w_full()
        .p_4()
        .gap_3()
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    text(title)
                        .role(AccessibilityRole::Header)
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(right),
        )
        .child(body)
}

/// Formats a Unix timestamp (seconds) into two calm lines (`YYYY-MM-DD` / `HH:MM:SS`) in local time.
pub fn format_login_timestamp(ts: i64) -> (String, String) {
    if ts <= 0 {
        return ("未知时间".to_owned(), String::new());
    }
    match Local.timestamp_opt(ts, 0).single() {
        Some(dt) => (
            dt.format("%Y-%m-%d").to_string(),
            dt.format("%H:%M:%S").to_string(),
        ),
        None => ("未知时间".to_owned(), String::new()),
    }
}
