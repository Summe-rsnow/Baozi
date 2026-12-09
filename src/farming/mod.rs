//! Baozi's native local Steam card farming engine (zero ASF / .NET dependency).
//!
//! Combines:
//! - [`badges`]: Akamai-fronted Steam Badges scanner & card-drop parser
//! - [`idler`]: Windowless local `steamclient64.dll` IPC game-idling workers
//! - [`CardFarmer`]: Background scheduler implementing classic Idle Master
//!   strategies (parallel <2h playtime buildup + single-game >=2h fast drops)

pub mod badges;
pub mod idler;
mod runner;
mod strategy;
#[cfg(test)]
mod tests;

pub use badges::{
    BadgeGame, BadgeScanResult, SteamWebSession, fetch_card_drop_games,
    fetch_card_drop_games_cancellable,
};
pub use runner::CardFarmer;
pub use strategy::{
    FarmingDroppedGame, FarmingFinishReason, FarmingLogEntry, FarmingSessionSummary,
    FarmingSettings, FarmingSnapshot, FarmingStrategy, count_eligible_remaining_cards,
    merge_scanned_and_manual_games, reconcile_scan_drops, select_apps_to_idle,
};
