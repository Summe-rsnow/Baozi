//! TLS MITM reverse proxy handler, verified upstream SNI forwarding, decompression, and userscript injection.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::net::IpAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use http::{
    HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, Uri, header,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper_util::rt::TokioIo;
use rustls::DigitallySignedStruct;
use rustls::SignatureScheme;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::accelerator::config::{
    AccelerateRule, DEFAULT_STEAM_FRONT_DOMAIN, ProxyType, STEAM_FRONT_DOMAINS, normalize_host,
};
use crate::scripts::{self, GM_XHR_ENDPOINT, UserScript};

use super::gm_xhr::handle_gm_xhr_request;
use super::http_forward::{is_hop_by_hop_header, plain_error_response};
use super::{
    MAX_INJECTABLE_HTML_BYTES, ProxyState, UPSTREAM_CONNECT_TIMEOUT, UPSTREAM_TLS_TIMEOUT,
};

/// Explicit opt-in `rustls` verifier ONLY for custom rules setting `ignore_ssl_cert_verification: true`.
/// Default Steam rules ALWAYS use `verified_connector` (full WebPKI + SAN + signature checks).
#[derive(Debug)]
pub(super) struct NoCertVerification;

impl ServerCertVerifier for NoCertVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        #[allow(deprecated)]
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

const POOL_IDLE_TTL: Duration = Duration::from_secs(45);
const POOL_MAX_PER_KEY: usize = 4;
const RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PoolKey {
    ip: IpAddr,
    port: u16,
    sni: String,
    ignore_cert: bool,
}

struct PooledSender {
    sender: SendRequest<Full<Bytes>>,
    last_used: Instant,
}

/// Lightweight HTTP/1.1 keep-alive connection pool for upstream TLS edge nodes.
/// Reusing persistent TLS connections avoids per-subresource handshake bursts that
/// trigger Akamai / Steam Workshop HTTP 429 rate-limiting.
pub(crate) struct UpstreamConnPool {
    idle: Mutex<HashMap<PoolKey, VecDeque<PooledSender>>>,
}

impl UpstreamConnPool {
    pub(super) fn new() -> Self {
        Self {
            idle: Mutex::new(HashMap::new()),
        }
    }

    fn take(&self, key: &PoolKey) -> Option<SendRequest<Full<Bytes>>> {
        let mut guard = self.idle.lock().ok()?;
        let queue = guard.get_mut(key)?;
        let now = Instant::now();
        while let Some(entry) = queue.pop_front() {
            if now.saturating_duration_since(entry.last_used) <= POOL_IDLE_TTL
                && !entry.sender.is_closed()
            {
                return Some(entry.sender);
            }
        }
        None
    }

    fn put(&self, key: PoolKey, sender: SendRequest<Full<Bytes>>) {
        if sender.is_closed() {
            return;
        }
        if let Ok(mut guard) = self.idle.lock() {
            let now = Instant::now();
            let queue = guard.entry(key).or_default();
            queue.retain(|e| {
                now.saturating_duration_since(e.last_used) <= POOL_IDLE_TTL && !e.sender.is_closed()
            });
            if queue.len() < POOL_MAX_PER_KEY {
                queue.push_back(PooledSender {
                    sender,
                    last_used: now,
                });
            }
        }
    }
}

#[derive(Clone)]
struct UpstreamCandidate {
    ip: IpAddr,
    sni_domain: Option<String>,
}

struct UpstreamTarget<'a> {
    connector: &'a TlsConnector,
    ignore_cert: bool,
    sni_override: Option<&'a str>,
    connect_host: &'a str,
    candidates: &'a [UpstreamCandidate],
    upstream_port: u16,
    host: &'a str,
}

