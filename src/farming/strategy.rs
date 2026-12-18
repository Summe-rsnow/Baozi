//! Card farming scheduling strategies, snapshot types, and drop reconciliation logic.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::badges::{BadgeGame, SteamWebSession};

pub(super) const REFUND_THRESHOLD_HOURS: f32 = 2.0;

/// Card-drop scheduling strategy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FarmingStrategy {
    /// Games with `< 2.0h` run in parallel to pass the refund threshold;
    /// games with `>= 2.0h` run one at a time for optimal drop rate.
    #[default]
    Smart,
    /// Always idle one game at a time.
    Single,
    /// Always idle multiple games simultaneously (up to `max_concurrent`).
    Multi,
}

impl FarmingStrategy {
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::Smart => "智能模式（推荐）",
            Self::Single => "逐个单挂",
            Self::Multi => "多开齐挂",
        }
    }

    pub fn description_zh(&self) -> &'static str {
        match self {
            Self::Smart => "未满 2 小时的游戏多开并行刷时长，满 2 小时后逐个单挂以最快掉卡",
            Self::Single => "始终只模拟运行 1 款游戏，按剩余卡片顺序逐个挂完",
            Self::Multi => "同时模拟运行多款待掉卡游戏，适合快速累计多款游戏时长",
        }
    }

    pub fn all() -> &'static [Self] {
        &[Self::Smart, Self::Single, Self::Multi]
    }
}

/// Persisted native card farming configuration stored in `BaoziPrefs`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct FarmingSettings {
    pub strategy: FarmingStrategy,
    pub max_concurrent: usize,
    pub check_interval_secs: u64,
    pub blacklist_app_ids: Vec<u32>,
    pub manual_app_ids: Vec<u32>,
    pub session: SteamWebSession,
    pub auto_start_on_launch: bool,
}

impl Default for FarmingSettings {
    fn default() -> Self {
        Self {
            strategy: FarmingStrategy::Smart,
            max_concurrent: 15,
            check_interval_secs: 300,
            blacklist_app_ids: Vec::new(),
            manual_app_ids: Vec::new(),
            session: SteamWebSession::default(),
            auto_start_on_launch: false,
        }
    }
}

/// One timestamped farming activity log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FarmingLogEntry {
    pub id: u64,
    pub timestamp: String,
    pub level: String,
    pub message: String,
}

/// Reason why a native card farming session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FarmingFinishReason {
    AllCompleted,
    StoppedByUser,
    SteamExited,
}

impl FarmingFinishReason {
    pub fn badge_label_zh(&self) -> &'static str {
        match self {
            Self::AllCompleted => "全部挂完",
            Self::StoppedByUser => "手动停止",
            Self::SteamExited => "Steam 已退出",
        }
    }

    pub fn description_zh(&self) -> &'static str {
        match self {
            Self::AllCompleted => "当前队列中所有可掉落卡片已全部挂完并自动结束。",
            Self::StoppedByUser => "已停止全部本地挂卡进程，本次挂卡收获汇总如下。",
            Self::SteamExited => "检测到本地 Steam 客户端已退出，已自动停止挂卡。",
        }
    }
}

/// Per-game drop count recorded during a single farming session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FarmingDroppedGame {
    pub app_id: u32,
    pub name: String,
    pub cards_dropped: u32,
}

/// Summary produced when a farming session ends with at least 1 card dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FarmingSessionSummary {
    pub session_id: u64,
    pub cards_dropped: u32,
    pub duration_secs: u64,
    pub remaining_cards: u32,
    pub games_idled_count: usize,
    pub dropped_games: Vec<FarmingDroppedGame>,
    pub finish_reason: FarmingFinishReason,
}

