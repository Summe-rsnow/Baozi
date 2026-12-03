//! Async Tokio + Hyper 1 + `tokio-rustls` dual-mode local proxy server (`Hosts443` & `SystemProxy`).

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::Utc;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use http::{header, HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig, SignatureScheme};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use tokio::io::{copy_bidirectional, AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::scripts::{self, UserScript, GM_XHR_ENDPOINT};

use super::cert::DynamicCertResolver;
use super::config::{
    normalize_host, AccelerateRule, AcceleratorConfig, ProxyMode, ProxyType,
    DEFAULT_STEAM_FRONT_DOMAIN, FALLBACK_STEAM_FRONT_DOMAIN,
};
use super::doh::DohResolver;
use super::{ProxyLogEntry, ProxyStats};

const MAX_LOG_ENTRIES: usize = 500;
const MAX_INJECTABLE_HTML_BYTES: usize = 16 * 1024 * 1024;
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const UPSTREAM_TLS_TIMEOUT: Duration = Duration::from_secs(8);

/// Internal atomic counters shared across async tasks.
#[derive(Debug, Default)]
pub(crate) struct ProxyMetrics {
    pub active_connections: AtomicU64,
    pub requests_total: AtomicU64,
    pub requests_proxied: AtomicU64,
    pub scripts_injected: AtomicU64,
    pub bytes_transferred: AtomicU64,
}

impl ProxyMetrics {
    pub fn reset(&self) {
        self.active_connections.store(0, Ordering::Relaxed);
        self.requests_total.store(0, Ordering::Relaxed);
        self.requests_proxied.store(0, Ordering::Relaxed);
        self.scripts_injected.store(0, Ordering::Relaxed);
        self.bytes_transferred.store(0, Ordering::Relaxed);
    }

    pub fn snapshot(
        &self,
        running: bool,
        mode: Option<ProxyMode>,
        listen_addr: Option<String>,
        started_at: Option<Instant>,
    ) -> ProxyStats {
        ProxyStats {
            running,
            mode,
            listen_addr,
            active_connections: self.active_connections.load(Ordering::Relaxed),
            requests_total: self.requests_total.load(Ordering::Relaxed),
            requests_proxied: self.requests_proxied.load(Ordering::Relaxed),
            scripts_injected: self.scripts_injected.load(Ordering::Relaxed),
            bytes_transferred: self.bytes_transferred.load(Ordering::Relaxed),
            uptime_secs: started_at.map(|t| t.elapsed().as_secs()).unwrap_or(0),
        }
    }
}

pub(crate) struct ProxyState {
    pub config: AcceleratorConfig,
    pub script_injection_enabled: Arc<AtomicBool>,
    pub scripts: Arc<RwLock<Vec<UserScript>>>,
    pub tls_acceptor: TlsAcceptor,
    pub verified_connector: TlsConnector,
    pub insecure_connector: TlsConnector,
    pub doh: Arc<DohResolver>,
    pub metrics: Arc<ProxyMetrics>,
    pub logs: Arc<Mutex<VecDeque<ProxyLogEntry>>>,
    /// Passively captured `(steamLoginSecure, sessionid)` from `steamcommunity.com` requests
    /// so Baozi's native card farmer can scan badges without asking the user to type passwords.
    pub captured_steam_session: Arc<Mutex<Option<(String, String)>>>,
    pub upstream_port_override: Option<u16>,
    #[cfg(test)]
    pub test_upstream_connector:
        Option<Arc<dyn Fn(String, u16) -> tokio::io::DuplexStream + Send + Sync>>,
}

impl ProxyState {
    pub fn new(
        config: AcceleratorConfig,
        scripts: Vec<UserScript>,
        cert_resolver: Arc<DynamicCertResolver>,
        metrics: Arc<ProxyMetrics>,
        logs: Arc<Mutex<VecDeque<ProxyLogEntry>>>,
        upstream_port_override: Option<u16>,
    ) -> Result<Self, String> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());

        let server_cfg = ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("Failed to configure TLS server protocol versions: {e}"))?
            .with_no_client_auth()
            .with_cert_resolver(cert_resolver);

        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

        let verified_cfg = ClientConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("Failed to configure verified TLS client: {e}"))?
            .with_root_certificates(root_store)
            .with_no_client_auth();

        let insecure_cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("Failed to configure insecure TLS client: {e}"))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoCertVerification))
            .with_no_client_auth();

        let doh = Arc::new(DohResolver::new(config.doh_url.clone()));

        let script_injection_enabled = Arc::new(AtomicBool::new(config.enable_script_injection));
        let scripts = Arc::new(RwLock::new(scripts));

        Ok(Self {
            config,
            script_injection_enabled,
            scripts,
            tls_acceptor: TlsAcceptor::from(Arc::new(server_cfg)),
            verified_connector: TlsConnector::from(Arc::new(verified_cfg)),
            insecure_connector: TlsConnector::from(Arc::new(insecure_cfg)),
            doh,
            metrics,
            logs,
            captured_steam_session: Arc::new(Mutex::new(None)),
            upstream_port_override,
            #[cfg(test)]
            test_upstream_connector: None,
        })
    }

    pub fn push_log(&self, level: &str, host: &str, action: &str, detail: impl Into<String>) {
        let entry = ProxyLogEntry {
            timestamp: Utc::now().format("%H:%M:%S").to_string(),
            level: level.to_string(),
            host: host.to_string(),
            action: action.to_string(),
            detail: detail.into(),
        };
        if let Ok(mut guard) = self.logs.lock() {
            if guard.len() >= MAX_LOG_ENTRIES {
                guard.pop_front();
            }
            guard.push_back(entry);
        }
    }
}

