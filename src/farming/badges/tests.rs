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

#[test]
fn parses_real_steam_badges_html_with_nested_badge_row_overlay_and_inner() {
    // Real Steam /badges/ HTML always nests `badge_row_overlay` and `badge_row_inner`
    // inside `badge_row is_link`. Splitting naively on `class="badge_row` would separate
    // the AppID href from the drops count and silently drop the game.
    let real_steam_html = r#"
<div class="badges_sheet">
  <div class="badge_row is_link">
    <a class="badge_row_overlay" href="https://steamcommunity.com/profiles/76561198000000001/gamecards/1091500/"></a>
    <div class="badge_row_inner">
      <div class="badge_title_row">
        <div class="badge_title_stats">
          <div class="badge_title_stats_drops">
            <span class="progress_info_bold">3 card drops remaining</span>
          </div>
          <div class="badge_title_stats_playtime">45 mins on record</div>
        </div>
        <div class="badge_title">Cyberpunk 2077 <span class="badge_view_details">View details</span></div>
      </div>
    </div>
  </div>
  <div class="badge_row is_link">
    <a class="badge_row_overlay" href="https://steamcommunity.com/profiles/76561198000000001/gamecards/292030/"></a>
    <div class="badge_row_inner">
      <div class="badge_title_stats_drops">
        <span class="progress_info_bold">No card drops remaining</span>
      </div>
      <div class="badge_title">The Witcher 3</div>
    </div>
  </div>
</div>
"#;
    let parsed = parse_badges_html(real_steam_html);
    assert!(!parsed.login_required);
    assert_eq!(parsed.games.len(), 1);
    assert_eq!(parsed.games[0].app_id, 1091500);
    assert_eq!(parsed.games[0].name, "Cyberpunk 2077");
    assert_eq!(parsed.games[0].cards_remaining, 3);
    assert!((parsed.games[0].hours_played - 0.75).abs() < 0.01);
}

#[test]
fn parses_single_gamecard_html_remaining_zero_login_and_error() {
    let active_html = r#"
<div class="badge_detail_tasks">
  <div class="badge_title">Hollow Knight</div>
  <div class="badge_title_stats_playtime">1.5 hrs on record</div>
  <div class="gamecards_inventorylink"><span class="progress_info_bold">2 card drops remaining</span></div>
</div>
"#;
    let p1 = parse_gamecard_html(active_html, 367520);
    assert!(!p1.login_required);
    assert_eq!(p1.cards_remaining, Some(2));
    assert_eq!(p1.name.as_deref(), Some("Hollow Knight"));
    assert!((p1.hours_played.unwrap() - 1.5).abs() < 0.01);

    let done_html = r#"
<div class="badge_detail_tasks">
  <div class="badge_title">Hollow Knight</div>
  <div class="badge_title_stats_playtime">3.2 hrs on record</div>
  <span class="progress_info_bold">No card drops remaining</span>
</div>
"#;
    let p2 = parse_gamecard_html(done_html, 367520);
    assert!(!p2.login_required);
    assert_eq!(p2.cards_remaining, Some(0));

    let login_html = r#"<form id="loginForm" action="/login/"></form>"#;
    let p3 = parse_gamecard_html(login_html, 367520);
    assert!(p3.login_required);
    assert_eq!(p3.cards_remaining, None);

    let error_html = r#"<html><body>Sorry! An error was encountered while processing your request: You've made too many requests recently.</body></html>"#;
    let p4 = parse_gamecard_html(error_html, 367520);
    assert!(!p4.login_required);
    assert_eq!(p4.cards_remaining, None);
}

#[test]
fn badge_redirect_parser_accepts_same_origin_https_and_rejects_unsafe_targets() {
    assert_eq!(
        http::extract_path_and_query("/profiles/76561198000000001/badges/?p=2").unwrap(),
        "/profiles/76561198000000001/badges/?p=2"
    );
    assert_eq!(
        http::extract_path_and_query("https://steamcommunity.com/my/badges/?l=english").unwrap(),
        "/my/badges/?l=english"
    );
    assert_eq!(
        http::extract_path_and_query("badges/?p=3").unwrap(),
        "/badges/?p=3"
    );

    for bad in [
        "",
        "//evil.com/badges/",
        "https://evil.com/badges/",
        "http://steamcommunity.com/my/badges/",
        "https://steamcommunity.com:8443/my/badges/",
        "https://user:pass@steamcommunity.com/my/badges/",
        "javascript:alert(1)",
        "/\\evil.com/badges/",
    ] {
        assert!(
            http::extract_path_and_query(bad).is_err(),
            "must reject unsafe redirect `{bad}`"
        );
    }
}