pub(super) async fn handle_https_request(
    req: Request<Incoming>,
    state: Arc<ProxyState>,
    fallback_host: Option<String>,
) -> Response<Full<Bytes>> {
    state.metrics.requests_total.fetch_add(1, Ordering::Relaxed);

    let path = req.uri().path();
    if path == GM_XHR_ENDPOINT || path == "/__baozi_xhr" {
        return handle_gm_xhr_request(req, &state).await;
    }

    let raw_host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .or_else(|| req.uri().host().map(|h| h.to_string()))
        .or(fallback_host)
        .unwrap_or_default();
    let host = normalize_host(&raw_host);

    if host.is_empty() {
        return plain_error_response(StatusCode::BAD_REQUEST, "Missing Host header");
    }

    let pq = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let full_url = format!("https://{host}{pq}");

    // Passively observe Steam Community login cookies from all Cookie headers (never logged).
    if is_steam_community_host(&host) {
        capture_steam_session_from_headers(&state.captured_steam_session, req.headers());
    }

    let matched_rule: Option<AccelerateRule> = state.config.match_host(&host).cloned();

    // Handle explicit Redirect rules
    if let Some(ref rule) = matched_rule
        && rule.proxy_type == ProxyType::Redirect
        && let Some(ref target) = rule.forward_domain
    {
        let target = target.trim();
        if !target.is_empty() {
            let loc = format!("https://{target}{pq}");
            state.push_log("info", &host, "redirect", format!("302 -> {loc}"));
            return Response::builder()
                .status(StatusCode::FOUND)
                .header(header::LOCATION, loc)
                .header(header::CONTENT_LENGTH, "0")
                .body(Full::new(Bytes::new()))
                .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())));
        }
    }

    let connect_host = matched_rule
        .as_ref()
        .and_then(|r| r.forward_domain.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(host.as_str())
        .to_string();

    let forward_ip = matched_rule
        .as_ref()
        .and_then(|r| r.forward_ip.clone())
        .filter(|s| !s.trim().is_empty());

    let doh = Arc::clone(&state.doh);
    let resolve_host = connect_host.clone();
    let candidates = match tokio::task::spawn_blocking(move || {
        let primary_ips = doh.resolve_ips(&resolve_host, forward_ip.as_deref())?;
        let mut out: Vec<UpstreamCandidate> = primary_ips
            .into_iter()
            .map(|ip| UpstreamCandidate {
                ip,
                sni_domain: None,
            })
            .collect();

        // When using the primary Steam Akamai edge host without a pinned IP, expand across
        // verified Akamai Steam edge domains so 429 rotation and failover have diverse IPs.
        if forward_ip.is_none() && resolve_host.eq_ignore_ascii_case(DEFAULT_STEAM_FRONT_DOMAIN) {
            for &extra_domain in STEAM_FRONT_DOMAINS.iter().skip(1) {
                if let Ok(extra) = doh.resolve_ips(extra_domain, None) {
                    for ip in extra {
                        if !out.iter().any(|c| c.ip == ip) {
                            out.push(UpstreamCandidate {
                                ip,
                                sni_domain: Some(extra_domain.to_string()),
                            });
                        }
                    }
                }
            }
        }
        // Keep non-rate-limited edge nodes ahead of recently 429'd nodes.
        out.sort_by_key(|c| {
            if doh.is_ip_rate_limited(c.ip) {
                1u8
            } else {
                0u8
            }
        });
        Ok::<Vec<UpstreamCandidate>, String>(out)
    })
    .await
    {
        Ok(Ok(ips)) if !ips.is_empty() => ips,
        Ok(Ok(_)) => {
            return plain_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("DNS resolution failed: no candidate IPs for `{connect_host}`"),
            );
        }
        Ok(Err(err)) => {
            state.push_log("error", &host, "dns", &err);
            return plain_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("DNS resolution failed: {err}"),
            );
        }
        Err(err) => {
            return plain_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("DNS task error: {err}"),
            );
        }
    };

    let upstream_port = state.upstream_port_override.unwrap_or(443);
    let sni_override = matched_rule.as_ref().and_then(|r| r.sni_override.clone());
    let ignore_cert = matched_rule
        .as_ref()
        .is_some_and(|r| r.ignore_ssl_cert_verification);
    let connector = if ignore_cert {
        &state.insecure_connector
    } else {
        &state.verified_connector
    };

    let active_scripts: Vec<UserScript> = if state.script_injection_enabled.load(Ordering::Relaxed)
    {
        state.scripts.read().map(|g| g.clone()).unwrap_or_default()
    } else {
        Vec::new()
    };

    let (parts, req_body) = req.into_parts();
    let req_bytes = match req_body.collect().await {
        Ok(c) => c.to_bytes(),
        Err(err) => {
            return plain_error_response(
                StatusCode::BAD_REQUEST,
                &format!("Request body read error: {err}"),
            );
        }
    };

    // Only strip conditional cache headers / downgrade Accept-Encoding on actual HTML document
    // navigations so Workshop subresources (JS/CSS/images/XHR) keep full browser caching.
    let should_consider_inject = active_scripts
        .iter()
        .any(|s| s.enabled && scripts::url_matches_script(&full_url, s))
        && is_html_document_request(&parts.method, &pq, &parts.headers);

    let is_idempotent = parts.method == Method::GET || parts.method == Method::HEAD;

    let out_req = match build_upstream_request(
        &parts.method,
        &pq,
        &parts.headers,
        &host,
        should_consider_inject,
        req_bytes.clone(),
    ) {
        Ok(r) => r,
        Err(resp) => return resp,
    };

    let target = UpstreamTarget {
        connector,
        ignore_cert,
        sni_override: sni_override.as_deref(),
        connect_host: &connect_host,
        candidates: &candidates,
        upstream_port,
        host: &host,
    };

    let (mut upstream_resp, mut upstream_ip) =
        match send_upstream_https_request(&state, &target, out_req).await {
            Ok(r) => r,
            Err(err_resp) => return err_resp,
        };

    // If the edge node returned HTTP 429 on an idempotent GET/HEAD, mark it rate-limited and
    // retry once on a different healthy edge node after a short backoff.
    if upstream_resp.status() == StatusCode::TOO_MANY_REQUESTS {
        state
            .doh
            .mark_ip_rate_limited(&connect_host, upstream_ip, RATE_LIMIT_COOLDOWN);
        if is_idempotent {
            let alt_candidates: Vec<UpstreamCandidate> = candidates
                .iter()
                .filter(|c| c.ip != upstream_ip)
                .cloned()
                .collect();
            if !alt_candidates.is_empty()
                && let Ok(retry_req) = build_upstream_request(
                    &parts.method,
                    &pq,
                    &parts.headers,
                    &host,
                    should_consider_inject,
                    req_bytes.clone(),
                )
            {
                state.push_log(
                    "warn",
                    &host,
                    "429-rotate",
                    format!("HTTP 429 from {upstream_ip}, rotating to alternate Steam edge node"),
                );
                tokio::time::sleep(Duration::from_millis(250)).await;
                let retry_target = UpstreamTarget {
                    candidates: &alt_candidates,
                    ..target
                };
                if let Ok((retry_resp, retry_ip)) =
                    send_upstream_https_request(&state, &retry_target, retry_req).await
                {
                    upstream_resp = retry_resp;
                    upstream_ip = retry_ip;
                }
            }
        }
    }

    let (resp_parts, resp_body) = upstream_resp.into_parts();
    if is_steam_community_host(&host) {
        capture_steam_session_from_set_cookies(&state.captured_steam_session, &resp_parts.headers);
    }

    let raw_resp_bytes = match resp_body.collect().await {
        Ok(c) => c.to_bytes(),
        Err(err) => {
            return plain_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("Upstream body read error: {err}"),
            );
        }
    };

    // Detect Steam's soft HTML rate-limit error page (HTTP 200/429 with "too many requests")
    // and demote the edge IP so subsequent requests rotate to a clean node.
    if resp_parts.status == StatusCode::TOO_MANY_REQUESTS {
        state
            .doh
            .mark_ip_rate_limited(&connect_host, upstream_ip, RATE_LIMIT_COOLDOWN);
    }

    state
        .metrics
        .requests_proxied
        .fetch_add(1, Ordering::Relaxed);

    let is_html = resp_parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/html"));

    if should_consider_inject
        && resp_parts.status == StatusCode::OK
        && is_html
        && raw_resp_bytes.len() <= MAX_INJECTABLE_HTML_BYTES
    {
        let content_encoding = resp_parts
            .headers
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        match decompress_body(&raw_resp_bytes, &content_encoding) {
            Ok(decoded_bytes) => {
                let html = String::from_utf8_lossy(&decoded_bytes);
                let (modified_html, injected_count) = scripts::inject_scripts_into_html_with_token(
                    &html,
                    &full_url,
                    &active_scripts,
                    Some(&state.gm_xhr_token),
                );

                if injected_count > 0 {
                    let final_bytes = Bytes::from(modified_html.into_bytes());
                    state
                        .metrics
                        .scripts_injected
                        .fetch_add(injected_count as u64, Ordering::Relaxed);
                    state
                        .metrics
                        .bytes_transferred
                        .fetch_add(final_bytes.len() as u64, Ordering::Relaxed);
                    state.push_log(
                        "info",
                        &host,
                        "inject",
                        format!("Injected {injected_count} userscript(s) into {pq}"),
                    );

                    return build_final_response(
                        resp_parts.status,
                        &resp_parts.headers,
                        final_bytes,
                        true,
                    );
                }
            }
            Err(err) => {
                state.push_log(
                    "warn",
                    &host,
                    "inject-skip",
                    format!("Skipped script injection for {pq}: {err}"),
                );
            }
        }
    }

    state
        .metrics
        .bytes_transferred
        .fetch_add(raw_resp_bytes.len() as u64, Ordering::Relaxed);
    state.push_log(
        "info",
        &host,
        "proxy",
        format!("{} {} -> {}", resp_parts.status.as_u16(), pq, upstream_ip),
    );

    build_final_response(
        resp_parts.status,
        &resp_parts.headers,
        raw_resp_bytes,
        false,
    )
}

