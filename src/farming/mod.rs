//! Baozi's native local Steam card farming engine (zero ASF / .NET dependency).
//!
//! Combines:
//! - [`badges`]: Akamai-fronted Steam Badges scanner & card-drop parser
//! - [`idler`]: Windowless local `steamclient64.dll` IPC game-idling workers
//! - [`CardFarmer`]: Background scheduler implementing classic Idle Master
//!   strategies (parallel <2h playtime buildup + single-game >=2h fast drops)

pub mod badges;
pub mod idler;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use serde::{Deserialize, Serialize};

pub use badges::{BadgeGame, BadgeScanResult, SteamWebSession, fetch_card_drop_games};
use idler::IdlerPool;

const MAX_FARMING_LOG_LINES: usize = 300;
const REFUND_THRESHOLD_HOURS: f32 = 2.0;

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

/// Live UI snapshot of Baozi's native card farming engine.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FarmingSnapshot {
    pub running: bool,
    pub scanning: bool,
    pub active_app_ids: Vec<u32>,
    pub games: Vec<BadgeGame>,
    pub total_cards_remaining: u32,
    pub cards_dropped_session: u32,
    pub last_scan_time: Option<String>,
    pub last_error: Option<String>,
    pub next_check_secs: Option<u64>,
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
        .filter(|g| g.app_id > 0 && !blacklist.contains(&g.app_id) && (g.cards_remaining > 0 || g.manual))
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
                .filter(|g| !g.manual && g.cards_remaining > 0 && g.hours_played < REFUND_THRESHOLD_HOURS)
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

