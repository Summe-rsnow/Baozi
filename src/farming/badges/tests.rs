use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::*;

const SAMPLE_BADGES_HTML: &str = r#"
<div class="badges_sheet">
  <div class="badge_row is_link">
    <a class="badge_row_overlay" href="https://steamcommunity.com/profiles/76561198000000001/gamecards/730/"></a>
    <div class="badge_title">Counter-Strike &amp; Friends <span class="badge_view_details">View details</span></div>
    <div class="badge_title_stats_playtime">3.4 hrs on record</div>
    <div class="card_drop_info_body"><span class="progress_info_bold">3 card drops remaining</span></div>
  </div>
  <div class="badge_row is_link">
    <a class="badge_row_overlay" href="https://steamcommunity.com/profiles/76561198000000001/gamecards/620/"></a>
    <div class="badge_title">Portal 2 <span class="badge_view_details">View details</span></div>
    <div class="badge_title_stats_playtime">0.5 hrs on record</div>
    <div class="card_drop_info_body"><span class="progress_info_bold">1 card drop remaining</span></div>
  </div>
  <div class="badge_row is_link">
    <a class="badge_row_overlay" href="https://steamcommunity.com/profiles/76561198000000001/gamecards/440/"></a>
    <div class="badge_title">Team Fortress 2</div>
    <div class="card_drop_info_body"><span class="progress_info_bold">No card drops remaining</span></div>
  </div>
</div>
<a class="pagelink" href="?p=2">2</a>
<a class="pagelink" href="?p=3">3</a>
"#;

#[test]
fn parses_badges_html_drops_hours_and_pagination() {
    let parsed = parse_badges_html(SAMPLE_BADGES_HTML);
    assert!(!parsed.login_required);
    assert_eq!(parsed.max_page, 3);
    assert_eq!(parsed.games.len(), 2);

    assert_eq!(parsed.games[0].app_id, 730);
    assert_eq!(parsed.games[0].name, "Counter-Strike & Friends");
    assert_eq!(parsed.games[0].cards_remaining, 3);
    assert!((parsed.games[0].hours_played - 3.4).abs() < 0.01);

    assert_eq!(parsed.games[1].app_id, 620);
    assert_eq!(parsed.games[1].name, "Portal 2");
    assert_eq!(parsed.games[1].cards_remaining, 1);
    assert!((parsed.games[1].hours_played - 0.5).abs() < 0.01);
}

#[test]
fn parses_session_from_full_cookie_and_extracts_steam_id64() {
    let s = SteamWebSession::from_user_input(
        "Cookie: sessionid=abc123; steamLoginSecure=76561198000000020%7C%7CeyJ0eXAiOiJKV1QifQ",
        "",
    );
    assert!(s.is_configured());
    assert_eq!(s.session_id, "abc123");
    assert_eq!(
        s.steam_login_secure,
        "76561198000000020%7C%7CeyJ0eXAiOiJKV1QifQ"
    );
    assert_eq!(s.steam_id64().as_deref(), Some("76561198000000020"));
}

#[test]
fn parses_badges_html_simplified_and_traditional_chinese() {
    let html = r#"
<div class="badges_sheet">
  <div class="badge_row is_link">
    <a class="badge_row_overlay" href="https://steamcommunity.com/profiles/76561198000000001/gamecards/570/"></a>
    <div class="badge_title">Dota 2</div>
    <div class="badge_title_stats_playtime">已玩 12.5 小时</div>
    <div class="card_drop_info_body"><span class="progress_info_bold">剩余 4 张卡牌掉落</span></div>
  </div>
  <div class="badge_row is_link">
    <a class="badge_row_overlay" href="https://steamcommunity.com/profiles/76561198000000001/gamecards/400/"></a>
    <div class="badge_title">Portal</div>
    <div class="badge_title_stats_playtime">已遊玩 1.8 小時</div>
    <div class="card_drop_info_body"><span class="progress_info_bold">剩餘 2 張卡片掉落</span></div>
  </div>
</div>
"#;
    let parsed = parse_badges_html(html);
    assert_eq!(parsed.games.len(), 2);
    assert_eq!(parsed.games[0].app_id, 570);
    assert_eq!(parsed.games[0].cards_remaining, 4);
    assert!((parsed.games[0].hours_played - 12.5).abs() < 0.01);
    assert_eq!(parsed.games[1].app_id, 400);
    assert_eq!(parsed.games[1].cards_remaining, 2);
    assert!((parsed.games[1].hours_played - 1.8).abs() < 0.01);
}

#[test]
fn fetch_card_drop_games_cancellable_aborts_immediately_when_cancelled() {
    let session = SteamWebSession {
        steam_login_secure: "76561198000000020%7C%7Ctoken".into(),
        session_id: "sid".into(),
    };
    let cancel = Arc::new(AtomicBool::new(true));
    let err = fetch_card_drop_games_cancellable(
        &session,
        "https://dns.alidns.com/dns-query",
        Some(cancel),
    )
    .expect_err("pre-cancelled scan must abort immediately");
    assert_eq!(err, SCAN_CANCELLED_ERR);
}