async fn send_upstream_https_request(
    state: &Arc<ProxyState>,
    target: &UpstreamTarget<'_>,
    out_req: Request<Full<Bytes>>,
) -> Result<(Response<Incoming>, IpAddr), Response<Full<Bytes>>> {
    #[cfg(test)]
    if let Some(ref connector_fn) = state.test_upstream_connector {
        let first = &target.candidates[0];
        let sni = first.sni_domain.as_deref().or(target.sni_override);
        let server_name = build_upstream_server_name(sni, target.connect_host, first.ip);
        let stream = connector_fn(first.ip.to_string(), target.upstream_port);
        let resp = send_http1_over_tls(
            state,
            target.connector,
            server_name,
            stream,
            target.host,
            out_req,
        )
        .await?;
        return Ok((resp, first.ip));
    }

    // 1. Fast path: try reusing an idle keep-alive TLS connection from the pool.
    let mut pending_req = out_req;
    for candidate in target.candidates.iter().take(4) {
        let sni = candidate.sni_domain.as_deref().or(target.sni_override);
        let sni_key = sni.unwrap_or(target.connect_host).to_string();
        let pool_key = PoolKey {
            ip: candidate.ip,
            port: target.upstream_port,
            sni: sni_key,
            ignore_cert: target.ignore_cert,
        };
        if let Some(mut sender) = state.upstream_pool.take(&pool_key)
            && sender.ready().await.is_ok()
        {
            match sender.try_send_request(pending_req).await {
                Ok(resp) => {
                    state.doh.promote_ip(target.connect_host, candidate.ip);
                    state.upstream_pool.put(pool_key, sender);
                    return Ok((resp, candidate.ip));
                }
                Err(mut err) => {
                    if let Some(recovered) = err.take_message() {
                        // Request was not sent yet; recover it and fall back to fresh connection.
                        pending_req = recovered;
                    } else {
                        return Err(plain_error_response(
                            StatusCode::BAD_GATEWAY,
                            &format!(
                                "Upstream pooled connection closed unexpectedly: {}",
                                err.error()
                            ),
                        ));
                    }
                }
            }
        }
    }

    // 2. Cold path: open a fresh TCP + TLS connection and return its sender to the pool.
    let mut connected: Option<(TcpStream, &UpstreamCandidate)> = None;
    let mut last_err = String::new();
    let mut saw_timeout = false;

    for candidate in target.candidates.iter().take(4) {
        let ip = candidate.ip;
        match tokio::time::timeout(
            UPSTREAM_CONNECT_TIMEOUT,
            TcpStream::connect(std::net::SocketAddr::new(ip, target.upstream_port)),
        )
        .await
        {
            Ok(Ok(tcp)) => {
                let _ = tcp.set_nodelay(true);
                state.doh.promote_ip(target.connect_host, ip);
                connected = Some((tcp, candidate));
                break;
            }
            Ok(Err(err)) => {
                state.doh.demote_ip(target.connect_host, ip);
                last_err = format!("{ip}:{} -> {err}", target.upstream_port);
            }
            Err(_) => {
                state.doh.demote_ip(target.connect_host, ip);
                saw_timeout = true;
                last_err = format!("Connect timeout to {ip}:{}", target.upstream_port);
            }
        }
    }

    let Some((tcp, chosen)) = connected else {
        state.push_log(
            "error",
            target.host,
            if saw_timeout { "timeout" } else { "connect" },
            &last_err,
        );
        return Err(plain_error_response(
            if saw_timeout {
                StatusCode::GATEWAY_TIMEOUT
            } else {
                StatusCode::BAD_GATEWAY
            },
            &format!("Upstream connect failed ({last_err})"),
        ));
    };

    let sni = chosen.sni_domain.as_deref().or(target.sni_override);
    let sni_key = sni.unwrap_or(target.connect_host).to_string();
    let server_name = build_upstream_server_name(sni, target.connect_host, chosen.ip);
    let (resp, sender) = send_http1_over_tls_pooled(
        state,
        target.connector,
        server_name,
        tcp,
        target.host,
        pending_req,
    )
    .await?;
    let pool_key = PoolKey {
        ip: chosen.ip,
        port: target.upstream_port,
        sni: sni_key,
        ignore_cert: target.ignore_cert,
    };
    state.upstream_pool.put(pool_key, sender);
    Ok((resp, chosen.ip))
}