/// Custom `rustls` verifier allowing FakeSNI / empty-SNI / CDN IP-fronting rules when explicitly opted in.
#[derive(Debug)]
struct NoCertVerification;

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
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

struct ActiveConnGuard(Arc<ProxyMetrics>);

impl ActiveConnGuard {
    fn enter(metrics: &Arc<ProxyMetrics>) -> Self {
        metrics.active_connections.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(metrics))
    }
}

impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.0.active_connections.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Runs the Mode A (`Hosts443`) TLS reverse proxy accept loop until `shutdown` signals `true`.
pub(crate) async fn run_hosts443_server(
    https_listener: TcpListener,
    http_listener: Option<TcpListener>,
    state: Arc<ProxyState>,
    mut shutdown: watch::Receiver<bool>,
) {
    if let Some(http80) = http_listener {
        let mut http_shutdown = shutdown.clone();
        let http_state = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = http_shutdown.changed() => break,
                    accept_res = http80.accept() => {
                        let Ok((stream, _)) = accept_res else { continue; };
                        let st = Arc::clone(&http_state);
                        tokio::spawn(async move {
                            let _guard = ActiveConnGuard::enter(&st.metrics);
                            let svc = service_fn(move |req: Request<Incoming>| {
                                let host = req
                                    .headers()
                                    .get(header::HOST)
                                    .and_then(|v| v.to_str().ok())
                                    .unwrap_or("store.steampowered.com")
                                    .to_string();
                                let clean_host = normalize_host(&host);
                                let pq = req
                                    .uri()
                                    .path_and_query()
                                    .map(|p| p.as_str())
                                    .unwrap_or("/");
                                let location = format!("https://{clean_host}{pq}");
                                async move {
                                    Ok::<_, std::convert::Infallible>(
                                        Response::builder()
                                            .status(StatusCode::MOVED_PERMANENTLY)
                                            .header(header::LOCATION, location)
                                            .header(header::CONTENT_LENGTH, "0")
                                            .body(Full::new(Bytes::new()))
                                            .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()))),
                                    )
                                }
                            });
                            let _ = hyper::server::conn::http1::Builder::new()
                                .serve_connection(TokioIo::new(stream), svc)
                                .await;
                        });
                    }
                }
            }
        });
    }

    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            accept_res = https_listener.accept() => {
                let Ok((tcp, _peer)) = accept_res else { continue; };
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    let _guard = ActiveConnGuard::enter(&st.metrics);
                    serve_tls_reverse_proxy_io(tcp, st, None).await;
                });
            }
        }
    }
}

