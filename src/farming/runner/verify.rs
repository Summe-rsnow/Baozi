//! Targeted per-game `/gamecards/<appid>/` verification for low-latency card drop detection.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::Local;

use super::super::badges::fetch_single_game_drops_cancellable;
use super::super::strategy::{
    FarmingSettings, SingleGameDropUpdate, count_eligible_remaining_cards,
    reconcile_single_game_drop,
};
use super::{CardFarmer, SessionTracking, is_session_expired_error, lock_or_recover};

impl CardFarmer {
    /// Verifies 1..=3 active games directly against `/profiles/<id64>/gamecards/<appid>/?l=english`
    /// for real-time, low-request drop accuracy. Returns `true` if every active game returned a
    /// definitive drop count, or `false` to fall back to a full `/badges/` scan.
    pub(super) fn verify_active_games_via_gamecards(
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