async fn send_http1_over_tls_pooled<IO>(
    state: &Arc<ProxyState>,
    connector: &TlsConnector,
    server_name: ServerName<'static>,
    io: IO,
    host: &str,
    out_req: Request<Full<Bytes>>,
) -> Result<(Response<Incoming>, SendRequest<Full<Bytes>>), Response<Full<Bytes>>>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let tls_stream = match tokio::time::timeout(
        UPSTREAM_TLS_TIMEOUT,
        connector.connect(server_name, io),
    )
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => {
            state.push_log(
                "error",
                host,
                "upstream-tls",
                format!("TLS handshake failed: {err}"),
            );
            return Err(plain_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("Upstream TLS failed: {err}"),
            ));
        }
        Err(_) => {
            return Err(plain_error_response(
                StatusCode::GATEWAY_TIMEOUT,
                "Upstream TLS handshake timed out",
            ));
        }
    };

    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls_stream))
        .await
        .map_err(|err| {
            plain_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("Upstream HTTP/1.1 handshake failed: {err}"),
            )
        })?;
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let resp = sender.send_request(out_req).await.map_err(|err| {
        state.push_log(
            "error",
            host,
            "upstream-http",
            format!("Upstream request failed: {err}"),
        );
        plain_error_response(
            StatusCode::BAD_GATEWAY,
            &format!("Upstream HTTP failed: {err}"),
        )
    })?;
    Ok((resp, sender))
}