/// Live UI snapshot of Baozi's native card farming engine.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FarmingSnapshot {
    pub running: bool,
    pub scanning: bool,
    pub session_expired: bool,
    pub active_app_ids: Vec<u32>,
    pub games: Vec<BadgeGame>,
    pub total_cards_remaining: u32,
    pub cards_dropped_session: u32,
    pub dropped_by_app: HashMap<u32, u32>,
    pub last_scan_time: Option<String>,
    pub last_error: Option<String>,
    pub next_check_secs: Option<u64>,
}

/// Counts remaining card drops across eligible (non-manual, non-blacklisted) games.
pub fn count_eligible_remaining_cards(games: &[BadgeGame], blacklist: &[u32]) -> u32 {
    games
        .iter()
        .filter(|g| !g.manual && !blacklist.contains(&g.app_id))
        .map(|g| g.cards_remaining)
        .sum()
}

/// Reconciles a freshly scanned badge list against the previous card counts,
/// only counting drops on apps that have actually been idled during this session
/// (ASF-style guard against false drops from refunded/removed/unidled games).
pub fn reconcile_scan_drops(
    prev_cards_by_app: &mut HashMap<u32, u32>,
    dropped_by_app: &mut HashMap<u32, u32>,
    game_names: &mut HashMap<u32, String>,
    idled_apps: &HashSet<u32>,
    scanned_games: &[BadgeGame],
) -> u32 {
    let mut dropped_now = 0u32;
    let mut new_map: HashMap<u32, u32> = HashMap::new();
    for g in scanned_games {
        game_names.insert(g.app_id, g.name.clone());
        new_map.insert(g.app_id, g.cards_remaining);
    }
    for (&app_id, &prev_cards) in prev_cards_by_app.iter() {
        let cur_cards = new_map.get(&app_id).copied().unwrap_or(0);
        if prev_cards > cur_cards && idled_apps.contains(&app_id) {
            let delta = prev_cards - cur_cards;
            dropped_now += delta;
            *dropped_by_app.entry(app_id).or_insert(0) += delta;
        }
    }
    *prev_cards_by_app = new_map;
    dropped_now
}

/// Observed state of a single game from `/gamecards/<appid>/?l=english`.
#[derive(Debug, Clone, Copy)]
pub struct SingleGameDropUpdate<'a> {
    pub app_id: u32,
    pub cards_remaining: u32,
    pub hours_played: Option<f32>,
    pub name: Option<&'a str>,
}

/// Reconciles a single-game `/gamecards/<appid>/?l=english` check result against session tracking
/// and the live game list. Returns the number of newly dropped cards (`0` if unchanged).
pub fn reconcile_single_game_drop(
    prev_cards_by_app: &mut HashMap<u32, u32>,
    dropped_by_app: &mut HashMap<u32, u32>,
    game_names: &mut HashMap<u32, String>,
    idled_apps: &HashSet<u32>,
    games: &mut Vec<BadgeGame>,
    update: SingleGameDropUpdate<'_>,
) -> u32 {
    if let Some(name) = update.name.filter(|s| !s.is_empty()) {
        game_names.insert(update.app_id, name.to_string());
    }

    let prev_cards = prev_cards_by_app.get(&update.app_id).copied().unwrap_or(0);
    let delta = if prev_cards > update.cards_remaining && idled_apps.contains(&update.app_id) {
        let d = prev_cards - update.cards_remaining;
        *dropped_by_app.entry(update.app_id).or_insert(0) += d;
        d
    } else {
        0
    };

    if update.cards_remaining == 0 {
        prev_cards_by_app.remove(&update.app_id);
        games.retain(|g| g.app_id != update.app_id || g.manual);
    } else {
        prev_cards_by_app.insert(update.app_id, update.cards_remaining);
        if let Some(entry) = games
            .iter_mut()
            .find(|g| g.app_id == update.app_id && !g.manual)
        {
            entry.cards_remaining = update.cards_remaining;
            if let Some(hours) = update.hours_played {
                entry.hours_played = entry.hours_played.max(hours);
            }
            if let Some(name) = update.name.filter(|s| !s.is_empty()) {
                entry.name = name.to_string();
            }
        }
    }

    delta
}

