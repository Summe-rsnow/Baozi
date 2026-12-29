//! Background card-farming scheduler loop and poison-safe state coordination.

mod loop_worker;
mod verify;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;

use super::badges::{BadgeGame, BadgeScanResult, fetch_card_drop_games_cancellable};
use super::idler::IdlerPool;
use super::strategy::{
    FarmingLogEntry, FarmingSessionSummary, FarmingSettings, FarmingSnapshot,
    count_eligible_remaining_cards, merge_scanned_and_manual_games, reconcile_scan_drops,
};

const MAX_FARMING_LOG_LINES: usize = 300;
const DROP_FLUSH_WAIT_MS: u64 = 3000;
const DROP_FLUSH_MIN_IDLE_SECS: u64 = 60;
const MAX_DIRECT_GAMECARD_CHECKS: usize = 3;

pub(crate) fn is_session_expired_error(err: &str) -> bool {
    err.contains("已过期") || err.contains("未登录")
}

fn lock_or_recover<'a, T>(mutex: &'a Mutex<T>, label: &str) -> MutexGuard<'a, T> {
    mutex.lock().unwrap_or_else(|poisoned| {
        log::warn!("recovering poisoned mutex `{label}` in card farmer");
        poisoned.into_inner()
    })
}

fn wait_timeout_or_recover<'a, T>(
    cvar: &Condvar,
    guard: MutexGuard<'a, T>,
    dur: Duration,
    label: &str,
) -> MutexGuard<'a, T> {
    match cvar.wait_timeout(guard, dur) {
        Ok((g, _)) => g,
        Err(poisoned) => {
            log::warn!("recovering poisoned condvar mutex `{label}` in card farmer");
            poisoned.into_inner().0
        }
    }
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

pub(super) struct CardFarmerInner {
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
    upstream_proxy: Mutex<String>,
}

