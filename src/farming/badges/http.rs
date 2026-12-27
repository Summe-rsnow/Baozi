//! HTTPS fetcher for Steam Community Badges pages (via user-configured HTTP/SOCKS5 upstream proxy or direct).

use std::future::Future;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use flate2::read::GzDecoder;
use http::{Request, StatusCode, header};
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::rt::TokioIo;
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::accelerator::upstream::{UpstreamProxy, connect_via_upstream};

use super::parser::{parse_badges_html, parse_gamecard_html};
use super::{BadgeScanResult, GameCardPageParsed, SCAN_CANCELLED_ERR, SteamWebSession};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_BADGE_PAGES: u32 = 100;
const MAX_TOTAL_SCAN_SECS: u64 = 90;
const MAX_BADGE_PAGE_BYTES: usize = 16 * 1024 * 1024;
const INTER_PAGE_DELAY_MS: u64 = 350;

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

/// Fetches all pages of the authenticated user's Steam Badges and returns games with card drops > 0.
pub fn fetch_card_drop_games(
    session: &SteamWebSession,
    upstream_proxy: &str,
) -> Result<BadgeScanResult, String> {
    fetch_card_drop_games_cancellable(session, upstream_proxy, None)
}

/// Cancellable variant of [`fetch_card_drop_games`] with strict per-phase and total deadlines.
/// Never returns a truncated game list if a subsequent badge page fails to load.
pub fn fetch_card_drop_games_cancellable(
    session: &SteamWebSession,
    upstream_proxy: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<BadgeScanResult, String> {
    if !session.is_configured() {
        return Err(
            "尚未配置 Steam 会话（steamLoginSecure），请先通过代理自动捕获或手动粘贴".to_string(),
        );
    }
    if is_cancelled(cancel.as_deref()) {
        return Err(SCAN_CANCELLED_ERR.to_string());
    }

    let proxy = UpstreamProxy::parse(upstream_proxy)?;
    let rt = shared_runtime()?;

    let connector = shared_tls_connector()?;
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
            proxy.as_ref(),
            connector,
            &first_url,
            &cookie,
            cancel_ref,
            scan_deadline,
        )
        .await?;
        let first = parse_badges_html(&first_html);
        if first.login_required {
            return Err(
                "Steam 登录会话已过期或无效，请重新获取 steamLoginSecure Cookie".to_string(),
            );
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
            // Polite inter-page delay to avoid triggering Steam Community HTTP 429 rate limits.
            let _ = run_cancellable(
                Duration::from_millis(INTER_PAGE_DELAY_MS),
                cancel_ref,
                "",
                std::future::pending::<()>(),
            )
            .await;
            if is_cancelled(cancel_ref) {
                return Err(SCAN_CANCELLED_ERR.to_string());
            }
            let page_path = format!("{resolved_base}?l=english&p={page}");
            let mut attempt_result = fetch_badges_page_following_redirects(
                proxy.as_ref(),
                connector,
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
                    proxy.as_ref(),
                    connector,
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

/// Fetches a single game's `/gamecards/<appid>/?l=english` page for fast, real-time drop verification
/// (matching ArchiSteamFarm / Idle Master Extended without re-scanning all paginated `/badges/` pages).
pub fn fetch_single_game_drops_cancellable(
    session: &SteamWebSession,
    upstream_proxy: &str,
    app_id: u32,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<GameCardPageParsed, String> {
    if !session.is_configured() {
        return Err(
            "尚未配置 Steam 会话（steamLoginSecure），请先通过代理自动捕获或手动粘贴".to_string(),
        );
    }
    if is_cancelled(cancel.as_deref()) {
        return Err(SCAN_CANCELLED_ERR.to_string());
    }

    let proxy = UpstreamProxy::parse(upstream_proxy)?;
    let rt = shared_runtime()?;

    let connector = shared_tls_connector()?;
    let cookie = session.cookie_header();

    let path = match session.steam_id64() {
        Some(id64) => format!("/profiles/{id64}/gamecards/{app_id}/?l=english"),
        None => format!("/my/gamecards/{app_id}/?l=english"),
    };
    let deadline = Instant::now() + Duration::from_secs(25);

    rt.block_on(async move {
        let (_, html) = fetch_badges_page_following_redirects(
            proxy.as_ref(),
            connector,
            &path,
            &cookie,
            cancel.as_deref(),
            deadline,
        )
        .await?;
        let parsed = parse_gamecard_html(&html, app_id);
        if parsed.login_required {
            return Err(
                "Steam 登录会话已过期或无效，请重新获取 steamLoginSecure Cookie".to_string(),
            );
        }
        Ok(parsed)
    })
}

fn shared_runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    static RT: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("baozi-badges")
            .enable_all()
            .build()
            .map_err(|e| format!("初始化网络运行时失败：{e}"))
    })
    .as_ref()
    .map_err(Clone::clone)
}

fn shared_tls_connector() -> Result<&'static TlsConnector, String> {
    static CONNECTOR: OnceLock<Result<TlsConnector, String>> = OnceLock::new();
    CONNECTOR
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let cfg = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(|e| format!("TLS 配置失败：{e}"))?
                .with_root_certificates(roots)
                .with_no_client_auth();
            Ok(TlsConnector::from(Arc::new(cfg)))
        })
        .as_ref()
        .map_err(Clone::clone)
}