struct FarmerRuntime {
    stop_flag: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

struct CardFarmerInner {
    snapshot: Mutex<FarmingSnapshot>,
    logs: Mutex<VecDeque<FarmingLogEntry>>,
    log_seq: Mutex<u64>,
    runtime: Mutex<Option<FarmerRuntime>>,
    settings: Mutex<FarmingSettings>,
    steam_dir: Mutex<Option<PathBuf>>,
    doh_url: Mutex<String>,
}

/// Thread-safe handle to Baozi's native local Steam card farming engine.
#[derive(Clone)]
pub struct CardFarmer {
    inner: Arc<CardFarmerInner>,
}

impl Default for CardFarmer {
    fn default() -> Self {
        Self::new()
    }
}

impl CardFarmer {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(CardFarmerInner {
                snapshot: Mutex::new(FarmingSnapshot::default()),
                logs: Mutex::new(VecDeque::with_capacity(MAX_FARMING_LOG_LINES)),
                log_seq: Mutex::new(1),
                runtime: Mutex::new(None),
                settings: Mutex::new(FarmingSettings::default()),
                steam_dir: Mutex::new(None),
                doh_url: Mutex::new("https://dns.alidns.com/dns-query".to_string()),
            }),
        }
    }

    pub fn push_log(&self, level: &str, message: impl Into<String>) {
        let id = {
            let mut seq = self.inner.log_seq.lock().unwrap();
            let cur = *seq;
            *seq += 1;
            cur
        };
        let entry = FarmingLogEntry {
            id,
            timestamp: Local::now().format("%H:%M:%S").to_string(),
            level: level.to_string(),
            message: message.into(),
        };
        if let Ok(mut logs) = self.inner.logs.lock() {
            if logs.len() >= MAX_FARMING_LOG_LINES {
                logs.pop_front();
            }
            logs.push_back(entry);
        }
    }

    pub fn recent_logs(&self) -> Vec<FarmingLogEntry> {
        self.inner
            .logs
            .lock()
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear_logs(&self) {
        if let Ok(mut logs) = self.inner.logs.lock() {
            logs.clear();
        }
    }

    pub fn snapshot(&self) -> FarmingSnapshot {
        self.inner
            .snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Syncs settings, Steam path, and DoH URL into the farmer engine (including live manual AppIDs).
    pub fn sync_config(&self, settings: FarmingSettings, steam_dir: Option<PathBuf>, doh_url: String) {
        let manual_ids = settings.manual_app_ids.clone();
        if let Ok(mut g) = self.inner.settings.lock() {
            *g = settings;
        }
        if let Ok(mut d) = self.inner.steam_dir.lock() {
            *d = steam_dir;
        }
        if let Ok(mut u) = self.inner.doh_url.lock() {
            *u = doh_url;
        }
        if let Ok(mut snap) = self.inner.snapshot.lock() {
            let scanned_only: Vec<BadgeGame> = snap
                .games
                .iter()
                .filter(|g| !g.manual)
                .cloned()
                .collect();
            snap.games = merge_scanned_and_manual_games(scanned_only, &manual_ids);
            snap.total_cards_remaining = snap.games.iter().map(|g| g.cards_remaining).sum();
        }
    }

    /// Scans the user's Steam Badges page synchronously (call from a background thread).
    pub fn scan_badges_blocking(&self) -> Result<BadgeScanResult, String> {
        let (settings, doh_url) = {
            let s = self.inner.settings.lock().unwrap().clone();
            let u = self.inner.doh_url.lock().unwrap().clone();
            (s, u)
        };

        if let Ok(mut snap) = self.inner.snapshot.lock() {
            snap.scanning = true;
            snap.last_error = None;
        }
        self.push_log("info", "正在通过 Akamai 加速通道扫描 Steam 徽章掉卡进度…");

        let result = fetch_card_drop_games(&settings.session, &doh_url);

        match result {
            Ok(scan) => {
                let merged = merge_scanned_and_manual_games(
                    scan.games.clone(),
                    &settings.manual_app_ids,
                );
                let total_cards: u32 = merged.iter().map(|g| g.cards_remaining).sum();
                let count_games = scan.games.len();
                let now_str = Local::now().format("%H:%M:%S").to_string();

                if let Ok(mut snap) = self.inner.snapshot.lock() {
                    snap.scanning = false;
                    snap.games = merged;
                    snap.total_cards_remaining = total_cards;
                    snap.last_scan_time = Some(now_str);
                    snap.last_error = None;
                }
                self.push_log(
                    "info",
                    format!(
                        "扫描完成（共 {} 页）：发现 {} 款可掉卡游戏，剩余 {} 张卡片",
                        scan.pages_scanned, count_games, total_cards
                    ),
                );
                Ok(scan)
            }
            Err(err) => {
                if let Ok(mut snap) = self.inner.snapshot.lock() {
                    snap.scanning = false;
                    snap.last_error = Some(err.clone());
                }
                self.push_log("error", format!("扫描徽章失败：{err}"));
                Err(err)
            }
        }
    }

    /// Starts the native local Steam card farming background loop.
    pub fn start(&self) -> Result<(), String> {
        let mut rt_guard = self.inner.runtime.lock().map_err(|e| e.to_string())?;
        if rt_guard.is_some() {
            return Ok(());
        }

        let settings = self.inner.settings.lock().unwrap().clone();
        let current_games = self.inner.snapshot.lock().unwrap().games.clone();
        let has_manual = !settings.manual_app_ids.is_empty();
        let has_session = settings.session.is_configured();

        if !has_session && !has_manual && current_games.is_empty() {
            return Err("暂无待挂卡游戏：请先添加游戏 AppID，或在开启加速后打开 Steam 自动同步队列".to_string());
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let farmer = self.clone();

        if let Ok(mut snap) = self.inner.snapshot.lock() {
            snap.running = true;
            snap.last_error = None;
            snap.cards_dropped_session = 0;
        }

        let handle = thread::Builder::new()
            .name("baozi-card-farmer".to_string())
            .spawn(move || {
                farmer.run_farming_loop(stop_bg);
            })
            .map_err(|e| format!("无法启动挂卡调度线程：{e}"))?;

        *rt_guard = Some(FarmerRuntime {
            stop_flag,
            handle: Some(handle),
        });
        Ok(())
    }

    /// Stops all active local Steam game-idling workers gracefully.
    pub fn stop(&self) {
        let runtime = {
            let mut rt_guard = self.inner.runtime.lock().unwrap();
            rt_guard.take()
        };
        if let Some(mut rt) = runtime {
            rt.stop_flag.store(true, Ordering::Relaxed);
            if let Some(h) = rt.handle.take() {
                let _ = h.join();
            }
        }
        if let Ok(mut snap) = self.inner.snapshot.lock() {
            snap.running = false;
            snap.active_app_ids.clear();
            snap.next_check_secs = None;
        }
    }

    fn run_farming_loop(&self, stop_flag: Arc<AtomicBool>) {
        let mut pool = IdlerPool::new();
        let mut prev_cards_by_app: HashMap<u32, u32> = HashMap::new();

        self.push_log("info", "原生自动挂卡已启动（直连本地 Steam 客户端，零 ASF 依赖）");

        // Initial badge scan if session is configured
        let has_session = self.inner.settings.lock().unwrap().session.is_configured();
        if has_session
            && !stop_flag.load(Ordering::Relaxed)
            && let Ok(scan) = self.scan_badges_blocking()
        {
            for g in &scan.games {
                prev_cards_by_app.insert(g.app_id, g.cards_remaining);
            }
        }

        let mut last_scan = Instant::now();

        while !stop_flag.load(Ordering::Relaxed) {
            if !crate::accounts::is_steam_running() {
                self.push_log("warn", "检测到本地 Steam 客户端已退出，已自动停止挂卡");
                break;
            }
            let (settings, steam_dir) = {
                let s = self.inner.settings.lock().unwrap().clone();
                let d = self.inner.steam_dir.lock().unwrap().clone();
                (s, d)
            };

            let check_interval = Duration::from_secs(settings.check_interval_secs.clamp(60, 1800));
            if settings.session.is_configured() && last_scan.elapsed() >= check_interval {
                last_scan = Instant::now();
                if let Ok(scan) = self.scan_badges_blocking() {
                    let mut dropped_now = 0u32;
                    let new_map: HashMap<u32, u32> =
                        scan.games.iter().map(|g| (g.app_id, g.cards_remaining)).collect();
                    for (&app_id, &prev_cards) in &prev_cards_by_app {
                        let cur_cards = new_map.get(&app_id).copied().unwrap_or(0);
                        if prev_cards > cur_cards {
                            dropped_now += prev_cards - cur_cards;
                        }
                    }
                    prev_cards_by_app = new_map;
                    if dropped_now > 0 {
                        if let Ok(mut snap) = self.inner.snapshot.lock() {
                            snap.cards_dropped_session += dropped_now;
                        }
                        self.push_log("info", format!("检测到新掉落 {dropped_now} 张 Steam 集换式卡牌！"));
                    }
                }
            }

            let games = self.inner.snapshot.lock().unwrap().games.clone();
            let desired = select_apps_to_idle(
                &games,
                &settings.blacklist_app_ids,
                settings.strategy,
                settings.max_concurrent,
            );

            if desired.is_empty() {
                let stopped = pool.stop_all();
                if !stopped.is_empty() {
                    self.push_log("info", "已停止全部挂卡进程");
                }
                self.push_log("info", "队列中已无剩余可掉落卡片的游戏，自动挂卡已完成并停止");
                break;
            }

            match pool.sync_apps(&desired, steam_dir.as_deref()) {
                Ok((started, stopped)) => {
                    for app_id in started {
                        let name = games
                            .iter()
                            .find(|g| g.app_id == app_id)
                            .map(|g| g.name.as_str())
                            .unwrap_or("未知游戏");
                        self.push_log("info", format!("开始模拟运行：{name} (AppID {app_id})"));
                    }
                    for app_id in stopped {
                        self.push_log("info", format!("已停止运行：AppID {app_id}"));
                    }
                    let alive = pool.running_app_ids();
                    if let Ok(mut snap) = self.inner.snapshot.lock() {
                        snap.active_app_ids = alive;
                        snap.last_error = None;
                    }
                }
                Err(err) => {
                    self.push_log("error", format!("挂卡进程启动失败：{err}"));
                    if let Ok(mut snap) = self.inner.snapshot.lock() {
                        snap.last_error = Some(err);
                        snap.active_app_ids = pool.running_app_ids();
                    }
                    // Wait 10s before retrying or stop if requested
                    for _ in 0..20 {
                        if stop_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(500));
                    }
                    continue;
                }
            }

            // Sleep in short ticks so stop/settings updates stay responsive
            for _ in 0..10 {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                if settings.session.is_configured() {
                    let rem = check_interval.saturating_sub(last_scan.elapsed()).as_secs();
                    if let Ok(mut snap) = self.inner.snapshot.lock() {
                        snap.next_check_secs = Some(rem);
                        snap.active_app_ids = pool.running_app_ids();
                    }
                } else if let Ok(mut snap) = self.inner.snapshot.lock() {
                    snap.next_check_secs = None;
                    snap.active_app_ids = pool.running_app_ids();
                }
                thread::sleep(Duration::from_millis(500));
            }
        }

        let stopped = pool.stop_all();
        if !stopped.is_empty() {
            self.push_log(
                "info",
                format!("已优雅退出 {} 个本地挂卡进程", stopped.len()),
            );
        }

        if let Ok(mut snap) = self.inner.snapshot.lock() {
            snap.running = false;
            snap.active_app_ids.clear();
            snap.next_check_secs = None;
        }
        if let Ok(mut rt_guard) = self.inner.runtime.lock() {
            *rt_guard = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(app_id: u32, cards: u32, hours: f32) -> BadgeGame {
        BadgeGame {
            app_id,
            name: format!("Game {app_id}"),
            cards_remaining: cards,
            hours_played: hours,
            manual: false,
        }
    }

    #[test]
    fn smart_strategy_runs_under_2h_in_parallel_then_single_over_2h() {
        let games = vec![
            game(100, 3, 0.4),
            game(200, 4, 1.7),
            game(300, 2, 5.0),
            game(400, 1, 3.2),
        ];

        // While <2h games exist, run them in parallel (closest to 2h first)
        let selected = select_apps_to_idle(&games, &[], FarmingStrategy::Smart, 10);
        assert_eq!(selected, vec![200, 100]);

        // Once <2h games are blacklisted or done, run >=2h games one-by-one (fewest drops first)
        let selected_ready = select_apps_to_idle(&games, &[100, 200], FarmingStrategy::Smart, 10);
        assert_eq!(selected_ready, vec![400]);

        // Single strategy always runs 1 game
        assert_eq!(
            select_apps_to_idle(&games, &[], FarmingStrategy::Single, 10),
            vec![100]
        );

        // Multi strategy respects max_concurrent cap
        assert_eq!(
            select_apps_to_idle(&games, &[], FarmingStrategy::Multi, 2),
            vec![100, 200]
        );
    }

    #[test]
    fn merge_scanned_and_manual_games_deduplicates_app_ids() {
        let scanned = vec![game(730, 3, 10.0)];
        let merged = merge_scanned_and_manual_games(scanned, &[730, 570]);
        assert_eq!(merged.len(), 2);
        assert!(!merged[0].manual);
        assert_eq!(merged[1].app_id, 570);
        assert!(merged[1].manual);
    }
}