#[cfg(test)]
async fn send_http1_over_tls<IO>(
    state: &Arc<ProxyState>,
    connector: &TlsConnector,
    server_name: ServerName<'static>,
    io: IO,
    host: &str,
    out_req: Request<Full<Bytes>>,
) -> Result<Response<Incoming>, Response<Full<Bytes>>>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let tls_stream = match tokio::time::timeout(
        UPSTREAM_TLS_TIMEOUT,
        connector.connect(server_name, io),
    )
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => {
            state.push_log(
                "error",
                host,
                "upstream-tls",
                format!("TLS handshake failed: {err}"),
            );
            return Err(plain_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("Upstream TLS failed: {err}"),
            ));
        }
        Err(_) => {
            return Err(plain_error_response(
                StatusCode::GATEWAY_TIMEOUT,
                "Upstream TLS handshake timed out",
            ));
        }
    };

    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls_stream))
        .await
        .map_err(|err| {
            plain_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("Upstream HTTP/1.1 handshake failed: {err}"),
            )
        })?;
    tokio::spawn(async move {
        let _ = conn.await;
    });

    sender.send_request(out_req).await.map_err(|err| {
        state.push_log(
            "error",
            host,
            "upstream-http",
            format!("Upstream request failed: {err}"),
        );
        plain_error_response(
            StatusCode::BAD_GATEWAY,
            &format!("Upstream HTTP failed: {err}"),
        )
    })
}

