//! Baozi's native local Steam card farming engine (zero ASF / .NET dependency).
//!
//! Combines:
//! - [`badges`]: Akamai-fronted Steam Badges scanner & card-drop parser
//! - [`idler`]: Windowless local `steamclient64.dll` IPC game-idling workers
//! - [`CardFarmer`]: Background scheduler implementing classic Idle Master
//!   strategies (parallel <2h playtime buildup + single-game >=2h fast drops)

pub mod badges;
pub mod idler;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use serde::{Deserialize, Serialize};

pub use badges::{
    BadgeGame, BadgeScanResult, SteamWebSession, fetch_card_drop_games,
    fetch_card_drop_games_cancellable,
};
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

/// Computes the ASF-aligned adaptive check interval in seconds.
fn effective_check_interval_secs(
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
    finished: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<thread::JoinHandle<()>>,
}

#[derive(Default)]
struct SessionTracking {
    active: bool,
    prev_cards_by_app: HashMap<u32, u32>,
    dropped_by_app: HashMap<u32, u32>,
    idled_apps: HashSet<u32>,
    game_names: HashMap<u32, String>,
    fast_recheck_pending: bool,
}

struct CardFarmerInner {
    snapshot: Mutex<FarmingSnapshot>,
    logs: Mutex<VecDeque<FarmingLogEntry>>,
    log_seq: Mutex<u64>,
    session_seq: Mutex<u64>,
    session_tracking: Mutex<SessionTracking>,
    completed_summary: Mutex<Option<FarmingSessionSummary>>,
    pool: Mutex<IdlerPool>,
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
                session_seq: Mutex::new(1),
                session_tracking: Mutex::new(SessionTracking::default()),
                completed_summary: Mutex::new(None),
                pool: Mutex::new(IdlerPool::new()),
                runtime: Mutex::new(None),
                settings: Mutex::new(FarmingSettings::default()),
                steam_dir: Mutex::new(None),
                doh_url: Mutex::new("https://dns.alidns.com/dns-query".to_string()),
            }),
        }
    }

    /// Takes the latest completed session summary (produced only when `cards_dropped > 0`).
    pub fn take_completed_summary(&self) -> Option<FarmingSessionSummary> {
        self.inner
            .completed_summary
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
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
        let blacklist = settings.blacklist_app_ids.clone();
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
            snap.total_cards_remaining = count_eligible_remaining_cards(&snap.games, &blacklist);
        }
    }

    /// Scans the user's Steam Badges page synchronously (call from a background thread).
    pub fn scan_badges_blocking(&self) -> Result<BadgeScanResult, String> {
        self.scan_badges_blocking_cancellable(None)
    }

    /// Cancellable badge scanner used inside the farming loop so stopping aborts immediately.
    pub fn scan_badges_blocking_cancellable(
        &self,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<BadgeScanResult, String> {
        let (settings, doh_url) = {
            let s = self.inner.settings.lock().unwrap().clone();
            let u = self.inner.doh_url.lock().unwrap().clone();
            (s, u)
        };

        if let Ok(mut snap) = self.inner.snapshot.lock() {
            snap.scanning = true;
            snap.next_check_secs = None;
            snap.last_error = None;
        }
        self.push_log("info", "正在通过 Akamai 加速通道扫描 Steam 徽章掉卡进度…");

        let result = fetch_card_drop_games_cancellable(&settings.session, &doh_url, cancel.clone());

        match result {
            Ok(scan) => {
                let merged = merge_scanned_and_manual_games(
                    scan.games.clone(),
                    &settings.manual_app_ids,
                );
                let total_cards =
                    count_eligible_remaining_cards(&merged, &settings.blacklist_app_ids);
                let count_games = scan
                    .games
                    .iter()
                    .filter(|g| !settings.blacklist_app_ids.contains(&g.app_id))
                    .count();
                let now_str = Local::now().format("%H:%M:%S").to_string();

                let (dropped_now, dropped_map_snapshot) =
                    if let Ok(mut tracking) = self.inner.session_tracking.lock() {
                        if tracking.active {
                            let SessionTracking {
                                prev_cards_by_app,
                                dropped_by_app,
                                idled_apps,
                                game_names,
                                fast_recheck_pending,
                                ..
                            } = &mut *tracking;
                            let delta = reconcile_scan_drops(
                                prev_cards_by_app,
                                dropped_by_app,
                                game_names,
                                idled_apps,
                                &scan.games,
                            );
                            *fast_recheck_pending = delta > 0;
                            (delta, Some(dropped_by_app.clone()))
                        } else {
                            (0, None)
                        }
                    } else {
                        (0, None)
                    };

                if let Ok(mut snap) = self.inner.snapshot.lock() {
                    snap.scanning = false;
                    snap.games = merged;
                    snap.total_cards_remaining = total_cards;
                    if let Some(map) = dropped_map_snapshot {
                        snap.cards_dropped_session += dropped_now;
                        snap.dropped_by_app = map;
                    }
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
                if scan.pages_scanned < scan.total_pages {
                    self.push_log(
                        "warn",
                        format!(
                            "徽章页数过多（共 {} 页），本次仅扫描前 {} 页",
                            scan.total_pages, scan.pages_scanned
                        ),
                    );
                }
                if dropped_now > 0 {
                    self.push_log(
                        "info",
                        format!(
                            "检测到新掉落 {dropped_now} 张 Steam 集换式卡牌！将在 60s 后加快复查"
                        ),
                    );
                }
                Ok(scan)
            }
            Err(err) => {
                let was_cancelled = cancel.as_deref().is_some_and(|f| f.load(Ordering::Relaxed));
                if let Ok(mut snap) = self.inner.snapshot.lock() {
                    snap.scanning = false;
                    if !was_cancelled {
                        snap.last_error = Some(err.clone());
                    }
                }
                if !was_cancelled {
                    self.push_log("error", format!("扫描徽章失败：{err}"));
                }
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
        let finished = Arc::new((Mutex::new(false), Condvar::new()));
        let stop_bg = Arc::clone(&stop_flag);
        let finished_bg = Arc::clone(&finished);
        let farmer = self.clone();

        if let Ok(mut summary) = self.inner.completed_summary.lock() {
            *summary = None;
        }
        if let Ok(mut snap) = self.inner.snapshot.lock() {
            snap.running = true;
            snap.last_error = None;
            snap.cards_dropped_session = 0;
            snap.dropped_by_app.clear();
            snap.next_check_secs = None;
        }

        let handle = thread::Builder::new()
            .name("baozi-card-farmer".to_string())
            .spawn(move || {
                farmer.run_farming_loop(stop_bg, finished_bg);
            })
            .map_err(|e| format!("无法启动挂卡调度线程：{e}"))?;

        *rt_guard = Some(FarmerRuntime {
            stop_flag,
            finished,
            handle: Some(handle),
        });
        Ok(())
    }

    /// Stops all active local Steam game-idling workers gracefully without ever deadlocking.
    pub fn stop(&self) {
        let runtime = {
            let mut rt_guard = self.inner.runtime.lock().unwrap();
            rt_guard.take()
        };
        if let Some(mut rt) = runtime {
            rt.stop_flag.store(true, Ordering::Relaxed);
            let (lock, cvar) = &*rt.finished;
            let exited_in_time = {
                let mut done = lock.lock().unwrap();
                let deadline = Instant::now() + Duration::from_secs(4);
                while !*done {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    let (guard, _) = cvar.wait_timeout(done, rem).unwrap();
                    done = guard;
                }
                *done
            };
            if exited_in_time {
                if let Some(h) = rt.handle.take() {
                    let _ = h.join();
                }
            } else {
                // Fallback: force-stop any remaining workers immediately even if an OS call stalled
                if let Ok(mut pool) = self.inner.pool.lock() {
                    let stopped = pool.stop_all();
                    if !stopped.is_empty() {
                        self.push_log(
                            "warn",
                            format!("调度线程响应超时，已强制清理 {} 个本地挂卡进程", stopped.len()),
                        );
                    }
                }
            }
        } else if let Ok(mut pool) = self.inner.pool.lock() {
            let _ = pool.stop_all();
        }
        if let Ok(mut snap) = self.inner.snapshot.lock() {
            snap.running = false;
            snap.scanning = false;
            snap.active_app_ids.clear();
            snap.next_check_secs = None;
        }
    }

    fn run_farming_loop(
        &self,
        stop_flag: Arc<AtomicBool>,
        finished: Arc<(Mutex<bool>, Condvar)>,
    ) {
        let session_started_at = Instant::now();
        let mut finish_reason = FarmingFinishReason::StoppedByUser;
        let mut notified_smart_single = false;
        let mut consecutive_steam_missing: u8 = 0;
        let mut last_steam_probe = Instant::now() - Duration::from_secs(30);

        self.push_log("info", "原生自动挂卡已启动（直连本地 Steam 客户端，零 ASF 依赖）");

        // Initialize shared session tracking so both periodic and manual badge scans
        // update drop counts atomically without double-counting or false drops.
        if let Ok(mut tracking) = self.inner.session_tracking.lock() {
            *tracking = SessionTracking {
                active: true,
                ..SessionTracking::default()
            };
            if let Ok(snap) = self.inner.snapshot.lock() {
                for g in &snap.games {
                    tracking.game_names.insert(g.app_id, g.name.clone());
                    if !g.manual {
                        tracking.prev_cards_by_app.insert(g.app_id, g.cards_remaining);
                    }
                }
            }
        }

        // Initial badge scan if session is configured (idled_apps is empty so this seeds
        // a clean baseline without counting pre-session changes as drops).
        let has_session = self.inner.settings.lock().unwrap().session.is_configured();
        if has_session && !stop_flag.load(Ordering::Relaxed) {
            let _ = self.scan_badges_blocking_cancellable(Some(Arc::clone(&stop_flag)));
        }

        let mut last_scan = Instant::now();

        while !stop_flag.load(Ordering::Relaxed) {
            // Probe Steam running state every 15s and require 2 consecutive false checks so a
            // transient tasklist hiccup never falsely aborts multi-game farming.
            if last_steam_probe.elapsed() >= Duration::from_secs(15) {
                last_steam_probe = Instant::now();
                if crate::accounts::is_steam_running() {
                    consecutive_steam_missing = 0;
                } else {
                    consecutive_steam_missing = consecutive_steam_missing.saturating_add(1);
                    if consecutive_steam_missing >= 2 {
                        self.push_log("warn", "检测到本地 Steam 客户端已退出，已自动停止挂卡");
                        finish_reason = FarmingFinishReason::SteamExited;
                        break;
                    }
                    // Quick second check after 1s before declaring Steam exited
                    last_steam_probe = Instant::now() - Duration::from_secs(14);
                }
            }

            let (settings, steam_dir) = {
                let s = self.inner.settings.lock().unwrap().clone();
                let d = self.inner.steam_dir.lock().unwrap().clone();
                (s, d)
            };

            let current_games_for_interval = self.inner.snapshot.lock().unwrap().games.clone();
            let fast_recheck = self
                .inner
                .session_tracking
                .lock()
                .map(|t| t.fast_recheck_pending)
                .unwrap_or(false);
            let check_interval = Duration::from_secs(effective_check_interval_secs(
                &settings,
                &current_games_for_interval,
                fast_recheck,
            ));

            if settings.session.is_configured() && last_scan.elapsed() >= check_interval {
                let _ = self.scan_badges_blocking_cancellable(Some(Arc::clone(&stop_flag)));
                last_scan = Instant::now();
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
            }

            let games = self.inner.snapshot.lock().unwrap().games.clone();
            if let Ok(mut tracking) = self.inner.session_tracking.lock() {
                for g in &games {
                    tracking.game_names.insert(g.app_id, g.name.clone());
                }
            }
            let desired = select_apps_to_idle(
                &games,
                &settings.blacklist_app_ids,
                settings.strategy,
                settings.max_concurrent,
            );

            if desired.is_empty() {
                let stopped = self.inner.pool.lock().unwrap().stop_all();
                if !stopped.is_empty() {
                    self.push_log("info", "已停止全部挂卡进程");
                }
                self.push_log("info", "队列中已无剩余可掉落卡片的游戏，自动挂卡已完成并停止");
                finish_reason = FarmingFinishReason::AllCompleted;
                break;
            }

            if settings.strategy == FarmingStrategy::Smart {
                let has_under_two = games.iter().any(|g| {
                    !g.manual
                        && !settings.blacklist_app_ids.contains(&g.app_id)
                        && g.cards_remaining > 0
                        && g.hours_played < REFUND_THRESHOLD_HOURS
                });
                let ready_count = games
                    .iter()
                    .filter(|g| {
                        !g.manual
                            && !settings.blacklist_app_ids.contains(&g.app_id)
                            && g.cards_remaining > 0
                    })
                    .count();
                if !has_under_two && ready_count > 1 && desired.len() == 1 && !notified_smart_single
                {
                    notified_smart_single = true;
                    self.push_log(
                        "info",
                        "所有待掉卡游戏均已满 2 小时，智能模式自动切换为逐个单挂以加快掉卡（如需多开齐挂可在「设置」切换策略）",
                    );
                } else if has_under_two {
                    notified_smart_single = false;
                }
            }

            let sync_res = {
                let mut pool = self.inner.pool.lock().unwrap();
                let res = pool.sync_apps(&desired, steam_dir.as_deref(), &stop_flag);
                let alive = pool.running_app_ids();
                (res, alive)
            };

            match sync_res {
                (Ok(report), alive) => {
                    let started_names: Vec<(u32, String)> =
                        if let Ok(mut tracking) = self.inner.session_tracking.lock() {
                            for &app_id in &report.started {
                                tracking.idled_apps.insert(app_id);
                            }
                            for &app_id in &alive {
                                tracking.idled_apps.insert(app_id);
                            }
                            report
                                .started
                                .iter()
                                .map(|&app_id| {
                                    let name = tracking
                                        .game_names
                                        .get(&app_id)
                                        .cloned()
                                        .unwrap_or_else(|| "未知游戏".to_string());
                                    (app_id, name)
                                })
                                .collect()
                        } else {
                            report
                                .started
                                .iter()
                                .map(|&app_id| (app_id, "未知游戏".to_string()))
                                .collect()
                        };
                    for (app_id, name) in started_names {
                        self.push_log("info", format!("开始模拟运行：{name} (AppID {app_id})"));
                    }
                    for app_id in report.stopped {
                        self.push_log("info", format!("已停止运行：AppID {app_id}"));
                    }
                    let mut last_spawn_err = None;
                    for (app_id, err) in report.failed {
                        self.push_log("error", format!("AppID {app_id} 挂卡进程启动失败：{err}"));
                        last_spawn_err = Some(err);
                    }
                    if let Ok(mut snap) = self.inner.snapshot.lock() {
                        snap.active_app_ids = alive;
                        snap.last_error = last_spawn_err;
                    }
                }
                (Err(err), alive) => {
                    self.push_log("error", format!("挂卡进程启动失败：{err}"));
                    if let Ok(mut snap) = self.inner.snapshot.lock() {
                        snap.last_error = Some(err);
                        snap.active_app_ids = alive;
                    }
                }
            }

            // Sleep in short ticks so stop/settings updates stay responsive and dead workers
            // are detected & restarted immediately.
            for _ in 0..10 {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                let (alive, dead) = {
                    let mut pool = self.inner.pool.lock().unwrap();
                    pool.poll_running_app_ids()
                };
                if !dead.is_empty() {
                    let ids_str = dead
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.push_log(
                        "warn",
                        format!("检测到挂卡进程意外退出（AppID {ids_str}），正在自动重新拉起"),
                    );
                    if let Ok(mut snap) = self.inner.snapshot.lock() {
                        snap.active_app_ids = alive;
                    }
                    break;
                }
                if settings.session.is_configured() {
                    let elapsed = last_scan.elapsed();
                    if elapsed >= check_interval {
                        if let Ok(mut snap) = self.inner.snapshot.lock() {
                            snap.next_check_secs = None;
                            snap.active_app_ids = alive;
                        }
                        break;
                    }
                    let rem = check_interval.saturating_sub(elapsed).as_secs().max(1);
                    if let Ok(mut snap) = self.inner.snapshot.lock() {
                        snap.next_check_secs = Some(rem);
                        snap.active_app_ids = alive;
                    }
                } else if let Ok(mut snap) = self.inner.snapshot.lock() {
                    snap.next_check_secs = None;
                    snap.active_app_ids = alive;
                }
                thread::sleep(Duration::from_millis(500));
            }
        }

        let stopped = self.inner.pool.lock().unwrap().stop_all();
        if !stopped.is_empty() {
            self.push_log(
                "info",
                format!("已优雅退出 {} 个本地挂卡进程", stopped.len()),
            );
        }

        let (dropped_by_app, idled_apps_count, game_names) =
            if let Ok(mut tracking) = self.inner.session_tracking.lock() {
                tracking.active = false;
                tracking.fast_recheck_pending = false;
                (
                    tracking.dropped_by_app.clone(),
                    tracking.idled_apps.len(),
                    tracking.game_names.clone(),
                )
            } else {
                (HashMap::new(), 0, HashMap::new())
            };

        let (cards_dropped, remaining_cards) = {
            let mut snap = self.inner.snapshot.lock().unwrap();
            let dropped = snap.cards_dropped_session;
            let remaining = snap.total_cards_remaining;
            snap.running = false;
            snap.scanning = false;
            snap.active_app_ids.clear();
            snap.next_check_secs = None;
            (dropped, remaining)
        };

        if cards_dropped > 0 {
            let session_id = {
                let mut seq = self.inner.session_seq.lock().unwrap();
                let cur = *seq;
                *seq += 1;
                cur
            };
            let mut dropped_games: Vec<FarmingDroppedGame> = dropped_by_app
                .into_iter()
                .filter(|&(_, count)| count > 0)
                .map(|(app_id, count)| FarmingDroppedGame {
                    app_id,
                    name: game_names
                        .get(&app_id)
                        .cloned()
                        .unwrap_or_else(|| format!("App {app_id}")),
                    cards_dropped: count,
                })
                .collect();
            dropped_games.sort_by(|a, b| {
                b.cards_dropped
                    .cmp(&a.cards_dropped)
                    .then_with(|| a.app_id.cmp(&b.app_id))
            });
            let summary = FarmingSessionSummary {
                session_id,
                cards_dropped,
                duration_secs: session_started_at.elapsed().as_secs(),
                remaining_cards,
                games_idled_count: idled_apps_count,
                dropped_games,
                finish_reason,
            };
            if let Ok(mut guard) = self.inner.completed_summary.lock() {
                *guard = Some(summary);
            }
        }

        if let Ok(mut rt_guard) = self.inner.runtime.lock()
            && rt_guard
                .as_ref()
                .is_some_and(|rt| Arc::ptr_eq(&rt.stop_flag, &stop_flag))
        {
            *rt_guard = None;
        }

        let (lock, cvar) = &*finished;
        if let Ok(mut done) = lock.lock() {
            *done = true;
            cvar.notify_all();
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

    #[test]
    fn eligible_card_count_excludes_blacklisted_and_manual_games() {
        let mut games = vec![game(100, 3, 2.5), game(200, 4, 1.0)];
        games.push(BadgeGame {
            app_id: 300,
            name: "Manual".into(),
            cards_remaining: 2,
            hours_played: 0.0,
            manual: true,
        });
        assert_eq!(count_eligible_remaining_cards(&games, &[200]), 3);
        assert_eq!(count_eligible_remaining_cards(&games, &[]), 7);
    }

    #[test]
    fn reconcile_scan_drops_only_counts_idled_apps_and_never_double_counts() {
        let mut prev = HashMap::from([(100, 3), (200, 4)]);
        let mut dropped = HashMap::new();
        let mut names = HashMap::new();
        let idled = HashSet::from([100]);

        // App 100 (idled) dropped 1 card; App 200 (not idled) disappeared (e.g. refunded)
        let first_delta = reconcile_scan_drops(
            &mut prev,
            &mut dropped,
            &mut names,
            &idled,
            &[game(100, 2, 3.0)],
        );
        assert_eq!(first_delta, 1);
        assert_eq!(dropped.get(&100), Some(&1));
        assert_eq!(dropped.get(&200), None);

        // Second scan with same data must report 0 (no double-counting)
        let second_delta = reconcile_scan_drops(
            &mut prev,
            &mut dropped,
            &mut names,
            &idled,
            &[game(100, 2, 3.1)],
        );
        assert_eq!(second_delta, 0);
        assert_eq!(dropped.get(&100), Some(&1));
    }

    #[test]
    fn farmer_stop_is_idempotent_and_clears_running_state() {
        let farmer = CardFarmer::new();
        farmer.stop();
        let snap = farmer.snapshot();
        assert!(!snap.running);
        assert!(!snap.scanning);
        assert!(snap.active_app_ids.is_empty());
        assert!(snap.next_check_secs.is_none());
        assert!(farmer.take_completed_summary().is_none());
    }
}
