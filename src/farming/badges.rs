//! Steam Community Badges fetcher & HTML parser for Baozi's native card farmer.
//!
//! Fetches `steamcommunity.com/profiles/<steamid64>/badges/?l=english&p=N` directly
//! through Baozi's built-in DoH + Akamai domain fronting so card drop scanning works
//! out-of-the-box in mainland China with zero external proxy or ASF dependency.

use std::future::Future;
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use flate2::read::GzDecoder;
use http::{Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use regex::Regex;
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::ServerName;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::accelerator::config::{DEFAULT_STEAM_FRONT_DOMAIN, FALLBACK_STEAM_FRONT_DOMAIN};
use crate::accelerator::doh::DohResolver;

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_BADGE_PAGES: u32 = 100;
const MAX_TOTAL_SCAN_SECS: u64 = 90;
const SCAN_CANCELLED_ERR: &str = "扫描已取消";

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

async fn run_cancellable<T>(
    timeout: Duration,
    cancel: Option<&AtomicBool>,
    timeout_msg: &str,
    fut: impl Future<Output = T>,
) -> Result<T, String> {
    if is_cancelled(cancel) {
        return Err(SCAN_CANCELLED_ERR.to_string());
    }
    let cancel_wait = async {
        match cancel {
            Some(flag) => loop {
                if flag.load(Ordering::Relaxed) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
            },
            None => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        val = fut => Ok(val),
        _ = tokio::time::sleep(timeout) => Err(timeout_msg.to_string()),
        _ = cancel_wait => Err(SCAN_CANCELLED_ERR.to_string()),
    }
}

/// Steam Community web authentication cookies used solely to read the user's own badges page.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SteamWebSession {
    pub steam_login_secure: String,
    pub session_id: String,
}

impl SteamWebSession {
    pub fn is_configured(&self) -> bool {
        !self.steam_login_secure.trim().is_empty()
    }

    /// Extracts the 64-bit SteamID from the prefix of `steamLoginSecure` (`<steamid64>||...` or `%7C%7C`).
    pub fn steam_id64(&self) -> Option<String> {
        let raw = self.steam_login_secure.trim();
        let prefix = raw
            .split("%7C%7C")
            .next()
            .or_else(|| raw.split("%7c%7c").next())
            .or_else(|| raw.split("||").next())
            .unwrap_or("");
        let digits: String = prefix.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.len() == 17 && digits.starts_with("7656119") {
            Some(digits)
        } else {
            None
        }
    }

    /// Parses either raw `steamLoginSecure` + `sessionid` fields OR a full pasted `Cookie:` string.
    pub fn from_user_input(raw_secure_or_cookie: &str, raw_session_id: &str) -> Self {
        let trimmed = raw_secure_or_cookie.trim();
        let mut secure = String::new();
        let mut sid = raw_session_id.trim().to_string();

        if trimmed.contains('=') && (trimmed.contains(';') || trimmed.contains("steamLoginSecure=")) {
            let cleaned = trimmed
                .strip_prefix("Cookie:")
                .or_else(|| trimmed.strip_prefix("cookie:"))
                .unwrap_or(trimmed);
            for part in cleaned.split(';') {
                let Some((k, v)) = part.trim().split_once('=') else {
                    continue;
                };
                match k.trim() {
                    "steamLoginSecure" => secure = v.trim().to_string(),
                    "sessionid" if sid.is_empty() => sid = v.trim().to_string(),
                    _ => {}
                }
            }
        } else {
            secure = trimmed.to_string();
        }

        Self {
            steam_login_secure: secure,
            session_id: sid,
        }
    }

    fn cookie_header(&self) -> String {
        if self.session_id.trim().is_empty() {
            format!("steamLoginSecure={}", self.steam_login_secure.trim())
        } else {
            format!(
                "sessionid={}; steamLoginSecure={}",
                self.session_id.trim(),
                self.steam_login_secure.trim()
            )
        }
    }
}

/// A single Steam game with remaining trading card drops (or manually added for idling).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BadgeGame {
    pub app_id: u32,
    pub name: String,
    pub cards_remaining: u32,
    pub hours_played: f32,
    #[serde(default)]
    pub manual: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BadgePageParsed {
    pub games: Vec<BadgeGame>,
    pub max_page: u32,
    pub login_required: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BadgeScanResult {
    pub games: Vec<BadgeGame>,
    pub pages_scanned: u32,
    pub total_pages: u32,
}

/// Fetches all pages of the authenticated user's Steam Badges and returns games with card drops > 0.
pub fn fetch_card_drop_games(
    session: &SteamWebSession,
    doh_url: &str,
) -> Result<BadgeScanResult, String> {
    fetch_card_drop_games_cancellable(session, doh_url, None)
}

/// Cancellable variant of [`fetch_card_drop_games`] with strict per-phase and total deadlines.
/// Never returns a truncated game list if a subsequent badge page fails to load.
pub fn fetch_card_drop_games_cancellable(
    session: &SteamWebSession,
    doh_url: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<BadgeScanResult, String> {
    if !session.is_configured() {
        return Err("尚未配置 Steam 会话（steamLoginSecure），请先通过加速自动捕获或手动粘贴".to_string());
    }
    if is_cancelled(cancel.as_deref()) {
        return Err(SCAN_CANCELLED_ERR.to_string());
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("初始化网络运行时失败：{e}"))?;

    let doh = DohResolver::new(doh_url);
    let ips = resolve_front_ips(&doh, cancel.as_deref())?;
    let connector = build_tls_connector()?;
    let cookie = session.cookie_header();

    let base_path = match session.steam_id64() {
        Some(id64) => format!("/profiles/{id64}/badges/"),
        None => "/my/badges/".to_string(),
    };

    let scan_deadline = Instant::now() + Duration::from_secs(MAX_TOTAL_SCAN_SECS);

    rt.block_on(async move {
        let cancel_ref = cancel.as_deref();
        let first_url = format!("{base_path}?l=english&p=1");
        let (resolved_base, first_html) = fetch_badges_page_following_redirects(
            &ips,
            &connector,
            &first_url,
            &cookie,
            cancel_ref,
            scan_deadline,
        )
        .await?;
        let first = parse_badges_html(&first_html);
        if first.login_required {
            return Err("Steam 登录会话已过期或无效，请重新获取 steamLoginSecure Cookie".to_string());
        }

        let mut all_games = first.games;
        let total_pages = first.max_page.max(1);
        let max_page = total_pages.clamp(1, MAX_BADGE_PAGES);
        let mut pages_scanned = 1u32;

        for page in 2..=max_page {
            if is_cancelled(cancel_ref) {
                return Err(SCAN_CANCELLED_ERR.to_string());
            }
            if Instant::now() >= scan_deadline {
                return Err(format!(
                    "扫描徽章分页超时（已完成 {pages_scanned}/{max_page} 页），保留上次队列并在下个周期重试"
                ));
            }
            let page_path = format!("{resolved_base}?l=english&p={page}");
            let mut attempt_result = fetch_badges_page_following_redirects(
                &ips,
                &connector,
                &page_path,
                &cookie,
                cancel_ref,
                scan_deadline,
            )
            .await;

            // Retry once on transient errors so multi-page scans never silently drop games.
            if attempt_result.is_err() && !is_cancelled(cancel_ref) && Instant::now() < scan_deadline
            {
                let _ = run_cancellable(
                    Duration::from_millis(300),
                    cancel_ref,
                    "",
                    std::future::pending::<()>(),
                )
                .await;
                if is_cancelled(cancel_ref) {
                    return Err(SCAN_CANCELLED_ERR.to_string());
                }
                attempt_result = fetch_badges_page_following_redirects(
                    &ips,
                    &connector,
                    &page_path,
                    &cookie,
                    cancel_ref,
                    scan_deadline,
                )
                .await;
            }

            let (_, html) = attempt_result.map_err(|err| {
                if err == SCAN_CANCELLED_ERR {
                    err
                } else {
                    format!("读取 Steam 徽章第 {page}/{max_page} 页失败：{err}（已保留完整队列）")
                }
            })?;

            let parsed = parse_badges_html(&html);
            if parsed.login_required {
                return Err(
                    "Steam 登录会话已过期或无效，请重新获取 steamLoginSecure Cookie".to_string(),
                );
            }
            pages_scanned += 1;
            for g in parsed.games {
                if !all_games.iter().any(|existing| existing.app_id == g.app_id) {
                    all_games.push(g);
                }
            }
        }

        all_games.sort_by(|a, b| {
            b.cards_remaining
                .cmp(&a.cards_remaining)
                .then_with(|| a.app_id.cmp(&b.app_id))
        });

        Ok(BadgeScanResult {
            games: all_games,
            pages_scanned,
            total_pages,
        })
    })
}

fn resolve_front_ips(
    doh: &DohResolver,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<(String, IpAddr)>, String> {
    if is_cancelled(cancel) {
        return Err(SCAN_CANCELLED_ERR.to_string());
    }
    let mut out = Vec::new();
    if let Ok(primary) = doh.resolve_ips(DEFAULT_STEAM_FRONT_DOMAIN, None) {
        for ip in primary {
            out.push((DEFAULT_STEAM_FRONT_DOMAIN.to_string(), ip));
        }
    }
    if is_cancelled(cancel) {
        return Err(SCAN_CANCELLED_ERR.to_string());
    }
    if out.is_empty()
        && let Ok(fallback) = doh.resolve_ips(FALLBACK_STEAM_FRONT_DOMAIN, None)
    {
        for ip in fallback {
            if !out.iter().any(|(_, existing)| *existing == ip) {
                out.push((FALLBACK_STEAM_FRONT_DOMAIN.to_string(), ip));
            }
        }
    }
    if out.is_empty() {
        return Err("DoH 解析 Steam 边缘节点失败，请检查网络连接".to_string());
    }
    Ok(out)
}

fn build_tls_connector() -> Result<TlsConnector, String> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 配置失败：{e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(cfg)))
}

async fn fetch_badges_page_following_redirects(
    candidates: &[(String, IpAddr)],
    connector: &TlsConnector,
    initial_path: &str,
    cookie: &str,
    cancel: Option<&AtomicBool>,
    deadline: Instant,
) -> Result<(String, String), String> {
    let mut current_path = initial_path.to_string();
    let mut base_path = current_path
        .split('?')
        .next()
        .unwrap_or("/my/badges/")
        .to_string();

    for _hop in 0..3 {
        if is_cancelled(cancel) {
            return Err(SCAN_CANCELLED_ERR.to_string());
        }
        let (status, location, body) = https_get_steamcommunity(
            candidates,
            connector,
            &current_path,
            cookie,
            cancel,
            deadline,
        )
        .await?;

        if status.is_redirection()
            && let Some(loc) = location
        {
            if loc.contains("/login") {
                return Err("Steam 会话未登录或已过期，请先重新捕获/粘贴 steamLoginSecure".to_string());
            }
            let next_path = extract_path_and_query(&loc);
            base_path = next_path
                .split('?')
                .next()
                .unwrap_or(&base_path)
                .to_string();
            current_path = if next_path.contains("l=english") {
                next_path
            } else if next_path.contains('?') {
                format!("{next_path}&l=english")
            } else {
                format!("{next_path}?l=english")
            };
            continue;
        }

        if status != StatusCode::OK {
            return Err(format!("读取 Steam 徽章页失败（HTTP {}）", status.as_u16()));
        }
        return Ok((base_path, body));
    }

    Err("Steam 徽章页重定向次数过多".to_string())
}

async fn https_get_steamcommunity(
    candidates: &[(String, IpAddr)],
    connector: &TlsConnector,
    path_and_query: &str,
    cookie: &str,
    cancel: Option<&AtomicBool>,
    deadline: Instant,
) -> Result<(StatusCode, Option<String>, String), String> {
    let mut last_err = String::new();

    for (sni_host, ip) in candidates.iter().take(4) {
        if is_cancelled(cancel) {
            return Err(SCAN_CANCELLED_ERR.to_string());
        }
        let remaining_budget = deadline.saturating_duration_since(Instant::now());
        if remaining_budget.is_zero() {
            return Err("扫描 Steam 徽章总耗时超时".to_string());
        }

        let addr = SocketAddr::new(*ip, 443);
        let tcp = match run_cancellable(
            Duration::from_secs(8).min(remaining_budget),
            cancel,
            &format!("连接 {ip}:443 超时"),
            TcpStream::connect(addr),
        )
        .await
        {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                last_err = format!("连接 {ip}:443 失败：{e}");
                continue;
            }
            Err(e) if e == SCAN_CANCELLED_ERR => return Err(e),
            Err(e) => {
                last_err = e;
                continue;
            }
        };

        let server_name = match ServerName::try_from(sni_host.clone()) {
            Ok(sn) => sn,
            Err(_) => ServerName::IpAddress((*ip).into()),
        };

        let remaining_budget = deadline.saturating_duration_since(Instant::now());
        if remaining_budget.is_zero() {
            return Err("扫描 Steam 徽章总耗时超时".to_string());
        }
        let tls = match run_cancellable(
            Duration::from_secs(8).min(remaining_budget),
            cancel,
            &format!("TLS 握手超时 ({ip})"),
            connector.connect(server_name, tcp),
        )
        .await
        {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                last_err = format!("TLS 握手失败 ({ip})：{e}");
                continue;
            }
            Err(e) if e == SCAN_CANCELLED_ERR => return Err(e),
            Err(e) => {
                last_err = e;
                continue;
            }
        };

        let remaining_budget = deadline.saturating_duration_since(Instant::now());
        if remaining_budget.is_zero() {
            return Err("扫描 Steam 徽章总耗时超时".to_string());
        }
        let (mut sender, conn) = match run_cancellable(
            Duration::from_secs(6).min(remaining_budget),
            cancel,
            &format!("HTTP 握手超时 ({ip})"),
            hyper::client::conn::http1::handshake(TokioIo::new(tls)),
        )
        .await
        {
            Ok(Ok(pair)) => pair,
            Ok(Err(e)) => {
                last_err = format!("HTTP 握手失败：{e}");
                continue;
            }
            Err(e) if e == SCAN_CANCELLED_ERR => return Err(e),
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        tokio::spawn(async move {
            let _ = conn.await;
        });

        let req = Request::builder()
            .method("GET")
            .uri(path_and_query)
            .header(header::HOST, "steamcommunity.com")
            .header(header::COOKIE, cookie)
            .header(header::USER_AGENT, USER_AGENT)
            .header(header::ACCEPT, "text/html,application/xhtml+xml,*/*;q=0.8")
            .header(header::ACCEPT_ENCODING, "gzip")
            .header(header::CONNECTION, "close")
            .body(Full::new(Bytes::new()))
            .map_err(|e| format!("构造请求失败：{e}"))?;

        let remaining_budget = deadline.saturating_duration_since(Instant::now());
        if remaining_budget.is_zero() {
            return Err("扫描 Steam 徽章总耗时超时".to_string());
        }
        let resp = match run_cancellable(
            Duration::from_secs(12).min(remaining_budget),
            cancel,
            "等待 Steam 徽章页响应超时",
            sender.send_request(req),
        )
        .await
        {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                last_err = format!("请求 Steam 徽章页失败：{e}");
                continue;
            }
            Err(e) if e == SCAN_CANCELLED_ERR => return Err(e),
            Err(e) => {
                last_err = e;
                continue;
            }
        };

        let status = resp.status();
        let location = resp
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let is_gzip = resp
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().contains("gzip"));

        let remaining_budget = deadline.saturating_duration_since(Instant::now());
        if remaining_budget.is_zero() {
            return Err("读取 Steam 徽章页响应体超时".to_string());
        }
        let raw_bytes = match run_cancellable(
            Duration::from_secs(15).min(remaining_budget),
            cancel,
            "读取 Steam 徽章页响应体超时",
            resp.into_body().collect(),
        )
        .await
        {
            Ok(Ok(collected)) => collected.to_bytes(),
            Ok(Err(e)) => {
                last_err = format!("读取响应体失败：{e}");
                continue;
            }
            Err(e) if e == SCAN_CANCELLED_ERR => return Err(e),
            Err(e) => {
                last_err = e;
                continue;
            }
        };

        let decoded = if is_gzip {
            let mut dec = GzDecoder::new(&raw_bytes[..]);
            let mut out = Vec::new();
            dec.read_to_end(&mut out)
                .map_err(|e| format!("解压 gzip 响应失败：{e}"))?;
            out
        } else {
            raw_bytes.to_vec()
        };

        let text = String::from_utf8_lossy(&decoded).into_owned();
        return Ok((status, location, text));
    }

    Err(if last_err.is_empty() {
        "无法连接 Steam 社区服务器".to_string()
    } else {
        last_err
    })
}

