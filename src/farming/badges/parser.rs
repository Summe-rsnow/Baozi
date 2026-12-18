//! Steam Community `/badges/` HTML parser using precompiled static regexes.

use std::sync::LazyLock;

use regex_lite::Regex;

use super::{BadgeGame, BadgePageParsed};

static RE_APPID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:/gamecards/|steam://run/)(\d+)"#).expect("valid appid regex")
});
static RE_DROPS_EN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(\d+)\s+card\s+drops?\s+remaining"#).expect("valid drops en regex")
});
static RE_DROPS_ZH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:剩余|剩餘)\s*(\d+)\s*(?:张|張)"#).expect("valid drops zh regex")
});
static RE_HOURS_EN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([\d,.]+)\s*hrs?\s+on\s+record"#).expect("valid hours en regex")
});
static RE_HOURS_ZH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"已(?:遊|游)?玩\s*([\d,.]+)\s*(?:小时|小時)"#).expect("valid hours zh regex")
});
static RE_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<div\s+class="badge_title"[^>]*>(.*?)</div>"#).expect("valid title regex")
});
static RE_TAGS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<[^>]*>"#).expect("valid tags regex"));
static RE_PAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)[?&]p=(\d+)"#).expect("valid page regex"));

/// Parses a single Steam Community `/badges/` HTML page into games with remaining card drops.
pub fn parse_badges_html(html: &str) -> BadgePageParsed {
    let mut max_page = 1u32;
    for cap in RE_PAGE.captures_iter(html) {
        if let Ok(p) = cap[1].parse::<u32>() {
            max_page = max_page.max(p);
        }
    }

    let chunks: Vec<&str> = html.split("class=\"badge_row").collect();
    if chunks.len() <= 1 {
        let lower = html.to_ascii_lowercase();
        let login_required = lower.contains("id=\"loginform\"")
            || lower.contains("data-featuretarget=\"login\"")
            || (lower.contains("/login/") && !lower.contains("badges_sheet"));
        return BadgePageParsed {
            games: Vec::new(),
            max_page,
            login_required,
        };
    }

    let mut games = Vec::new();
    for chunk in chunks.into_iter().skip(1) {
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

        let hours_played = parse_hours_played(chunk);

        let name = RE_TITLE
            .captures(chunk)
            .map(|c| {
                let raw_inner = &c[1];
                // Strip the trailing `<span class="badge_view_details">...</span>` link text
                let before_span = raw_inner.split("<span").next().unwrap_or(raw_inner);
                let stripped = RE_TAGS.replace_all(before_span, "");
                decode_html_entities(stripped.trim())
            })
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("App {app_id}"));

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

fn parse_hours_played(chunk: &str) -> f32 {
    RE_HOURS_EN
        .captures(chunk)
        .or_else(|| RE_HOURS_ZH.captures(chunk))
        .and_then(|c| c[1].replace(',', "").parse::<f32>().ok())
        .unwrap_or(0.0)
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