/// Runs the Mode B (`SystemProxy`) HTTP/HTTPS MITM proxy accept loop until `shutdown` signals `true`.
pub(crate) async fn run_system_proxy_server(
    listener: TcpListener,
    state: Arc<ProxyState>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            accept_res = listener.accept() => {
                let Ok((tcp, _peer)) = accept_res else { continue; };
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    let _guard = ActiveConnGuard::enter(&st.metrics);
                    serve_system_proxy_io(tcp, st).await;
                });
            }
        }
    }
}

pub(crate) async fn serve_system_proxy_io<IO>(io: IO, state: Arc<ProxyState>)
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let st_svc = Arc::clone(&state);
    let svc = service_fn(move |req: Request<Incoming>| {
        let st_inner = Arc::clone(&st_svc);
        async move {
            Ok::<_, std::convert::Infallible>(handle_system_proxy_request(req, st_inner).await)
        }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .preserve_header_case(true)
        .title_case_headers(true)
        .serve_connection(TokioIo::new(io), svc)
        .with_upgrades()
        .await;
}

pub(crate) async fn serve_tls_reverse_proxy_io<IO>(
    io: IO,
    state: Arc<ProxyState>,
    forced_host: Option<String>,
) where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let tls_stream = match state.tls_acceptor.accept(io).await {
        Ok(s) => s,
        Err(err) => {
            state.push_log("warn", forced_host.as_deref().unwrap_or("-"), "tls-accept", format!("TLS handshake failed: {err}"));
            return;
        }
    };

    let sni_host = tls_stream
        .get_ref()
        .1
        .server_name()
        .map(|s| s.to_string())
        .or(forced_host);

    let st = Arc::clone(&state);
    let svc = service_fn(move |req: Request<Incoming>| {
        let st_inner = Arc::clone(&st);
        let fallback_host = sni_host.clone();
        async move {
            Ok::<_, std::convert::Infallible>(
                handle_https_request(req, st_inner, fallback_host).await,
            )
        }
    });

    let _ = hyper::server::conn::http1::Builder::new()
        .preserve_header_case(true)
        .serve_connection(TokioIo::new(tls_stream), svc)
        .await;
}