fn extract_path_and_query(location: &str) -> String {
    if let Ok(parsed) = url::Url::parse(location) {
        let mut s = parsed.path().to_string();
        if let Some(q) = parsed.query() {
            s.push('?');
            s.push_str(q);
        }
        return s;
    }
    if location.starts_with('/') {
        location.to_string()
    } else {
        format!("/{location}")
    }
}

/// Parses a single Steam Community `/badges/` HTML page into games with remaining card drops.
pub fn parse_badges_html(html: &str) -> BadgePageParsed {
    let re_appid = Regex::new(r#"(?i)(?:/gamecards/|steam://run/)(\d+)"#).unwrap();
    let re_drops_en = Regex::new(r#"(?i)(\d+)\s+card\s+drops?\s+remaining"#).unwrap();
    let re_drops_zh = Regex::new(r#"(?:剩余|剩餘)\s*(\d+)\s*(?:张|張)"#).unwrap();
    let re_hours_en = Regex::new(r#"(?i)([\d,.]+)\s*hrs?\s+on\s+record"#).unwrap();
    let re_hours_zh = Regex::new(r#"已(?:遊|游)?玩\s*([\d,.]+)\s*(?:小时|小時)"#).unwrap();
    let re_title = Regex::new(r#"(?is)<div\s+class="badge_title"[^>]*>(.*?)</div>"#).unwrap();
    let re_tags = Regex::new(r#"(?s)<[^>]*>"#).unwrap();
    let re_page = Regex::new(r#"(?i)[?&]p=(\d+)"#).unwrap();

    let mut max_page = 1u32;
    for cap in re_page.captures_iter(html) {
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
        let Some(app_cap) = re_appid.captures(chunk) else {
            continue;
        };
        let Ok(app_id) = app_cap[1].parse::<u32>() else {
            continue;
        };
        if app_id == 0 {
            continue;
        }

        let cards_remaining = re_drops_en
            .captures(chunk)
            .or_else(|| re_drops_zh.captures(chunk))
            .and_then(|c| c[1].parse::<u32>().ok())
            .unwrap_or(0);

        if cards_remaining == 0 {
            continue;
        }

        let hours_played = re_hours_en
            .captures(chunk)
            .or_else(|| re_hours_zh.captures(chunk))
            .and_then(|c| c[1].replace(',', "").parse::<f32>().ok())
            .unwrap_or(0.0);

        let name = re_title
            .captures(chunk)
            .map(|c| {
                let raw_inner = &c[1];
                // Strip the trailing `<span class="badge_view_details">...</span>` link text
                let before_span = raw_inner.split("<span").next().unwrap_or(raw_inner);
                let stripped = re_tags.replace_all(before_span, "");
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

fn decode_html_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}

#[cfg(test)]
mod tests {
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
}
