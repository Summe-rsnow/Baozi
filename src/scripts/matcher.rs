//! URL matching engine for `@match`, `@include`, and `@exclude` userscript rules.

use regex_lite::Regex;
use url::Url;

use super::UserScript;

/// Returns `true` if `url` matches at least one `@match`/`@include` pattern on `script`
/// and does not match any `@exclude` pattern.
pub fn url_matches_script(url: &str, script: &UserScript) -> bool {
    if url.trim().is_empty() || script.matches.is_empty() {
        return false;
    }

    if script
        .excludes
        .iter()
        .any(|pat| pattern_matches_url(pat, url))
    {
        return false;
    }

    script
        .matches
        .iter()
        .any(|pat| pattern_matches_url(pat, url))
}

/// Evaluates a single `@match`, `@include`, or `@exclude` pattern against `url`.
pub fn pattern_matches_url(pattern: &str, url: &str) -> bool {
    let pat = pattern.trim();
    if pat.is_empty() {
        return false;
    }

    if pat == "<all_urls>" {
        return Url::parse(url)
            .map(|u| matches!(u.scheme(), "http" | "https" | "file" | "ftp"))
            .unwrap_or(false);
    }

    // Regex pattern syntax: /pattern/ or /pattern/i
    if let Some(matched) = try_regex_pattern(pat, url) {
        return matched;
    }

    // Standard `@match` pattern: `<scheme>://<host><path>`
    if let Some(matched) = try_match_pattern(pat, url) {
        return matched;
    }

    // Fallback `@include` wildcard glob across full URL
    wildcard_matches(pat, url, false)
}

fn try_regex_pattern(pat: &str, url: &str) -> Option<bool> {
    if !pat.starts_with('/') || pat.len() < 2 {
        return None;
    }
    let (body, case_insensitive) = if let Some(inner) = pat.strip_suffix("/i") {
        (inner.strip_prefix('/')?, true)
    } else {
        let inner = pat.strip_suffix('/')?;
        (inner.strip_prefix('/')?, false)
    };

    let regex_src = if case_insensitive {
        format!("(?i){body}")
    } else {
        body.to_string()
    };

    match Regex::new(&regex_src) {
        Ok(re) => Some(re.is_match(url)),
        Err(_) => Some(false),
    }
}

fn try_match_pattern(pat: &str, url: &str) -> Option<bool> {
    let (scheme_pat, rest) = pat.split_once("://")?;
    // If scheme contains wildcards other than exact "*", treat as `@include` glob instead.
    if scheme_pat != "*" && scheme_pat.contains('*') {
        return None;
    }

    let parsed = Url::parse(url).ok()?;

    // 1. Scheme check
    let scheme_ok = if scheme_pat == "*" {
        matches!(parsed.scheme(), "http" | "https")
    } else {
        parsed.scheme().eq_ignore_ascii_case(scheme_pat)
    };
    if !scheme_ok {
        return Some(false);
    }

    // Split host and path in pattern
    let (host_pat, path_pat) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/*"),
    };

    // 2. Host check (strip optional port in pattern if present)
    let Some(actual_host) = parsed.host_str() else {
        return Some(false);
    };
    let (pat_host_only, pat_port) = split_host_port(host_pat);
    if let Some(expected_port) = pat_port {
        let actual_port = parsed.port_or_known_default();
        if expected_port != "*"
            && actual_port.map(|p| p.to_string()).as_deref() != Some(expected_port)
        {
            return Some(false);
        }
    }

    if !host_pattern_matches(pat_host_only, actual_host) {
        return Some(false);
    }

    // 3. Path + query + fragment check
    let mut full_path = parsed.path().to_string();
    if let Some(q) = parsed.query() {
        full_path.push('?');
        full_path.push_str(q);
    }
    if let Some(f) = parsed.fragment() {
        full_path.push('#');
        full_path.push_str(f);
    }

    Some(wildcard_matches(path_pat, &full_path, false))
}

fn split_host_port(host_pat: &str) -> (&str, Option<&str>) {
    if host_pat.starts_with('[') {
        if let Some(end_bracket) = host_pat.find(']') {
            let after = &host_pat[end_bracket + 1..];
            if let Some(port) = after.strip_prefix(':') {
                return (&host_pat[..=end_bracket], Some(port));
            }
        }
        return (host_pat, None);
    }
    match host_pat.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && (p == "*" || p.chars().all(|c| c.is_ascii_digit())) => {
            (h, Some(p))
        }
        _ => (host_pat, None),
    }
}

fn host_pattern_matches(pat_host: &str, actual_host: &str) -> bool {
    let pat = pat_host.to_ascii_lowercase();
    let actual = actual_host.to_ascii_lowercase();

    if pat == "*" {
        return true;
    }

    if let Some(suffix) = pat.strip_prefix("*.") {
        if actual == suffix {
            return true;
        }
        return actual
            .strip_suffix(suffix)
            .is_some_and(|prefix| prefix.ends_with('.'));
    }

    if pat.contains('*') {
        return wildcard_matches(&pat, &actual, true);
    }

    pat == actual
}

fn wildcard_matches(glob: &str, text: &str, case_insensitive: bool) -> bool {
    let mut regex_src = String::with_capacity(glob.len() * 2 + 8);
    if case_insensitive {
        regex_src.push_str("(?i)");
    }
    regex_src.push('^');
    for ch in glob.chars() {
        if ch == '*' {
            regex_src.push_str(".*");
        } else {
            regex_src.push_str(&regex_lite::escape(&ch.to_string()));
        }
    }
    regex_src.push('$');

    Regex::new(&regex_src)
        .map(|re| re.is_match(text))
        .unwrap_or(false)
}