/// Thread-safe handle to Baozi's native local Steam card farming engine.
#[derive(Clone)]
pub struct CardFarmer {
    pub(super) inner: Arc<CardFarmerInner>,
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
                upstream_proxy: Mutex::new(String::new()),
            }),
        }
    }

    #[cfg(test)]
    pub(super) fn poison_log_seq_for_test(&self) {
        let inner = Arc::clone(&self.inner);
        let _ = thread::spawn(move || {
            let _guard = inner.log_seq.lock().expect("lock for test poison");
            panic!("intentional test panic to poison log_seq mutex");
        })
        .join();
    }

    /// Takes the latest completed session summary (produced only when `cards_dropped > 0`).
    pub fn take_completed_summary(&self) -> Option<FarmingSessionSummary> {
        lock_or_recover(&self.inner.completed_summary, "completed_summary").take()
    }

    pub fn push_log(&self, level: &str, message: impl Into<String>) {
        let id = {
            let mut seq = lock_or_recover(&self.inner.log_seq, "log_seq");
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
        let mut logs = lock_or_recover(&self.inner.logs, "logs");
        if logs.len() >= MAX_FARMING_LOG_LINES {
            logs.pop_front();
        }
        logs.push_back(entry);
    }

    pub fn recent_logs(&self) -> Vec<FarmingLogEntry> {
        lock_or_recover(&self.inner.logs, "logs")
            .iter()
            .cloned()
            .collect()
    }

    pub fn clear_logs(&self) {
        lock_or_recover(&self.inner.logs, "logs").clear();
    }

    pub fn snapshot(&self) -> FarmingSnapshot {
        lock_or_recover(&self.inner.snapshot, "snapshot").clone()
    }

    /// Syncs settings, Steam path, and DoH URL into the farmer engine (including live manual AppIDs).
    pub fn sync_config(
        &self,
        settings: FarmingSettings,
        steam_dir: Option<PathBuf>,
        upstream_proxy: String,
    ) {
        let manual_ids = settings.manual_app_ids.clone();
        let blacklist = settings.blacklist_app_ids.clone();
        let session_changed = {
            let mut guard = lock_or_recover(&self.inner.settings, "settings");
            let changed = guard.session.steam_login_secure != settings.session.steam_login_secure;
            *guard = settings;
            changed
        };
        *lock_or_recover(&self.inner.steam_dir, "steam_dir") = steam_dir;
        *lock_or_recover(&self.inner.upstream_proxy, "upstream_proxy") = upstream_proxy;

        let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
        if session_changed {
            snap.session_expired = false;
            snap.last_error = None;
        }
        let scanned_only: Vec<BadgeGame> =
            snap.games.iter().filter(|g| !g.manual).cloned().collect();
        snap.games = merge_scanned_and_manual_games(scanned_only, &manual_ids);
        snap.total_cards_remaining = count_eligible_remaining_cards(&snap.games, &blacklist);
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
        let (settings, upstream_proxy) = {
            let s = lock_or_recover(&self.inner.settings, "settings").clone();
            let u = lock_or_recover(&self.inner.upstream_proxy, "upstream_proxy").clone();
            (s, u)
        };

        {
            let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
            snap.scanning = true;
            snap.next_check_secs = None;
            snap.last_error = None;
        }
        self.push_log("info", "正在扫描 Steam 徽章掉卡进度…");

        let result =
            fetch_card_drop_games_cancellable(&settings.session, &upstream_proxy, cancel.clone());

        match result {
            Ok(scan) => {
                let merged =
                    merge_scanned_and_manual_games(scan.games.clone(), &settings.manual_app_ids);
                let total_cards =
                    count_eligible_remaining_cards(&merged, &settings.blacklist_app_ids);
                let count_games = scan
                    .games
                    .iter()
                    .filter(|g| !settings.blacklist_app_ids.contains(&g.app_id))
                    .count();
                let now_str = Local::now().format("%H:%M:%S").to_string();

                let (dropped_now, dropped_map_snapshot) = {
                    let mut tracking =
                        lock_or_recover(&self.inner.session_tracking, "session_tracking");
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
                };

                {
                    let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
                    snap.scanning = false;
                    snap.session_expired = false;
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
                let expired = is_session_expired_error(&err);
                {
                    let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
                    snap.scanning = false;
                    if !was_cancelled {
                        if expired {
                            snap.session_expired = true;
                        }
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
        let mut rt_guard = lock_or_recover(&self.inner.runtime, "runtime");
        if rt_guard.is_some() {
            return Ok(());
        }

        let settings = lock_or_recover(&self.inner.settings, "settings").clone();
        let current_games = lock_or_recover(&self.inner.snapshot, "snapshot")
            .games
            .clone();
        let has_manual = !settings.manual_app_ids.is_empty();
        let has_session = settings.session.is_configured();

        if !has_session && !has_manual && current_games.is_empty() {
            return Err(
                "暂无待挂卡游戏：请先添加游戏 AppID，或在开启加速后打开 Steam 自动同步队列"
                    .to_string(),
            );
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let finished = Arc::new((Mutex::new(false), Condvar::new()));
        let stop_bg = Arc::clone(&stop_flag);
        let finished_bg = Arc::clone(&finished);
        let farmer = self.clone();

        *lock_or_recover(&self.inner.completed_summary, "completed_summary") = None;
        {
            let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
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
        let runtime = lock_or_recover(&self.inner.runtime, "runtime").take();
        if let Some(mut rt) = runtime {
            rt.stop_flag.store(true, Ordering::Relaxed);
            let (lock, cvar) = &*rt.finished;
            let exited_in_time = {
                let mut done = lock_or_recover(lock, "farmer_finished");
                let deadline = Instant::now() + Duration::from_secs(4);
                while !*done {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    done = wait_timeout_or_recover(cvar, done, rem, "farmer_finished");
                }
                *done
            };
            if exited_in_time {
                if let Some(h) = rt.handle.take() {
                    let _ = h.join();
                }
            } else {
                // Fallback: force-stop any remaining workers immediately even if an OS call stalled
                let stopped = lock_or_recover(&self.inner.pool, "pool").stop_all();
                if !stopped.is_empty() {
                    self.push_log(
                        "warn",
                        format!(
                            "调度线程响应超时，已强制清理 {} 个本地挂卡进程",
                            stopped.len()
                        ),
                    );
                }
            }
        } else {
            let _ = lock_or_recover(&self.inner.pool, "pool").stop_all();
        }
        let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
        snap.running = false;
        snap.scanning = false;
        snap.active_app_ids.clear();
        snap.next_check_secs = None;
    }
}