fn build_final_response(
    status: StatusCode,
    headers: &HeaderMap,
    body: Bytes,
    strip_encoding_and_csp: bool,
) -> Response<Full<Bytes>> {
    let mut builder = Response::builder().status(status);
    for (name, val) in headers {
        if is_hop_by_hop_header(name)
            || *name == header::CONTENT_LENGTH
            || name.as_str().eq_ignore_ascii_case("alt-svc")
        {
            continue;
        }
        if strip_encoding_and_csp
            && (*name == header::CONTENT_ENCODING
                || *name == header::ETAG
                || *name == header::CACHE_CONTROL
                || name
                    .as_str()
                    .eq_ignore_ascii_case("content-security-policy")
                || name
                    .as_str()
                    .eq_ignore_ascii_case("content-security-policy-report-only"))
        {
            continue;
        }
        builder = builder.header(name, val);
    }
    if strip_encoding_and_csp {
        builder = builder.header(header::CACHE_CONTROL, "no-cache, no-store, must-revalidate");
    }
    builder
        .header(header::CONTENT_LENGTH, body.len())
        .body(Full::new(body))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

fn build_upstream_server_name(
    sni_override: Option<&str>,
    connect_host: &str,
    upstream_ip: IpAddr,
) -> ServerName<'static> {
    if let Some(sni) = sni_override {
        let trimmed = sni.trim();
        if trimmed.is_empty() {
            return ServerName::IpAddress(upstream_ip.into());
        }
        if let Ok(sn) = ServerName::try_from(trimmed.to_string()) {
            return sn;
        }
    }

    ServerName::try_from(connect_host.to_string())
        .unwrap_or_else(|_| ServerName::IpAddress(upstream_ip.into()))
}

