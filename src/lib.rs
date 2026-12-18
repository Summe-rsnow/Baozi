//! Baozi: 轻量、原生的 Steam 加速、脚本注入、账号切换与原生挂卡工具

pub mod accelerator;
pub mod accounts;
pub mod dialogs;
pub mod farming;
pub mod scripts;
pub mod shell;
pub mod store;
pub mod ui;
pub mod views;

use bento::AppMeta;
use nsh_base::theme;
use nsh_core::prelude::*;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const APP_META: AppMeta = AppMeta {
    name: "Baozi",
    version: APP_VERSION,
    tagline: "轻量、原生的 Steam 加速、脚本注入、账号切换与原生挂卡工具",
    github_repo: "Summe-rsnow/Baozi",
    license: "Apache-2.0",
    brand_mark: |size| ui::icons::brand_mark(size).into_element(),
};

/// The app's UI set (`nsh.json` `"rust"`).
#[native_module("baozi/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

fn app_root(test_mode: bool) -> impl IntoElement {
    store::load(test_mode);

    bento::shell::desktop_window(APP_META.name, 920.0, 620.0, 48.0, || {
        view()
            .flex_1()
            .bg(move || theme().background)
            .text_color(move || theme().foreground)
            .p_safe_area()
            .child(shell::screen())
    })
}

/// The application's root component (`nsh.json` `"root"`).
#[component]
pub fn App() -> impl IntoElement {
    app_root(false)
}

/// Headless-test root component that skips OS registry, Hosts cleanup, certutil,
/// and external process side effects while mounting the complete interactive UI.
#[doc(hidden)]
#[component]
pub fn TestApp() -> impl IntoElement {
    app_root(true)
}

/// Headless-test root component seeded with 3 Steam accounts for verifying
/// drag-and-drop card reordering and the `上次登录` badge without disk VDF I/O.
#[doc(hidden)]
#[component]
pub fn SeededAccountsTestApp() -> impl IntoElement {
    let root = app_root(true);
    store::seed_steam_accounts_for_test(
        vec![
            accounts::SteamAccount {
                steam_id64: "76561198000000001".into(),
                account_id32: 1,
                account_name: "alpha_user".into(),
                persona_name: "Alpha".into(),
                remember_password: true,
                most_recent: false,
                wants_offline_mode: false,
                timestamp: 1_710_000_001,
                remark: String::new(),
                custom_launch_args: String::new(),
                preferred_state: accounts::PersonaState::Online,
            },
            accounts::SteamAccount {
                steam_id64: "76561198000000002".into(),
                account_id32: 2,
                account_name: "beta_user".into(),
                persona_name: "Beta".into(),
                remember_password: true,
                most_recent: true,
                wants_offline_mode: false,
                timestamp: 1_710_000_002,
                remark: String::new(),
                custom_launch_args: String::new(),
                preferred_state: accounts::PersonaState::Online,
            },
            accounts::SteamAccount {
                steam_id64: "76561198000000003".into(),
                account_id32: 3,
                account_name: "gamma_user".into(),
                persona_name: "Gamma".into(),
                remember_password: true,
                most_recent: false,
                wants_offline_mode: false,
                timestamp: 1_710_000_003,
                remark: String::new(),
                custom_launch_args: String::new(),
                preferred_state: accounts::PersonaState::Invisible,
            },
        ],
        Some("76561198000000002".into()),
    );
    root
}

/// Headless-test root component seeded with a completed card farming session summary
/// (`cards_dropped > 0`) to verify the post-farming summary modal dialog.
#[doc(hidden)]
#[component]
pub fn SeededFarmingSummaryTestApp() -> impl IntoElement {
    let root = app_root(true);
    store::seed_farming_summary_for_test(farming::FarmingSessionSummary {
        session_id: 1,
        cards_dropped: 4,
        duration_secs: 3900,
        remaining_cards: 2,
        games_idled_count: 3,
        dropped_games: vec![
            farming::FarmingDroppedGame {
                app_id: 730,
                name: "Counter-Strike 2".into(),
                cards_dropped: 3,
            },
            farming::FarmingDroppedGame {
                app_id: 620,
                name: "Portal 2".into(),
                cards_dropped: 1,
            },
        ],
        finish_reason: farming::FarmingFinishReason::AllCompleted,
    });
    root
}

/// Headless-test root component seeded with an active farming session to verify
/// pinned active games and per-game drop/remaining status badges.
#[doc(hidden)]
#[component]
pub fn SeededActiveFarmingTestApp() -> impl IntoElement {
    let root = app_root(true);
    let mut dropped_by_app = std::collections::HashMap::new();
    dropped_by_app.insert(730, 2);
    store::seed_farming_snapshot_for_test(farming::FarmingSnapshot {
        running: true,
        scanning: false,
        session_expired: false,
        active_app_ids: vec![730],
        games: vec![
            farming::BadgeGame {
                app_id: 570,
                name: "Queued Over 2h".into(),
                cards_remaining: 4,
                hours_played: 5.0,
                manual: false,
            },
            farming::BadgeGame {
                app_id: 620,
                name: "Queued Under 2h".into(),
                cards_remaining: 3,
                hours_played: 0.8,
                manual: false,
            },
            farming::BadgeGame {
                app_id: 730,
                name: "Active CS2".into(),
                cards_remaining: 1,
                hours_played: 3.5,
                manual: false,
            },
        ],
        total_cards_remaining: 8,
        cards_dropped_session: 2,
        dropped_by_app,
        last_scan_time: Some("12:00:00".into()),
        last_error: None,
        next_check_secs: Some(60),
    });
    root
}