async fn handle_system_proxy_request(
    req: Request<Incoming>,
    state: Arc<ProxyState>,
) -> Response<Full<Bytes>> {
    if req.method() == Method::CONNECT {
        let Some(authority) = req.uri().authority().map(|a| a.to_string()) else {
            return plain_error_response(StatusCode::BAD_REQUEST, "Missing CONNECT authority");
        };
        let (target_host, target_port) = split_authority(&authority, 443);
        let matched_steam = state
            .config
            .match_host(&target_host)
            .is_some_and(|r| r.proxy_type != ProxyType::Direct);

        let st = Arc::clone(&state);
        if matched_steam && (target_port == 443 || state.upstream_port_override.is_some()) {
            state.push_log("info", &target_host, "connect-mitm", format!("Intercepting Steam TLS tunnel for {authority}"));
            tokio::spawn(async move {
                if let Ok(upgraded) = hyper::upgrade::on(req).await {
                    let io = TokioIo::new(upgraded);
                    match st.tls_acceptor.accept(io).await {
                        Ok(tls_stream) => {
                            let sni_host = tls_stream
                                .get_ref()
                                .1
                                .server_name()
                                .map(|s| s.to_string())
                                .or_else(|| Some(target_host.clone()));
                            let st_inner = Arc::clone(&st);
                            let svc = service_fn(move |inner_req: Request<Incoming>| {
                                let st_req = Arc::clone(&st_inner);
                                let h = sni_host.clone();
                                async move {
                                    Ok::<_, std::convert::Infallible>(
                                        handle_https_request(inner_req, st_req, h).await,
                                    )
                                }
                            });
                            let _ = hyper::server::conn::http1::Builder::new()
                                .preserve_header_case(true)
                                .serve_connection(TokioIo::new(tls_stream), svc)
                                .await;
                        }
                        Err(err) => {
                            st.push_log("warn", &target_host, "mitm-tls", format!("MITM TLS accept failed: {err}"));
                        }
                    }
                }
            });
        } else {
            // Transparent TCP tunnel for all non-Steam domains (zero decryption!)
            tokio::spawn(async move {
                if let Ok(upgraded) = hyper::upgrade::on(req).await {
                    let mut client_io = TokioIo::new(upgraded);
                    #[cfg(test)]
                    if let Some(ref connector_fn) = st.test_upstream_connector {
                        let mut upstream = connector_fn(target_host.clone(), target_port);
                        if let Ok((up, down)) = copy_bidirectional(&mut client_io, &mut upstream).await {
                            st.metrics
                                .bytes_transferred
                                .fetch_add(up + down, Ordering::Relaxed);
                        }
                        return;
                    }
                    if let Ok(Ok(mut upstream)) = tokio::time::timeout(
                        UPSTREAM_CONNECT_TIMEOUT,
                        TcpStream::connect((target_host.as_str(), target_port)),
                    )
                    .await
                        && let Ok((up, down)) =
                            copy_bidirectional(&mut client_io, &mut upstream).await
                    {
                        st.metrics
                            .bytes_transferred
                            .fetch_add(up + down, Ordering::Relaxed);
                    }
                }
            });
        }

        return Response::builder()
            .status(StatusCode::OK)
            .body(Full::new(Bytes::new()))
            .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())));
    }

    // Plain HTTP request arriving at SystemProxy
    let host = req
        .uri()
        .host()
        .map(|h| h.to_string())
        .or_else(|| {
            req.headers()
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .map(normalize_host)
        })
        .unwrap_or_default();

    if state.config.enable_http80_redirect && state.config.match_host(&host).is_some() {
        let pq = req
            .uri()
            .path_and_query()
            .map(|p| p.as_str())
            .unwrap_or("/");
        return Response::builder()
            .status(StatusCode::MOVED_PERMANENTLY)
            .header(header::LOCATION, format!("https://{host}{pq}"))
            .header(header::CONTENT_LENGTH, "0")
            .body(Full::new(Bytes::new()))
            .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())));
    }

    // Forward unmatched plain HTTP request directly
    forward_plain_http(req, &state).await
}

async fn forward_plain_http(
    req: Request<Incoming>,
    state: &Arc<ProxyState>,
) -> Response<Full<Bytes>> {
    let Some(host) = req.uri().host().map(|h| h.to_string()) else {
        return plain_error_response(StatusCode::BAD_REQUEST, "Missing host in HTTP proxy request");
    };
    let port = req.uri().port_u16().unwrap_or(80);
    let stream = match tokio::time::timeout(
        UPSTREAM_CONNECT_TIMEOUT,
        TcpStream::connect((host.as_str(), port)),
    )
    .await
    {
        Ok(Ok(s)) => s,
        _ => return plain_error_response(StatusCode::BAD_GATEWAY, "Failed to connect to HTTP upstream"),
    };

    let (parts, body) = req.into_parts();
    let body_bytes = match body.collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => return plain_error_response(StatusCode::BAD_REQUEST, "Failed to read request body"),
    };

    let pq = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/");
    let mut out_builder = Request::builder().method(parts.method).uri(pq);
    for (name, val) in &parts.headers {
        if is_hop_by_hop_header(name) {
            continue;
        }
        out_builder = out_builder.header(name, val);
    }
    let Ok(out_req) = out_builder.body(Full::new(body_bytes)) else {
        return plain_error_response(StatusCode::INTERNAL_SERVER_ERROR, "Failed to build upstream request");
    };

    let Ok((mut sender, conn)) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await else {
        return plain_error_response(StatusCode::BAD_GATEWAY, "Upstream HTTP handshake failed");
    };
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let Ok(resp) = sender.send_request(out_req).await else {
        return plain_error_response(StatusCode::BAD_GATEWAY, "Upstream HTTP request failed");
    };
    let (r_parts, r_body) = resp.into_parts();
    let r_bytes = r_body.collect().await.map(|c| c.to_bytes()).unwrap_or_default();
    state
        .metrics
        .bytes_transferred
        .fetch_add(r_bytes.len() as u64, Ordering::Relaxed);

    let mut resp_builder = Response::builder().status(r_parts.status);
    for (name, val) in &r_parts.headers {
        if is_hop_by_hop_header(name) || *name == header::CONTENT_LENGTH {
            continue;
        }
        resp_builder = resp_builder.header(name, val);
    }
    resp_builder
        .header(header::CONTENT_LENGTH, r_bytes.len())
        .body(Full::new(r_bytes))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