pub(crate) fn decompress_body(raw: &[u8], content_encoding: &str) -> Result<Vec<u8>, String> {
    let enc = content_encoding
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let cap = (MAX_INJECTABLE_HTML_BYTES + 1) as u64;
    let out = match enc.as_str() {
        "" | "identity" => {
            if raw.len() > MAX_INJECTABLE_HTML_BYTES {
                return Err("HTML response exceeds injectable size limit".to_string());
            }
            return Ok(raw.to_vec());
        }
        "gzip" | "x-gzip" => {
            let mut dec = GzDecoder::new(raw).take(cap);
            let mut out = Vec::new();
            dec.read_to_end(&mut out)
                .map_err(|e| format!("gzip decompression failed: {e}"))?;
            out
        }
        "deflate" => {
            let mut out = Vec::new();
            let mut zlib = ZlibDecoder::new(raw).take(cap);
            if zlib.read_to_end(&mut out).is_ok() {
                out
            } else {
                out.clear();
                let mut raw_def = DeflateDecoder::new(raw).take(cap);
                raw_def
                    .read_to_end(&mut out)
                    .map_err(|e| format!("deflate decompression failed: {e}"))?;
                out
            }
        }
        "br" => {
            let mut dec = brotli::Decompressor::new(raw, 4096).take(cap);
            let mut out = Vec::new();
            dec.read_to_end(&mut out)
                .map_err(|e| format!("brotli decompression failed: {e}"))?;
            out
        }
        other => return Err(format!("Unsupported Content-Encoding `{other}`")),
    };

    if out.len() > MAX_INJECTABLE_HTML_BYTES {
        return Err("Decompressed HTML exceeds injectable size limit".to_string());
    }
    Ok(out)
}

fn build_upstream_request(
    method: &Method,
    pq: &str,
    headers: &HeaderMap,
    host: &str,
    should_consider_inject: bool,
    req_bytes: Bytes,
) -> Result<Request<Full<Bytes>>, Response<Full<Bytes>>> {
    let out_uri: Uri = pq.parse().unwrap_or_else(|_| Uri::from_static("/"));
    let mut out_builder = Request::builder().method(method.clone()).uri(out_uri);
    let mut has_host = false;
    let mut has_accept_encoding = false;
    for (name, val) in headers {
        if is_hop_by_hop_header(name)
            || *name == header::CONTENT_LENGTH
            || is_proxy_leakage_header(name)
        {
            continue;
        }
        // Prevent 304 Not Modified on injectable HTML pages so the browser never skips injected scripts.
        if should_consider_inject
            && (*name == header::IF_NONE_MATCH || *name == header::IF_MODIFIED_SINCE)
        {
            continue;
        }
        if *name == header::HOST {
            has_host = true;
            // Always preserve the original requested Steam `Host` header for Akamai domain fronting!
            if let Ok(hv) = HeaderValue::from_str(host) {
                out_builder = out_builder.header(header::HOST, hv);
            } else {
                out_builder = out_builder.header(name, val);
            }
            continue;
        }
        if should_consider_inject && *name == header::ACCEPT_ENCODING {
            has_accept_encoding = true;
            out_builder = out_builder.header(header::ACCEPT_ENCODING, "gzip, deflate");
            continue;
        }
        out_builder = out_builder.header(name, val);
    }
    if should_consider_inject && !has_accept_encoding {
        out_builder = out_builder.header(header::ACCEPT_ENCODING, "gzip, deflate");
    }
    if !has_host && let Ok(hv) = HeaderValue::from_str(host) {
        out_builder = out_builder.header(header::HOST, hv);
    }
    if !req_bytes.is_empty() {
        out_builder = out_builder.header(header::CONTENT_LENGTH, req_bytes.len());
    }

    out_builder.body(Full::new(req_bytes)).map_err(|_| {
        plain_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to construct upstream HTTP request",
        )
    })
}

fn is_proxy_leakage_header(name: &HeaderName) -> bool {
    let s = name.as_str();
    s.eq_ignore_ascii_case("x-forwarded-for")
        || s.eq_ignore_ascii_case("x-forwarded-host")
        || s.eq_ignore_ascii_case("x-forwarded-proto")
        || s.eq_ignore_ascii_case("x-real-ip")
        || s.eq_ignore_ascii_case("forwarded")
        || s.eq_ignore_ascii_case("via")
}