async fn fetch_badges_page_following_redirects(
    proxy: Option<&UpstreamProxy>,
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
        let (status, location, body) =
            https_get_steamcommunity(proxy, connector, &current_path, cookie, cancel, deadline)
                .await?;

        if status.is_redirection()
            && let Some(loc) = location
        {
            let next_path = extract_path_and_query(&loc)?;
            if next_path.contains("/login") {
                return Err(
                    "Steam 会话未登录或已过期，请先重新捕获/粘贴 steamLoginSecure".to_string(),
                );
            }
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
    proxy: Option<&UpstreamProxy>,
    connector: &TlsConnector,
    path_and_query: &str,
    cookie: &str,
    cancel: Option<&AtomicBool>,
    deadline: Instant,
) -> Result<(StatusCode, Option<String>, String), String> {
    if is_cancelled(cancel) {
        return Err(SCAN_CANCELLED_ERR.to_string());
    }
    let remaining_budget = deadline.saturating_duration_since(Instant::now());
    if remaining_budget.is_zero() {
        return Err("扫描 Steam 徽章总耗时超时".to_string());
    }

    let connect_timeout = Duration::from_secs(8).min(remaining_budget);
    let tcp = match proxy {
        Some(p) => {
            run_cancellable(
                connect_timeout,
                cancel,
                &format!(
                    "通过代理 {} 连接 steamcommunity.com 超时",
                    p.display_redacted()
                ),
                connect_via_upstream(p, "steamcommunity.com", 443, connect_timeout),
            )
            .await??
        }
        None => run_cancellable(
            connect_timeout,
            cancel,
            "直连 steamcommunity.com:443 超时（请先在「设置 → Steam 代理」配置上游代理）",
            TcpStream::connect(("steamcommunity.com", 443)),
        )
        .await?
        .map_err(|e| {
            format!(
                "直连 steamcommunity.com:443 失败（建议在「设置 → Steam 代理」配置上游代理）：{e}"
            )
        })?,
    };

    let server_name = ServerName::try_from("steamcommunity.com".to_string())
        .map_err(|_| "无效的 TLS 服务器名称".to_string())?;

    let remaining_budget = deadline.saturating_duration_since(Instant::now());
    if remaining_budget.is_zero() {
        return Err("扫描 Steam 徽章总耗时超时".to_string());
    }
    let tls = run_cancellable(
        Duration::from_secs(8).min(remaining_budget),
        cancel,
        "TLS 握手超时 (steamcommunity.com)",
        connector.connect(server_name, tcp),
    )
    .await?
    .map_err(|e| format!("TLS 握手失败 (steamcommunity.com)：{e}"))?;

    let remaining_budget = deadline.saturating_duration_since(Instant::now());
    if remaining_budget.is_zero() {
        return Err("扫描 Steam 徽章总耗时超时".to_string());
    }
    let (mut sender, conn) = run_cancellable(
        Duration::from_secs(6).min(remaining_budget),
        cancel,
        "HTTP 握手超时 (steamcommunity.com)",
        hyper::client::conn::http1::handshake(TokioIo::new(tls)),
    )
    .await?
    .map_err(|e| format!("HTTP 握手失败：{e}"))?;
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
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::PRAGMA, "no-cache")
        .header(header::CONNECTION, "close")
        .body(Full::new(Bytes::new()))
        .map_err(|e| format!("构造请求失败：{e}"))?;

    let remaining_budget = deadline.saturating_duration_since(Instant::now());
    if remaining_budget.is_zero() {
        return Err("扫描 Steam 徽章总耗时超时".to_string());
    }
    let resp = run_cancellable(
        Duration::from_secs(12).min(remaining_budget),
        cancel,
        "等待 Steam 徽章页响应超时",
        sender.send_request(req),
    )
    .await?
    .map_err(|e| format!("请求 Steam 徽章页失败：{e}"))?;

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
    let raw_bytes = run_cancellable(
        Duration::from_secs(15).min(remaining_budget),
        cancel,
        "读取 Steam 徽章页响应体超时",
        Limited::new(resp.into_body(), MAX_BADGE_PAGE_BYTES).collect(),
    )
    .await?
    .map_err(|e| {
        if e.downcast_ref::<http_body_util::LengthLimitError>()
            .is_some()
        {
            "Steam 徽章页响应体超出大小限制".to_string()
        } else {
            format!("读取响应体失败：{e}")
        }
    })?
    .to_bytes();

    let decoded = if is_gzip {
        let mut dec = GzDecoder::new(&raw_bytes[..]).take((MAX_BADGE_PAGE_BYTES + 1) as u64);
        let mut out = Vec::new();
        dec.read_to_end(&mut out)
            .map_err(|e| format!("解压 gzip 响应失败：{e}"))?;
        if out.len() > MAX_BADGE_PAGE_BYTES {
            return Err("解压后的 Steam 徽章页超出大小限制".to_string());
        }
        out
    } else {
        raw_bytes.to_vec()
    };

    let text = String::from_utf8_lossy(&decoded).into_owned();
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(
            "Steam 返回 HTTP 429（请求过于频繁），请稍后重试或更换上游代理节点".to_string(),
        );
    }
    Ok((status, location, text))
}