async fn handle_https_request(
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

    // Passively observe Steam Community login cookies for Baozi's native card farmer (never logged).
    if (host.eq_ignore_ascii_case("steamcommunity.com")
        || host.eq_ignore_ascii_case("www.steamcommunity.com"))
        && let Some(cookie_str) = req
            .headers()
            .get(header::COOKIE)
            .and_then(|v| v.to_str().ok())
    {
        capture_steam_session_cookie(&state.captured_steam_session, cookie_str);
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
    let candidate_ips = match tokio::task::spawn_blocking(move || {
        let mut ips = doh.resolve_ips(&resolve_host, forward_ip.as_deref())?;
        // When using the primary Steam Akamai edge host without a pinned IP, append secondary edge
        // IPs as automatic fallback in case a single Akamai edge node drops TCP SYN.
        if forward_ip.is_none()
            && resolve_host.eq_ignore_ascii_case(DEFAULT_STEAM_FRONT_DOMAIN)
            && let Ok(extra) = doh.resolve_ips(FALLBACK_STEAM_FRONT_DOMAIN, None)
        {
            for ip in extra {
                if !ips.contains(&ip) {
                    ips.push(ip);
                }
            }
        }
        Ok::<Vec<IpAddr>, String>(ips)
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
            return plain_error_response(StatusCode::BAD_GATEWAY, &format!("DNS resolution failed: {err}"));
        }
        Err(err) => {
            return plain_error_response(StatusCode::BAD_GATEWAY, &format!("DNS task error: {err}"));
        }
    };

    let upstream_port = state.upstream_port_override.unwrap_or(443);
    let sni_override = matched_rule
        .as_ref()
        .and_then(|r| r.sni_override.clone());
    let ignore_cert = matched_rule
        .as_ref()
        .map(|r| r.ignore_ssl_cert_verification)
        .unwrap_or(false);
    let connector = if ignore_cert {
        &state.insecure_connector
    } else {
        &state.verified_connector
    };

    let active_scripts: Vec<UserScript> = if state.script_injection_enabled.load(Ordering::Relaxed) {
        state
            .scripts
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let should_consider_inject = active_scripts
        .iter()
        .any(|s| s.enabled && scripts::url_matches_script(&full_url, s));

    let (parts, req_body) = req.into_parts();
    let req_bytes = match req_body.collect().await {
        Ok(c) => c.to_bytes(),
        Err(err) => {
            return plain_error_response(StatusCode::BAD_REQUEST, &format!("Request body read error: {err}"));
        }
    };

    let out_uri: Uri = pq.parse().unwrap_or_else(|_| Uri::from_static("/"));
    let mut out_builder = Request::builder().method(parts.method).uri(out_uri);
    let mut has_host = false;
    let mut has_accept_encoding = false;
    for (name, val) in &parts.headers {
        if is_hop_by_hop_header(name) || *name == header::CONTENT_LENGTH {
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
            if let Ok(hv) = HeaderValue::from_str(&host) {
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
    if !has_host
        && let Ok(hv) = HeaderValue::from_str(&host)
    {
        out_builder = out_builder.header(header::HOST, hv);
    }
    if !req_bytes.is_empty() {
        out_builder = out_builder.header(header::CONTENT_LENGTH, req_bytes.len());
    }

    let Ok(out_req) = out_builder.body(Full::new(req_bytes)) else {
        return plain_error_response(StatusCode::INTERNAL_SERVER_ERROR, "Failed to construct upstream HTTP request");
    };

    let (upstream_resp, upstream_ip) = match send_upstream_https_request(
        &state,
        connector,
        sni_override.as_deref(),
        &connect_host,
        &candidate_ips,
        upstream_port,
        &host,
        out_req,
    )
    .await
    {
        Ok(r) => r,
        Err(err_resp) => return err_resp,
    };

    let (resp_parts, resp_body) = upstream_resp.into_parts();
    let raw_resp_bytes = match resp_body.collect().await {
        Ok(c) => c.to_bytes(),
        Err(err) => {
            return plain_error_response(StatusCode::BAD_GATEWAY, &format!("Upstream body read error: {err}"));
        }
    };

    state.metrics.requests_proxied.fetch_add(1, Ordering::Relaxed);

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
                let (modified_html, injected_count) =
                    scripts::inject_scripts_into_html(&html, &full_url, &active_scripts);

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

    build_final_response(resp_parts.status, &resp_parts.headers, raw_resp_bytes, false)
}

#[allow(clippy::too_many_arguments)]
async fn send_upstream_https_request(
    state: &Arc<ProxyState>,
    connector: &TlsConnector,
    sni_override: Option<&str>,
    connect_host: &str,
    candidate_ips: &[IpAddr],
    upstream_port: u16,
    host: &str,
    out_req: Request<Full<Bytes>>,
) -> Result<(Response<Incoming>, IpAddr), Response<Full<Bytes>>> {
    #[cfg(test)]
    if let Some(ref connector_fn) = state.test_upstream_connector {
        let first_ip = candidate_ips[0];
        let server_name = build_upstream_server_name(sni_override, connect_host, first_ip);
        let stream = connector_fn(first_ip.to_string(), upstream_port);
        let resp = send_http1_over_tls(state, connector, server_name, stream, host, out_req).await?;
        return Ok((resp, first_ip));
    }

    let mut connected: Option<(TcpStream, IpAddr)> = None;
    let mut last_err = String::new();
    let mut saw_timeout = false;

    for &ip in candidate_ips.iter().take(4) {
        match tokio::time::timeout(
            UPSTREAM_CONNECT_TIMEOUT,
            TcpStream::connect(SocketAddr::new(ip, upstream_port)),
        )
        .await
        {
            Ok(Ok(tcp)) => {
                let _ = tcp.set_nodelay(true);
                state.doh.promote_ip(connect_host, ip);
                connected = Some((tcp, ip));
                break;
            }
            Ok(Err(err)) => {
                state.doh.demote_ip(connect_host, ip);
                last_err = format!("{ip}:{upstream_port} -> {err}");
            }
            Err(_) => {
                state.doh.demote_ip(connect_host, ip);
                saw_timeout = true;
                last_err = format!("Connect timeout to {ip}:{upstream_port}");
            }
        }
    }

    let Some((tcp, chosen_ip)) = connected else {
        state.push_log(
            "error",
            host,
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

    let server_name = build_upstream_server_name(sni_override, connect_host, chosen_ip);
    let resp = send_http1_over_tls(state, connector, server_name, tcp, host, out_req).await?;
    Ok((resp, chosen_ip))
}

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
                || name.as_str().eq_ignore_ascii_case("content-security-policy")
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

#[derive(Debug, Deserialize)]
struct GmXhrRequest {
    url: String,
    #[serde(default = "default_get")]
    method: String,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

fn default_get() -> String {
    "GET".to_string()
}

#[derive(Debug, Serialize)]
struct GmXhrResponse {
    status: u16,
    #[serde(rename = "statusText")]
    status_text: String,
    #[serde(rename = "responseHeaders")]
    response_headers: String,
    #[serde(rename = "responseText")]
    response_text: String,
    #[serde(rename = "finalUrl")]
    final_url: String,
}

async fn handle_gm_xhr_request(
    req: Request<Incoming>,
    state: &Arc<ProxyState>,
) -> Response<Full<Bytes>> {
    if req.method() == Method::OPTIONS {
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header("Access-Control-Allow-Origin", "*")
            .header("Access-Control-Allow-Methods", "POST, OPTIONS")
            .header("Access-Control-Allow-Headers", "Content-Type")
            .header(header::CONTENT_LENGTH, "0")
            .body(Full::new(Bytes::new()))
            .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())));
    }

    if req.method() != Method::POST {
        return gm_xhr_json_response(
            StatusCode::METHOD_NOT_ALLOWED,
            serde_json::json!({ "error": "GM_xmlhttpRequest bridge requires POST" }).to_string(),
        );
    }

    let body_bytes = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(err) => {
            return gm_xhr_json_response(
                StatusCode::BAD_REQUEST,
                serde_json::json!({ "error": format!("Failed to read body: {err}") }).to_string(),
            );
        }
    };

    let xhr_req: GmXhrRequest = match serde_json::from_slice(&body_bytes) {
        Ok(r) => r,
        Err(err) => {
            return gm_xhr_json_response(
                StatusCode::BAD_REQUEST,
                serde_json::json!({ "error": format!("Invalid GM_xhr JSON: {err}") }).to_string(),
            );
        }
    };

    let url_lower = xhr_req.url.trim().to_ascii_lowercase();
    if !url_lower.starts_with("http://") && !url_lower.starts_with("https://") {
        return gm_xhr_json_response(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "error": "Only http:// and https:// URLs are permitted" })
                .to_string(),
        );
    }

    state.push_log("info", "gm_xhr", &xhr_req.method, xhr_req.url.clone());

    let result = tokio::task::spawn_blocking(move || execute_gm_xhr(xhr_req)).await;
    match result {
        Ok(Ok(resp)) => gm_xhr_json_response(
            StatusCode::OK,
            serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string()),
        ),
        Ok(Err(err)) => gm_xhr_json_response(
            StatusCode::BAD_GATEWAY,
            serde_json::json!({ "error": err }).to_string(),
        ),
        Err(err) => gm_xhr_json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            serde_json::json!({ "error": format!("Task join error: {err}") }).to_string(),
        ),
    }
}

