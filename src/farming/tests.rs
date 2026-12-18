use std::collections::{HashMap, HashSet};

use super::strategy::{SingleGameDropUpdate, reconcile_single_game_drop};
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

#[test]
fn farmer_recovers_cleanly_from_poisoned_mutex() {
    let farmer = CardFarmer::new();
    farmer.poison_log_seq_for_test();
    farmer.push_log("info", "survived poisoned mutex");
    let logs = farmer.recent_logs();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].message, "survived poisoned mutex");
}

#[test]
fn reconcile_single_game_drop_tracks_drops_and_removes_finished_game() {
    let mut prev = HashMap::from([(730, 3), (620, 2)]);
    let mut dropped = HashMap::new();
    let mut names = HashMap::from([(730, "CS2".to_string())]);
    let idled = HashSet::from([730]);
    let mut games = vec![game(730, 3, 2.1), game(620, 2, 1.0)];

    // 730 drops 1 card (3 -> 2) and playtime increases
    let d1 = reconcile_single_game_drop(
        &mut prev,
        &mut dropped,
        &mut names,
        &idled,
        &mut games,
        SingleGameDropUpdate {
            app_id: 730,
            cards_remaining: 2,
            hours_played: Some(2.6),
            name: Some("Counter-Strike 2"),
        },
    );
    assert_eq!(d1, 1);
    assert_eq!(dropped.get(&730), Some(&1));
    assert_eq!(games.len(), 2);
    assert_eq!(games[0].cards_remaining, 2);
    assert!((games[0].hours_played - 2.6).abs() < 0.01);
    assert_eq!(games[0].name, "Counter-Strike 2");

    // 730 finishes remaining 2 cards (2 -> 0) and is removed from queue immediately
    let d2 = reconcile_single_game_drop(
        &mut prev,
        &mut dropped,
        &mut names,
        &idled,
        &mut games,
        SingleGameDropUpdate {
            app_id: 730,
            cards_remaining: 0,
            hours_played: Some(3.4),
            name: None,
        },
    );
    assert_eq!(d2, 2);
    assert_eq!(dropped.get(&730), Some(&3));
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].app_id, 620);
    assert!(!prev.contains_key(&730));
}