pub(super) fn extract_path_and_query(location: &str) -> Result<String, String> {
    let trimmed = location.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("//")
        || trimmed.contains('\\')
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err("拒绝不安全的 Steam 徽章页重定向地址".to_string());
    }
    let base = url::Url::parse("https://steamcommunity.com/")
        .map_err(|_| "无效的 Steam 基准 URL".to_string())?;
    let parsed = base
        .join(trimmed)
        .map_err(|_| "无法解析 Steam 徽章页重定向地址".to_string())?;
    if parsed.scheme() != "https" {
        return Err("拒绝降级至非 HTTPS 的 Steam 徽章页重定向".to_string());
    }
    if !parsed
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("steamcommunity.com"))
    {
        return Err("拒绝跨站 Steam 徽章页重定向（避免泄露登录 Cookie）".to_string());
    }
    if parsed.port().is_some() && parsed.port() != Some(443) {
        return Err("拒绝非 443 端口的 Steam 徽章页重定向".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("拒绝包含凭据的 Steam 徽章页重定向".to_string());
    }
    let mut s = parsed.path().to_string();
    if !s.starts_with('/') {
        s.insert(0, '/');
    }
    if let Some(q) = parsed.query() {
        s.push('?');
        s.push_str(q);
    }
    Ok(s)
}