fn execute_gm_xhr(req: GmXhrRequest) -> Result<GmXhrResponse, String> {
    let timeout_ms = req.timeout_ms.unwrap_or(15_000).clamp(1_000, 30_000);
    let cfg = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(timeout_ms)))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(cfg);

    let method = req.method.trim().to_ascii_uppercase();
    let mut response = match method.as_str() {
        "POST" => {
            let mut b = agent.post(&req.url);
            for (k, v) in &req.headers {
                b = b.header(k.as_str(), v.as_str());
            }
            b.send(req.data.as_deref().unwrap_or(""))
        }
        "PUT" => {
            let mut b = agent.put(&req.url);
            for (k, v) in &req.headers {
                b = b.header(k.as_str(), v.as_str());
            }
            b.send(req.data.as_deref().unwrap_or(""))
        }
        "PATCH" => {
            let mut b = agent.patch(&req.url);
            for (k, v) in &req.headers {
                b = b.header(k.as_str(), v.as_str());
            }
            b.send(req.data.as_deref().unwrap_or(""))
        }
        "DELETE" => {
            let mut b = agent.delete(&req.url);
            for (k, v) in &req.headers {
                b = b.header(k.as_str(), v.as_str());
            }
            b.call()
        }
        "HEAD" => {
            let mut b = agent.head(&req.url);
            for (k, v) in &req.headers {
                b = b.header(k.as_str(), v.as_str());
            }
            b.call()
        }
        _ => {
            let mut b = agent.get(&req.url);
            for (k, v) in &req.headers {
                b = b.header(k.as_str(), v.as_str());
            }
            b.call()
        }
    }
    .map_err(|e| format!("Upstream GM_xmlhttpRequest failed: {e}"))?;

    let status = response.status();
    let mut header_lines = String::new();
    for (k, v) in response.headers() {
        if let Ok(vs) = v.to_str() {
            header_lines.push_str(k.as_str());
            header_lines.push_str(": ");
            header_lines.push_str(vs);
            header_lines.push_str("\r\n");
        }
    }
    let response_text = response
        .body_mut()
        .read_to_string()
        .unwrap_or_default();

    Ok(GmXhrResponse {
        status: status.as_u16(),
        status_text: status.canonical_reason().unwrap_or("").to_string(),
        response_headers: header_lines,
        response_text,
        final_url: req.url,
    })
}

