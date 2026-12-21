//! Background card-farming scheduler loop and poison-safe state coordination.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;

use super::badges::{
    BadgeGame, BadgeScanResult, fetch_card_drop_games_cancellable,
    fetch_single_game_drops_cancellable,
};
use super::idler::IdlerPool;
use super::strategy::{
    FarmingDroppedGame, FarmingFinishReason, FarmingLogEntry, FarmingSessionSummary,
    FarmingSettings, FarmingSnapshot, FarmingStrategy, REFUND_THRESHOLD_HOURS,
    SingleGameDropUpdate, count_eligible_remaining_cards, effective_check_interval_secs,
    merge_scanned_and_manual_games, reconcile_scan_drops, reconcile_single_game_drop,
    select_apps_to_idle,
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

    fn run_farming_loop(&self, stop_flag: Arc<AtomicBool>, finished: Arc<(Mutex<bool>, Condvar)>) {
        let session_started_at = Instant::now();
        let mut finish_reason = FarmingFinishReason::StoppedByUser;
        let mut notified_smart_single = false;
        let mut consecutive_steam_missing: u8 = 0;
        let mut last_steam_probe = Instant::now() - Duration::from_secs(30);

        self.push_log(
            "info",
            "原生自动挂卡已启动（直连本地 Steam 客户端，零 ASF 依赖）",
        );

        // Initialize shared session tracking so both periodic and manual badge scans
        // update drop counts atomically without double-counting or false drops.
        {
            let mut tracking = lock_or_recover(&self.inner.session_tracking, "session_tracking");
            *tracking = SessionTracking {
                active: true,
                ..SessionTracking::default()
            };
            let snap = lock_or_recover(&self.inner.snapshot, "snapshot");
            for g in &snap.games {
                tracking.game_names.insert(g.app_id, g.name.clone());
                if !g.manual {
                    tracking
                        .prev_cards_by_app
                        .insert(g.app_id, g.cards_remaining);
                }
            }
        }

        // Initial badge scan if session is configured (idled_apps is empty so this seeds
        // a clean baseline without counting pre-session changes as drops).
        let has_session = lock_or_recover(&self.inner.settings, "settings")
            .session
            .is_configured();
        if has_session && !stop_flag.load(Ordering::Relaxed) {
            let _ = self.scan_badges_blocking_cancellable(Some(Arc::clone(&stop_flag)));
        }

        let mut last_scan = Instant::now();
        let mut idle_started_at: Option<Instant> = None;
        let mut targeted_checks_since_full: u32 = 0;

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
                let s = lock_or_recover(&self.inner.settings, "settings").clone();
                let d = lock_or_recover(&self.inner.steam_dir, "steam_dir").clone();
                (s, d)
            };

            let current_games_for_interval = lock_or_recover(&self.inner.snapshot, "snapshot")
                .games
                .clone();
            let fast_recheck = lock_or_recover(&self.inner.session_tracking, "session_tracking")
                .fast_recheck_pending;
            let check_interval = Duration::from_secs(effective_check_interval_secs(
                &settings,
                &current_games_for_interval,
                fast_recheck,
            ));

            if settings.session.is_configured() && last_scan.elapsed() >= check_interval {
                let active_non_manual: Vec<u32> = {
                    let snap = lock_or_recover(&self.inner.snapshot, "snapshot");
                    snap.active_app_ids
                        .iter()
                        .copied()
                        .filter(|id| {
                            snap.games
                                .iter()
                                .any(|g| g.app_id == *id && !g.manual && g.cards_remaining > 0)
                        })
                        .collect()
                };

                // ASF / Idle Master style drop-flush: briefly pause active idler workers and wait
                // 3s so Steam's backend commits playtime & flushes any buffered card drop before
                // we query `/gamecards/<appid>/` or `/badges/`.
                if !active_non_manual.is_empty()
                    && idle_started_at.is_some_and(|t| {
                        t.elapsed() >= Duration::from_secs(DROP_FLUSH_MIN_IDLE_SECS)
                    })
                {
                    let stopped = lock_or_recover(&self.inner.pool, "pool").stop_all();
                    if !stopped.is_empty() {
                        lock_or_recover(&self.inner.snapshot, "snapshot")
                            .active_app_ids
                            .clear();
                        idle_started_at = None;
                        self.push_log(
                            "info",
                            "短暂暂停挂卡 3s 以触发 Steam 掉卡结算，随后复查剩余卡片…",
                        );
                        let flush_deadline =
                            Instant::now() + Duration::from_millis(DROP_FLUSH_WAIT_MS);
                        while Instant::now() < flush_deadline && !stop_flag.load(Ordering::Relaxed)
                        {
                            thread::sleep(Duration::from_millis(150));
                        }
                    }
                }
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }

                // Prefer lightweight per-game `/gamecards/<appid>/?l=english` verification when
                // idling 1..=3 games; run a full `/badges/` scan every 3rd cycle or on fallback.
                let use_targeted = !active_non_manual.is_empty()
                    && active_non_manual.len() <= MAX_DIRECT_GAMECARD_CHECKS
                    && targeted_checks_since_full < 2;

                let targeted_ok = if use_targeted {
                    self.verify_active_games_via_gamecards(
                        &active_non_manual,
                        &settings,
                        &stop_flag,
                    )
                } else {
                    false
                };

                if targeted_ok {
                    targeted_checks_since_full += 1;
                } else if !stop_flag.load(Ordering::Relaxed) {
                    targeted_checks_since_full = 0;
                    let _ = self.scan_badges_blocking_cancellable(Some(Arc::clone(&stop_flag)));
                }
                last_scan = Instant::now();
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
            }

            let games = lock_or_recover(&self.inner.snapshot, "snapshot")
                .games
                .clone();
            {
                let mut tracking =
                    lock_or_recover(&self.inner.session_tracking, "session_tracking");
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
                let stopped = lock_or_recover(&self.inner.pool, "pool").stop_all();
                if !stopped.is_empty() {
                    self.push_log("info", "已停止全部挂卡进程");
                }
                self.push_log(
                    "info",
                    "队列中已无剩余可掉落卡片的游戏，自动挂卡已完成并停止",
                );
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
                let mut pool = lock_or_recover(&self.inner.pool, "pool");
                let res = pool.sync_apps(&desired, steam_dir.as_deref(), &stop_flag);
                let alive = pool.running_app_ids();
                (res, alive)
            };

            match sync_res {
                (Ok(report), alive) => {
                    let started_names: Vec<(u32, String)> = {
                        let mut tracking =
                            lock_or_recover(&self.inner.session_tracking, "session_tracking");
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
                    let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
                    if alive.is_empty() {
                        idle_started_at = None;
                    } else if idle_started_at.is_none() || !report.started.is_empty() {
                        idle_started_at = Some(Instant::now());
                    }
                    snap.active_app_ids = alive;
                    snap.last_error = last_spawn_err;
                }
                (Err(err), alive) => {
                    self.push_log("error", format!("挂卡进程启动失败：{err}"));
                    let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
                    snap.last_error = Some(err);
                    snap.active_app_ids = alive;
                }
            }

            // Sleep in short ticks so stop/settings updates stay responsive and dead workers
            // are detected & restarted immediately.
            for _ in 0..10 {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                let (alive, dead) = {
                    let mut pool = lock_or_recover(&self.inner.pool, "pool");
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
                    lock_or_recover(&self.inner.snapshot, "snapshot").active_app_ids = alive;
                    break;
                }
                if settings.session.is_configured() {
                    let elapsed = last_scan.elapsed();
                    if elapsed >= check_interval {
                        let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
                        snap.next_check_secs = None;
                        snap.active_app_ids = alive;
                        break;
                    }
                    let rem = check_interval.saturating_sub(elapsed).as_secs().max(1);
                    let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
                    snap.next_check_secs = Some(rem);
                    snap.active_app_ids = alive;
                } else {
                    let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
                    snap.next_check_secs = None;
                    snap.active_app_ids = alive;
                }
                thread::sleep(Duration::from_millis(500));
            }
        }

        let stopped = lock_or_recover(&self.inner.pool, "pool").stop_all();
        if !stopped.is_empty() {
            self.push_log(
                "info",
                format!("已优雅退出 {} 个本地挂卡进程", stopped.len()),
            );
        }

        let (dropped_by_app, idled_apps_count, game_names) = {
            let mut tracking = lock_or_recover(&self.inner.session_tracking, "session_tracking");
            tracking.active = false;
            tracking.fast_recheck_pending = false;
            (
                tracking.dropped_by_app.clone(),
                tracking.idled_apps.len(),
                tracking.game_names.clone(),
            )
        };

        let (cards_dropped, remaining_cards) = {
            let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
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
                let mut seq = lock_or_recover(&self.inner.session_seq, "session_seq");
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
            *lock_or_recover(&self.inner.completed_summary, "completed_summary") = Some(summary);
        }

        {
            let mut rt_guard = lock_or_recover(&self.inner.runtime, "runtime");
            if rt_guard
                .as_ref()
                .is_some_and(|rt| Arc::ptr_eq(&rt.stop_flag, &stop_flag))
            {
                *rt_guard = None;
            }
        }

        let (lock, cvar) = &*finished;
        let mut done = lock_or_recover(lock, "farmer_finished");
        *done = true;
        cvar.notify_all();
    }

    /// Verifies 1..=3 active games directly against `/profiles/<id64>/gamecards/<appid>/?l=english`
    /// for real-time, low-request drop accuracy. Returns `true` if every active game returned a
    /// definitive drop count, or `false` to fall back to a full `/badges/` scan.
    fn verify_active_games_via_gamecards(
        &self,
        app_ids: &[u32],
        settings: &FarmingSettings,
        stop_flag: &Arc<AtomicBool>,
    ) -> bool {
        let upstream_proxy = lock_or_recover(&self.inner.upstream_proxy, "upstream_proxy").clone();
        {
            let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
            snap.scanning = true;
            snap.next_check_secs = None;
        }

        let mut total_dropped_now = 0u32;
        let mut any_finished = false;
        let mut all_ok = true;

        for &app_id in app_ids {
            if stop_flag.load(Ordering::Relaxed) {
                all_ok = false;
                break;
            }
            match fetch_single_game_drops_cancellable(
                &settings.session,
                &upstream_proxy,
                app_id,
                Some(Arc::clone(stop_flag)),
            ) {
                Ok(parsed) => {
                    let Some(rem) = parsed.cards_remaining else {
                        all_ok = false;
                        break;
                    };
                    if rem == 0 {
                        any_finished = true;
                    }
                    let mut tracking =
                        lock_or_recover(&self.inner.session_tracking, "session_tracking");
                    let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
                    let SessionTracking {
                        prev_cards_by_app,
                        dropped_by_app,
                        idled_apps,
                        game_names,
                        ..
                    } = &mut *tracking;
                    let delta = reconcile_single_game_drop(
                        prev_cards_by_app,
                        dropped_by_app,
                        game_names,
                        idled_apps,
                        &mut snap.games,
                        SingleGameDropUpdate {
                            app_id,
                            cards_remaining: rem,
                            hours_played: parsed.hours_played,
                            name: parsed.name.as_deref(),
                        },
                    );
                    if delta > 0 {
                        total_dropped_now += delta;
                        snap.cards_dropped_session += delta;
                        snap.dropped_by_app = dropped_by_app.clone();
                    }
                    snap.total_cards_remaining =
                        count_eligible_remaining_cards(&snap.games, &settings.blacklist_app_ids);
                    snap.session_expired = false;
                    snap.last_error = None;
                    let game_label = game_names
                        .get(&app_id)
                        .cloned()
                        .unwrap_or_else(|| format!("App {app_id}"));
                    drop(snap);
                    drop(tracking);

                    if delta > 0 {
                        self.push_log(
                            "info",
                            format!(
                                "精准复查确认 {game_label} 新掉落 {delta} 张卡牌（剩余 {rem} 张）！"
                            ),
                        );
                    } else if rem == 0 {
                        self.push_log(
                            "info",
                            format!("精准复查确认 {game_label} 已无剩余可掉落卡片，切换下一款"),
                        );
                    }
                }
                Err(err) => {
                    if !stop_flag.load(Ordering::Relaxed) && is_session_expired_error(&err) {
                        let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
                        snap.session_expired = true;
                        snap.last_error = Some(err.clone());
                        drop(snap);
                        self.push_log("error", format!("精准复查失败：{err}"));
                        // Stop fallback full scan when session is definitively expired
                        lock_or_recover(&self.inner.snapshot, "snapshot").scanning = false;
                        return true;
                    }
                    all_ok = false;
                    break;
                }
            }
        }

        {
            let mut tracking = lock_or_recover(&self.inner.session_tracking, "session_tracking");
            tracking.fast_recheck_pending = total_dropped_now > 0;
        }
        {
            let mut snap = lock_or_recover(&self.inner.snapshot, "snapshot");
            snap.scanning = false;
            if all_ok {
                snap.last_scan_time = Some(Local::now().format("%H:%M:%S").to_string());
            }
        }

        if all_ok && any_finished {
            // If an active game finished, returning `true` immediately lets the scheduler
            // advance to the next game without waiting for a slow full multi-page scan.
            return true;
        }
        all_ok
    }
}