/// Returns `true` only when a request looks like a top-level HTML document navigation
/// eligible for userscript injection (avoiding cache-busting on JS/CSS/images/XHR).
pub(crate) fn is_html_document_request(method: &Method, pq: &str, headers: &HeaderMap) -> bool {
    if *method != Method::GET {
        return false;
    }
    if let Some(dest) = headers
        .get("sec-fetch-dest")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        && !dest.is_empty()
    {
        return dest.eq_ignore_ascii_case("document")
            || dest.eq_ignore_ascii_case("iframe")
            || dest.eq_ignore_ascii_case("frame");
    }
    if let Some(xhr) = headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        && xhr.eq_ignore_ascii_case("xmlhttprequest")
    {
        return false;
    }
    let path_only = pq.split('?').next().unwrap_or(pq).to_ascii_lowercase();
    for ext in [
        ".js", ".mjs", ".css", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".ico", ".woff",
        ".woff2", ".ttf", ".json", ".xml", ".mp4", ".webm", ".vdf", ".zip",
    ] {
        if path_only.ends_with(ext) {
            return false;
        }
    }
    match headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()) {
        Some(accept) => {
            let lower = accept.to_ascii_lowercase();
            lower.contains("text/html") || lower.contains("*/*")
        }
        None => true,
    }
}

fn is_steam_community_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("steamcommunity.com")
        || host.eq_ignore_ascii_case("www.steamcommunity.com")
}

fn is_valid_steam_login_secure(val: &str) -> bool {
    let trimmed = val.trim();
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("deleted") && trimmed.len() >= 16
}

pub(crate) fn capture_steam_session_from_headers(
    slot: &Mutex<Option<(String, String)>>,
    headers: &HeaderMap,
) {
    let mut secure = None;
    let mut session_id = String::new();
    for cookie_val in headers.get_all(header::COOKIE) {
        let Ok(cookie_header) = cookie_val.to_str() else {
            continue;
        };
        for part in cookie_header.split(';') {
            let Some((k, v)) = part.trim().split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            if key == "steamLoginSecure" && is_valid_steam_login_secure(val) {
                secure = Some(val.to_string());
            } else if key == "sessionid" && !val.is_empty() && !val.eq_ignore_ascii_case("deleted")
            {
                session_id = val.to_string();
            }
        }
    }
    if let Some(sec) = secure
        && let Ok(mut guard) = slot.lock()
    {
        let merged_sid = if !session_id.is_empty() {
            session_id
        } else {
            guard.as_ref().map(|(_, s)| s.clone()).unwrap_or_default()
        };
        *guard = Some((sec, merged_sid));
    }
}

pub(crate) fn capture_steam_session_from_set_cookies(
    slot: &Mutex<Option<(String, String)>>,
    headers: &HeaderMap,
) {
    let mut secure = None;
    let mut session_id = String::new();
    for set_cookie in headers.get_all(header::SET_COOKIE) {
        let Ok(raw) = set_cookie.to_str() else {
            continue;
        };
        let Some(first_pair) = raw.split(';').next() else {
            continue;
        };
        let Some((k, v)) = first_pair.trim().split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key == "steamLoginSecure" && is_valid_steam_login_secure(val) {
            secure = Some(val.to_string());
        } else if key == "sessionid" && !val.is_empty() && !val.eq_ignore_ascii_case("deleted") {
            session_id = val.to_string();
        }
    }
    if let Some(sec) = secure
        && let Ok(mut guard) = slot.lock()
    {
        let merged_sid = if !session_id.is_empty() {
            session_id
        } else {
            guard.as_ref().map(|(_, s)| s.clone()).unwrap_or_default()
        };
        *guard = Some((sec, merged_sid));
    }
}
