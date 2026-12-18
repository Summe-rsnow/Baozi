//! Steam Community `/badges/` HTML parser using precompiled static regexes.

use std::sync::LazyLock;

use regex_lite::Regex;

use super::{BadgeGame, BadgePageParsed, GameCardPageParsed};

static RE_APPID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:/gamecards/|steam://run/)(\d+)"#).expect("valid appid regex")
});
static RE_DROPS_EN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(\d+)\s+card\s+drops?\s+remaining"#).expect("valid drops en regex")
});
static RE_DROPS_ZH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:剩余|剩餘)\s*(\d+)\s*(?:张|張)"#).expect("valid drops zh regex")
});
static RE_NO_DROPS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:no\s+card\s+drops?\s+remaining|no\s+more\s+drops?\s+remaining|没有剩余卡牌掉落|无剩余卡牌掉落|無剩餘卡片掉落|沒有剩餘卡片掉落)"#)
        .expect("valid no-drops regex")
});
static RE_HOURS_EN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([\d,.]+)\s*hrs?\s+on\s+record"#).expect("valid hours en regex")
});
static RE_MINS_EN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([\d,.]+)\s*mins?\s+on\s+record"#).expect("valid mins en regex")
});
static RE_HOURS_ZH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"已(?:遊|游)?玩\s*([\d,.]+)\s*(?:小时|小時)"#).expect("valid hours zh regex")
});
static RE_MINS_ZH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"已(?:遊|游)?玩\s*([\d,.]+)\s*(?:分钟|分鐘)"#).expect("valid mins zh regex")
});
static RE_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<div\s+class="badge_title"[^>]*>(.*?)</div>"#).expect("valid title regex")
});
static RE_TAGS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<[^>]*>"#).expect("valid tags regex"));
static RE_PAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)[?&]p=(\d+)"#).expect("valid page regex"));

fn is_login_required_html(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    lower.contains("id=\"loginform\"")
        || lower.contains("data-featuretarget=\"login\"")
        || (lower.contains("/login/")
            && !lower.contains("badges_sheet")
            && !lower.contains("badge_detail_tasks")
            && !lower.contains("badge_card_set_cards"))
}

/// Splits `/badges/` HTML only on real `class="badge_row"` / `class="badge_row ..."` containers,
/// never splitting inside nested `class="badge_row_overlay"` or `class="badge_row_inner"` elements.
fn split_badge_rows(html: &str) -> Vec<&str> {
    const NEEDLE: &str = "class=\"badge_row";
    let bytes = html.as_bytes();
    let mut starts = Vec::new();
    let mut pos = 0usize;

    while let Some(rel) = html[pos..].find(NEEDLE) {
        let abs = pos + rel;
        let after = abs + NEEDLE.len();
        if let Some(&next_byte) = bytes.get(after)
            && (next_byte == b'"' || next_byte.is_ascii_whitespace())
        {
            starts.push(after);
        }
        pos = after;
    }

    let mut rows = Vec::with_capacity(starts.len());
    for (idx, &start) in starts.iter().enumerate() {
        let end = starts.get(idx + 1).copied().unwrap_or(html.len());
        rows.push(&html[start..end]);
    }
    rows
}

/// Parses a single Steam Community `/badges/` HTML page into games with remaining card drops.
pub fn parse_badges_html(html: &str) -> BadgePageParsed {
    let mut max_page = 1u32;
    for cap in RE_PAGE.captures_iter(html) {
        if let Ok(p) = cap[1].parse::<u32>() {
            max_page = max_page.max(p);
        }
    }

    let rows = split_badge_rows(html);
    if rows.is_empty() {
        return BadgePageParsed {
            games: Vec::new(),
            max_page,
            login_required: is_login_required_html(html),
        };
    }

    let mut games = Vec::new();
    for chunk in rows {
        let Some(app_cap) = RE_APPID.captures(chunk) else {
            continue;
        };
        let Ok(app_id) = app_cap[1].parse::<u32>() else {
            continue;
        };
        if app_id == 0 {
            continue;
        }

        let cards_remaining = RE_DROPS_EN
            .captures(chunk)
            .or_else(|| RE_DROPS_ZH.captures(chunk))
            .and_then(|c| c[1].parse::<u32>().ok())
            .unwrap_or(0);

        if cards_remaining == 0 {
            continue;
        }

        let hours_played = parse_hours_played(chunk).unwrap_or(0.0);

        let name = extract_badge_title(chunk).unwrap_or_else(|| format!("App {app_id}"));

        if !games.iter().any(|g: &BadgeGame| g.app_id == app_id) {
            games.push(BadgeGame {
                app_id,
                name,
                cards_remaining,
                hours_played,
                manual: false,
            });
        }
    }

    BadgePageParsed {
        games,
        max_page,
        login_required: false,
    }
}

/// Parses a single-game `/profiles/<id64>/gamecards/<appid>/?l=english` page for exact drop verification.
pub fn parse_gamecard_html(html: &str, app_id: u32) -> GameCardPageParsed {
    if is_login_required_html(html) {
        return GameCardPageParsed {
            app_id,
            name: None,
            cards_remaining: None,
            hours_played: None,
            login_required: true,
        };
    }

    let cards_remaining = if let Some(cap) = RE_DROPS_EN
        .captures(html)
        .or_else(|| RE_DROPS_ZH.captures(html))
        && let Ok(n) = cap[1].parse::<u32>()
    {
        Some(n)
    } else if RE_NO_DROPS.is_match(html) {
        Some(0)
    } else {
        None
    };

    GameCardPageParsed {
        app_id,
        name: extract_badge_title(html),
        cards_remaining,
        hours_played: parse_hours_played(html),
        login_required: false,
    }
}

fn extract_badge_title(chunk: &str) -> Option<String> {
    RE_TITLE
        .captures(chunk)
        .map(|c| {
            let raw_inner = &c[1];
            // Strip the trailing `<span class="badge_view_details">...</span>` link text
            let before_span = raw_inner.split("<span").next().unwrap_or(raw_inner);
            let stripped = RE_TAGS.replace_all(before_span, "");
            decode_html_entities(stripped.trim())
        })
        .filter(|n| !n.is_empty())
}

fn parse_hours_played(chunk: &str) -> Option<f32> {
    if let Some(hours) = RE_HOURS_EN
        .captures(chunk)
        .or_else(|| RE_HOURS_ZH.captures(chunk))
        .and_then(|c| c[1].replace(',', "").parse::<f32>().ok())
    {
        return Some(hours);
    }
    RE_MINS_EN
        .captures(chunk)
        .or_else(|| RE_MINS_ZH.captures(chunk))
        .and_then(|c| c[1].replace(',', "").parse::<f32>().ok())
        .map(|mins| (mins / 60.0 * 100.0).round() / 100.0)
}

fn decode_html_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}