/// Computes the ASF-aligned adaptive check interval in seconds.
pub(super) fn effective_check_interval_secs(
    settings: &FarmingSettings,
    games: &[BadgeGame],
    fast_recheck_pending: bool,
) -> u64 {
    let base = settings.check_interval_secs.clamp(60, 1800);
    if fast_recheck_pending {
        return base.min(60);
    }
    if settings.strategy == FarmingStrategy::Smart {
        let near_two_hours = games.iter().any(|g| {
            !g.manual
                && !settings.blacklist_app_ids.contains(&g.app_id)
                && g.cards_remaining > 0
                && g.hours_played < REFUND_THRESHOLD_HOURS
                && g.hours_played >= REFUND_THRESHOLD_HOURS - 0.25
        });
        if near_two_hours {
            return base.min(120);
        }
    }
    base
}

/// Pure scheduler choosing which AppIDs should be actively idled right now.
pub fn select_apps_to_idle(
    games: &[BadgeGame],
    blacklist: &[u32],
    strategy: FarmingStrategy,
    max_concurrent: usize,
) -> Vec<u32> {
    let cap = max_concurrent.clamp(1, 30);
    let eligible: Vec<&BadgeGame> = games
        .iter()
        .filter(|g| {
            g.app_id > 0 && !blacklist.contains(&g.app_id) && (g.cards_remaining > 0 || g.manual)
        })
        .collect();

    if eligible.is_empty() {
        return Vec::new();
    }

    match strategy {
        FarmingStrategy::Single => vec![eligible[0].app_id],
        FarmingStrategy::Multi => eligible.iter().take(cap).map(|g| g.app_id).collect(),
        FarmingStrategy::Smart => {
            // 1. Prioritize card-drop games already >= 2h (single-game fast drop)
            //    OR build up <2h games in parallel first so all eligible games cross 2h smoothly.
            let mut under_two: Vec<&BadgeGame> = eligible
                .iter()
                .copied()
                .filter(|g| {
                    !g.manual && g.cards_remaining > 0 && g.hours_played < REFUND_THRESHOLD_HOURS
                })
                .collect();

            if !under_two.is_empty() {
                // Games closest to 2.0h first
                under_two.sort_by(|a, b| {
                    b.hours_played
                        .partial_cmp(&a.hours_played)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| b.cards_remaining.cmp(&a.cards_remaining))
                });
                return under_two.iter().take(cap).map(|g| g.app_id).collect();
            }

            let mut ready_for_drops: Vec<&BadgeGame> = eligible
                .iter()
                .copied()
                .filter(|g| !g.manual && g.cards_remaining > 0)
                .collect();
            if !ready_for_drops.is_empty() {
                // Fewest remaining drops first so individual games finish cleanly sooner
                ready_for_drops.sort_by(|a, b| {
                    a.cards_remaining
                        .cmp(&b.cards_remaining)
                        .then_with(|| a.app_id.cmp(&b.app_id))
                });
                return vec![ready_for_drops[0].app_id];
            }

            // Fallback: only manual quick-idle AppIDs remain
            eligible.iter().take(cap).map(|g| g.app_id).collect()
        }
    }
}

/// Merges scanned badge games with user-configured manual AppIDs without duplicates.
pub fn merge_scanned_and_manual_games(
    scanned: Vec<BadgeGame>,
    manual_app_ids: &[u32],
) -> Vec<BadgeGame> {
    let mut out = scanned;
    for &app_id in manual_app_ids {
        if app_id > 0 && !out.iter().any(|g| g.app_id == app_id) {
            out.push(BadgeGame {
                app_id,
                name: format!("手动挂机 App {app_id}"),
                cards_remaining: 0,
                hours_played: 0.0,
                manual: true,
            });
        }
    }
    out
}
