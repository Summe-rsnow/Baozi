//! Background scheduler loop managing Steam probes, drop flushes, worker syncing, and session summaries.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::super::strategy::{
    FarmingDroppedGame, FarmingFinishReason, FarmingSessionSummary, FarmingStrategy,
    REFUND_THRESHOLD_HOURS, effective_check_interval_secs, select_apps_to_idle,
};
use super::{
    CardFarmer, DROP_FLUSH_MIN_IDLE_SECS, DROP_FLUSH_WAIT_MS, MAX_DIRECT_GAMECARD_CHECKS,
    SessionTracking, lock_or_recover,
};

impl CardFarmer {
    pub(super) fn run_farming_loop(
        &self,
        stop_flag: Arc<AtomicBool>,
        finished: Arc<(Mutex<bool>, Condvar)>,
    ) {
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
}