fn gm_xhr_json_response(status: StatusCode, body: String) -> Response<Full<Bytes>> {
    let bytes = Bytes::from(body.into_bytes());
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header("Access-Control-Allow-Origin", "*")
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(Full::new(bytes))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

fn plain_error_response(status: StatusCode, msg: &str) -> Response<Full<Bytes>> {
    let bytes = Bytes::from(msg.as_bytes().to_vec());
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(Full::new(bytes))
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
            // Per RFC 6066, using IpAddress causes rustls to omit the TLS SNI extension (empty SNI bypass).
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

    match enc.as_str() {
        "" | "identity" => Ok(raw.to_vec()),
        "gzip" | "x-gzip" => {
            let mut dec = GzDecoder::new(raw);
            let mut out = Vec::new();
            dec.read_to_end(&mut out)
                .map_err(|e| format!("gzip decompression failed: {e}"))?;
            Ok(out)
        }
        "deflate" => {
            let mut out = Vec::new();
            let mut zlib = ZlibDecoder::new(raw);
            if zlib.read_to_end(&mut out).is_ok() {
                return Ok(out);
            }
            out.clear();
            let mut raw_def = DeflateDecoder::new(raw);
            raw_def
                .read_to_end(&mut out)
                .map_err(|e| format!("deflate decompression failed: {e}"))?;
            Ok(out)
        }
        "br" => {
            let mut dec = brotli::Decompressor::new(raw, 4096);
            let mut out = Vec::new();
            dec.read_to_end(&mut out)
                .map_err(|e| format!("brotli decompression failed: {e}"))?;
            Ok(out)
        }
        other => Err(format!("Unsupported Content-Encoding `{other}`")),
    }
}

fn is_hop_by_hop_header(name: &HeaderName) -> bool {
    let s = name.as_str();
    s.eq_ignore_ascii_case("connection")
        || s.eq_ignore_ascii_case("keep-alive")
        || s.eq_ignore_ascii_case("proxy-authenticate")
        || s.eq_ignore_ascii_case("proxy-authorization")
        || s.eq_ignore_ascii_case("proxy-connection")
        || s.eq_ignore_ascii_case("te")
        || s.eq_ignore_ascii_case("trailer")
        || s.eq_ignore_ascii_case("transfer-encoding")
        || s.eq_ignore_ascii_case("upgrade")
}

fn split_authority(authority: &str, default_port: u16) -> (String, u16) {
    let trimmed = authority.trim();
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some((ip, tail)) = rest.split_once(']')
    {
        let port = tail
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        return (ip.to_string(), port);
    }
    if let Some((h, p)) = trimmed.rsplit_once(':')
        && let Ok(port) = p.parse::<u16>()
    {
        return (h.to_ascii_lowercase(), port);
    }
    (trimmed.to_ascii_lowercase(), default_port)
}

fn capture_steam_session_cookie(
    slot: &Mutex<Option<(String, String)>>,
    cookie_header: &str,
) {
    let mut secure = None;
    let mut session_id = String::new();
    for part in cookie_header.split(';') {
        let Some((k, v)) = part.trim().split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key == "steamLoginSecure" && !val.is_empty() {
            secure = Some(val.to_string());
        } else if key == "sessionid" && !val.is_empty() {
            session_id = val.to_string();
        }
    }
    if let Some(sec) = secure
        && let Ok(mut guard) = slot.lock()
    {
        *guard = Some((sec, session_id));
    }
}
