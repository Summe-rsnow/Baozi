//! Steam-only dual-mode network accelerator (`Hosts443` TLS reverse proxy & `SystemProxy` MITM proxy).

pub mod cert;
pub mod config;
pub mod doh;
pub mod elevate;
pub mod hosts;
pub mod proxy;
pub mod sysproxy;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::watch;

use crate::scripts::UserScript;

pub use cert::{
    cert_dir, ensure_ca_files, inspect_ca_status, install_ca_windows, uninstall_ca_windows,
    CertStatus, CertificateAuthority, DynamicCertResolver, ROOT_CA_CERT_FILENAME,
    ROOT_CA_COMMON_NAME, ROOT_CA_KEY_FILENAME,
};
pub use config::{AccelerateRule, AcceleratorConfig, ProxyMode, ProxyType, SteamGroupId};
pub use doh::DohResolver;
pub use elevate::run_elevated_helper;
pub use hosts::{
    apply_hosts_block, cleanup_stale_hosts_on_startup, clear_system_hosts, has_baozi_hosts_block,
    remove_hosts_block, restore_system_hosts_permissions, system_hosts_path, write_system_hosts,
    BAOZI_HOSTS_END, BAOZI_HOSTS_START,
};
pub use sysproxy::{
    enable_system_proxy, restore_system_proxy, snapshot_system_proxy, SystemProxySnapshot,
};

use proxy::{run_hosts443_server, run_system_proxy_server, ProxyMetrics, ProxyState};

/// Snapshot of live proxy runtime metrics.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyStats {
    pub running: bool,
    pub mode: Option<ProxyMode>,
    pub listen_addr: Option<String>,
    pub active_connections: u64,
    pub requests_total: u64,
    pub requests_proxied: u64,
    pub scripts_injected: u64,
    pub bytes_transferred: u64,
    pub uptime_secs: u64,
}

/// Structured log entry emitted by the accelerator engine for live UI inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyLogEntry {
    pub timestamp: String,
    pub level: String,
    pub host: String,
    pub action: String,
    pub detail: String,
}

struct RunningSession {
    mode: ProxyMode,
    listen_addr: String,
    started_at: Instant,
    shutdown_tx: watch::Sender<bool>,
    runtime: Runtime,
    hosts_applied: bool,
    sysproxy_snapshot: Option<SystemProxySnapshot>,
    state: Arc<ProxyState>,
}

struct AcceleratorEngineInner {
    session: Mutex<Option<RunningSession>>,
    metrics: Arc<ProxyMetrics>,
    logs: Arc<Mutex<VecDeque<ProxyLogEntry>>>,
}

impl AcceleratorEngineInner {
    fn stop_internal(&self) -> Result<(), String> {
        let taken = self.session.lock().ok().and_then(|mut g| g.take());
        let Some(session) = taken else {
            return Ok(());
        };

        let _ = session.shutdown_tx.send(true);
        session.runtime.shutdown_timeout(Duration::from_secs(2));

        let mut errors = Vec::new();
        if let Some(ref snap) = session.sysproxy_snapshot
            && let Err(err) = restore_system_proxy(snap)
        {
            errors.push(err);
        }
        if session.hosts_applied
            && let Err(err) = clear_system_hosts()
        {
            errors.push(err);
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

impl Drop for AcceleratorEngineInner {
    fn drop(&mut self) {
        let _ = self.stop_internal();
    }
}

/// Thread-safe, clonable controller managing the Steam-only accelerator runtime, Hosts/SystemProxy
/// lifecycle, Root CA status, and structured request logs.
#[derive(Clone)]
pub struct AcceleratorEngine {
    inner: Arc<AcceleratorEngineInner>,
}

impl Default for AcceleratorEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AcceleratorEngine {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(AcceleratorEngineInner {
                session: Mutex::new(None),
                metrics: Arc::new(ProxyMetrics::default()),
                logs: Arc::new(Mutex::new(VecDeque::new())),
            }),
        }
    }

    /// Starts the accelerator in the mode configured by `config` with the given `scripts`.
    /// Stops any existing session first and rolls back Hosts/SystemProxy on startup errors.
    pub fn start(&self, config: AcceleratorConfig, scripts: Vec<UserScript>) -> Result<(), String> {
        self.stop()?;
        self.inner.metrics.reset();

        let ca = Arc::new(CertificateAuthority::load_or_generate(&cert_dir())?);
        let cert_resolver = Arc::new(DynamicCertResolver::new(ca));

        let state = Arc::new(ProxyState::new(
            config.clone(),
            scripts,
            cert_resolver,
            Arc::clone(&self.inner.metrics),
            Arc::clone(&self.inner.logs),
            None,
        )?);

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("baozi-proxy")
            .enable_all()
            .build()
            .map_err(|e| format!("Failed to create Tokio runtime: {e}"))?;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let session = match config.mode {
            ProxyMode::Hosts443 => {
                let domains = config.enabled_domains();
                if domains.is_empty() {
                    return Err("没有已启用的 Steam 加速域名，请至少开启一个加速分组".to_string());
                }

                let https_addr: SocketAddr = ([127, 0, 0, 1], 443).into();
                let (https_listener, http_listener) = runtime.block_on(async {
                    let https = TcpListener::bind(https_addr).await.map_err(|e| {
                        format!("无法监听 127.0.0.1:443（端口可能被占用或缺少管理员权限）: {e}")
                    })?;
                    let http = if config.enable_http80_redirect {
                        match TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 80))).await {
                            Ok(l) => Some(l),
                            Err(e) => {
                                state.push_log(
                                    "warn",
                                    "127.0.0.1:80",
                                    "http80-skip",
                                    format!("跳过 80 端口重定向监听: {e}"),
                                );
                                None
                            }
                        }
                    } else {
                        None
                    };
                    Ok::<_, String>((https, http))
                })?;

                if let Err(err) = write_system_hosts(&domains) {
                    drop(https_listener);
                    drop(http_listener);
                    runtime.shutdown_timeout(Duration::from_secs(1));
                    return Err(err);
                }

                state.push_log(
                    "info",
                    "127.0.0.1:443",
                    "start",
                    format!("Hosts + 443 反向代理已启动，托管 {} 个 Steam 域名", domains.len()),
                );

                let st_task = Arc::clone(&state);
                runtime.spawn(async move {
                    run_hosts443_server(https_listener, http_listener, st_task, shutdown_rx).await;
                });

                RunningSession {
                    mode: ProxyMode::Hosts443,
                    listen_addr: https_addr.to_string(),
                    started_at: Instant::now(),
                    shutdown_tx,
                    runtime,
                    hosts_applied: true,
                    sysproxy_snapshot: None,
                    state: Arc::clone(&state),
                }
            }
            ProxyMode::SystemProxy => {
                let addr: SocketAddr = ([127, 0, 0, 1], config.system_proxy_port).into();
                let listener = runtime.block_on(async {
                    TcpListener::bind(addr).await.map_err(|e| {
                        format!("无法监听系统代理端口 {addr}: {e}")
                    })
                })?;

                let snapshot = match enable_system_proxy(config.system_proxy_port) {
                    Ok(snap) => snap,
                    Err(err) => {
                        drop(listener);
                        runtime.shutdown_timeout(Duration::from_secs(1));
                        return Err(err);
                    }
                };

                state.push_log(
                    "info",
                    &addr.to_string(),
                    "start",
                    format!("系统代理模式已启动（端口 {}），仅拦截 Steam 域名", config.system_proxy_port),
                );

                let st_task = Arc::clone(&state);
                runtime.spawn(async move {
                    run_system_proxy_server(listener, st_task, shutdown_rx).await;
                });

                RunningSession {
                    mode: ProxyMode::SystemProxy,
                    listen_addr: addr.to_string(),
                    started_at: Instant::now(),
                    shutdown_tx,
                    runtime,
                    hosts_applied: false,
                    sysproxy_snapshot: Some(snapshot),
                    state: Arc::clone(&state),
                }
            }
        };

        if let Ok(mut guard) = self.inner.session.lock() {
            *guard = Some(session);
        }
        Ok(())
    }

    /// Gracefully stops the running accelerator, restoring Hosts and/or Windows System Proxy.
    pub fn stop(&self) -> Result<(), String> {
        self.inner.stop_internal()
    }

    /// Live-updates the active userscript list and global injection switch without restarting proxy.
    pub fn update_scripts(&self, enabled: bool, scripts: Vec<UserScript>) {
        if let Ok(guard) = self.inner.session.lock()
            && let Some(ref session) = *guard
        {
            session
                .state
                .script_injection_enabled
                .store(enabled, std::sync::atomic::Ordering::Relaxed);
            if let Ok(mut list) = session.state.scripts.write() {
                *list = scripts;
            }
        }
    }

    /// Takes any `(steamLoginSecure, sessionid)` passively observed on `steamcommunity.com` requests.
    pub fn take_captured_steam_session(&self) -> Option<(String, String)> {
        let guard = self.inner.session.lock().ok()?;
        let session = guard.as_ref()?;
        session
            .state
            .captured_steam_session
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    /// Returns `true` if a proxy runtime session is currently active.
    pub fn is_running(&self) -> bool {
        self.inner
            .session
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    /// Returns a snapshot of live proxy metrics and uptime.
    pub fn stats(&self) -> ProxyStats {
        let (running, mode, listen_addr, started_at) = match self.inner.session.lock() {
            Ok(guard) => match guard.as_ref() {
                Some(s) => (
                    true,
                    Some(s.mode),
                    Some(s.listen_addr.clone()),
                    Some(s.started_at),
                ),
                None => (false, None, None, None),
            },
            Err(_) => (false, None, None, None),
        };
        self.inner
            .metrics
            .snapshot(running, mode, listen_addr, started_at)
    }

    /// Returns recent proxy activity log entries (oldest to newest).
    pub fn recent_logs(&self) -> Vec<ProxyLogEntry> {
        self.inner
            .logs
            .lock()
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Clears the in-memory proxy log buffer.
    pub fn clear_logs(&self) {
        if let Ok(mut guard) = self.inner.logs.lock() {
            guard.clear();
        }
    }

    /// Inspects the current Baozi Root CA certificate status.
    pub fn cert_status(&self) -> CertStatus {
        inspect_ca_status()
    }

    /// Generates the Root CA if missing and installs it into the Windows Root trust store.
    pub fn ensure_and_install_ca(&self) -> Result<CertStatus, String> {
        install_ca_windows()
    }

    /// Uninstalls the Baozi Root CA from the Windows Root trust store.
    pub fn uninstall_ca(&self) -> Result<(), String> {
        uninstall_ca_windows()
    }

    /// Removes any stale `# Baozi-Start`..`# Baozi-End` hosts block left from an earlier crash.
    pub fn cleanup_stale_hosts_on_startup() -> Result<bool, String> {
        hosts::cleanup_stale_hosts_on_startup()
    }

    /// Entry-point hook for on-demand UAC helper invocations (`--baozi-elevated ...`).
    pub fn run_elevated_helper(args: &[String]) -> Option<i32> {
        elevate::run_elevated_helper(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::IpAddr;
    use std::time::{SystemTime, UNIX_EPOCH};

    use bytes::Bytes;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use http::{header, Request, Response, StatusCode};
    use http_body_util::{BodyExt, Full};
    use hyper::body::Incoming;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use rustls::{ClientConfig, RootCertStore, ServerConfig};
    use rustls_pki_types::{CertificateDer, ServerName};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    use crate::scripts::built_in_steam_scripts;

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("baozi-test-{label}-{}-{ns}", std::process::id()))
    }

    #[test]
    fn steam_preset_covers_all_six_groups_and_json_roundtrips() {
        let cfg = AcceleratorConfig::default_steam_preset();
        assert_eq!(cfg.system_proxy_port, 26501);
        assert_eq!(cfg.doh_url, "https://dns.alidns.com/dns-query");
        assert_eq!(cfg.rules.len(), 6);

        for group in SteamGroupId::all() {
            assert!(!group.label_zh().is_empty());
            assert!(
                cfg.rules.iter().any(|r| r.group == *group),
                "missing preset rule for {:?}",
                group
            );
        }

        // Exact matching & port stripping
        assert_eq!(
            cfg.match_host("STORE.STEAMPOWERED.COM:443").map(|r| r.group),
            Some(SteamGroupId::Store)
        );
        assert_eq!(
            cfg.match_host("steamcommunity.com").map(|r| r.group),
            Some(SteamGroupId::Community)
        );
        assert_eq!(
            cfg.match_host("steam-chat.com").map(|r| r.group),
            Some(SteamGroupId::Chat)
        );
        assert!(cfg.match_host("example.com").is_none());

        // Deduplicated concrete domains
        let domains = cfg.enabled_domains();
        assert!(domains.contains(&"steamcommunity.com".to_string()));
        assert!(domains.contains(&"store.steampowered.com".to_string()));
        assert_eq!(
            domains.iter().filter(|d| d.as_str() == "api.steampowered.com").count(),
            1
        );

        // JSON export / import roundtrip
        let json = cfg.export_json().expect("export json");
        let imported = AcceleratorConfig::import_json(&json).expect("import json");
        assert_eq!(cfg, imported);

        // Reject invalid port
        let bad_json = json.replace("26501", "0");
        assert!(AcceleratorConfig::import_json(&bad_json).is_err());
    }

    #[test]
    fn hosts_block_add_update_remove_is_idempotent() {
        let original = "# Existing hosts\r\n127.0.0.1 localhost\r\n";
        assert!(!has_baozi_hosts_block(original));

        let domains1 = vec![
            "steamcommunity.com".to_string(),
            "store.steampowered.com".to_string(),
            "steamcommunity.com".to_string(), // duplicate
            "*.invalid.wildcard".to_string(), // filtered out
        ];
        let applied1 = apply_hosts_block(original, &domains1);
        assert!(has_baozi_hosts_block(&applied1));
        assert!(applied1.contains("127.0.0.1 steamcommunity.com\r\n"));
        assert!(applied1.contains("127.0.0.1 store.steampowered.com\r\n"));
        assert!(!applied1.contains("*.invalid.wildcard"));
        assert_eq!(applied1.matches(BAOZI_HOSTS_START).count(), 1);

        // Applying again with identical domains produces identical output
        let applied_again = apply_hosts_block(&applied1, &domains1);
        assert_eq!(applied1, applied_again);

        // Updating domains replaces old block cleanly without duplicating markers
        let domains2 = vec!["login.steampowered.com".to_string()];
        let updated = apply_hosts_block(&applied1, &domains2);
        assert_eq!(updated.matches(BAOZI_HOSTS_START).count(), 1);
        assert_eq!(updated.matches(BAOZI_HOSTS_END).count(), 1);
        assert!(updated.contains("127.0.0.1 login.steampowered.com"));
        assert!(!updated.contains("steamcommunity.com"));

        // Removing block restores original user entries
        let removed = remove_hosts_block(&updated);
        assert!(!has_baozi_hosts_block(&removed));
        assert_eq!(removed, original);
    }

    #[test]
    fn ca_and_dynamic_leaf_certs_validate_in_rustls() {
        let dir = unique_temp_dir("certs");
        assert_eq!(cert::inspect_ca_status_in_dir(&dir), CertStatus::Missing);

        let ca = CertificateAuthority::load_or_generate(&dir).expect("generate root CA");
        assert!(dir.join(ROOT_CA_CERT_FILENAME).exists());
        assert!(dir.join(ROOT_CA_KEY_FILENAME).exists());
        assert_eq!(ca.thumbprint_sha1().len(), 40);
        assert!(ca.expires_at().ends_with('Z'));

        // Reloading from disk preserves exact same Root CA certificate
        let ca_reloaded = CertificateAuthority::load_or_generate(&dir).expect("reload root CA");
        assert_eq!(ca.ca_cert_der(), ca_reloaded.ca_cert_der());
        assert_eq!(ca.thumbprint_sha1(), ca_reloaded.thumbprint_sha1());

        // Dynamic leaf cert resolution + caching
        let resolver = DynamicCertResolver::new(Arc::new(ca_reloaded));
        let ck1 = resolver
            .resolve_for_host("store.steampowered.com")
            .expect("mint leaf cert");
        assert_eq!(ck1.cert.len(), 2);
        assert_eq!(resolver.cached_count(), 1);

        let ck2 = resolver
            .resolve_for_host("STORE.STEAMPOWERED.COM")
            .expect("cache hit");
        assert!(Arc::ptr_eq(&ck1, &ck2));
        assert_eq!(resolver.cached_count(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn doh_json_parser_and_override_work() {
        let sample = r#"{
            "Status": 0,
            "Answer": [
                { "name": "store.steampowered.com.", "type": 5, "TTL": 300, "data": "edge.akamai.net." },
                { "name": "edge.akamai.net.", "type": 1, "TTL": 120, "data": "23.45.67.89" }
            ]
        }"#;
        let (ips, ttl) = doh::parse_doh_json(sample).expect("parse doh json");
        assert_eq!(ips, vec!["23.45.67.89".parse::<IpAddr>().unwrap()]);
        assert_eq!(ttl, 120);

        let resolver = DohResolver::new("https://dns.alidns.com/dns-query");
        assert_eq!(
            resolver
                .resolve_ip("store.steampowered.com", Some("1.2.3.4"))
                .unwrap(),
            "1.2.3.4".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn elevated_helper_returns_none_for_normal_args() {
        let args = vec!["baozi.exe".to_string(), "--minimized".to_string()];
        assert_eq!(AcceleratorEngine::run_elevated_helper(&args), None);
    }

    #[test]
    #[ignore = "live network E2E smoke test against real Steam store & community through Baozi proxy"]
    fn live_steam_proxy_fetches_store_and_community_200() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        rt.block_on(async {
            let ca = Arc::new(CertificateAuthority::generate_new().unwrap());
            let resolver = Arc::new(DynamicCertResolver::new(Arc::clone(&ca)));
            let cfg = AcceleratorConfig::default_steam_preset();
            let metrics = Arc::new(ProxyMetrics::default());
            let logs = Arc::new(Mutex::new(VecDeque::new()));
            let state = Arc::new(
                ProxyState::new(
                    cfg,
                    built_in_steam_scripts(),
                    Arc::clone(&resolver),
                    Arc::clone(&metrics),
                    Arc::clone(&logs),
                    None,
                )
                .unwrap(),
            );

            let mut roots = RootCertStore::empty();
            roots.add(CertificateDer::from(ca.ca_cert_der().to_vec())).unwrap();
            let client_tls_cfg = ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
            let connector = TlsConnector::from(Arc::new(client_tls_cfg));

            for (host, path, expected_script_id) in [
                ("store.steampowered.com", "/", "builtin-auto-discovery-queue"),
                ("store.steampowered.com", "/app/730/", "builtin-age-gate-bypass"),
                ("steamcommunity.com", "/app/730/", "builtin-age-gate-bypass"),
                (
                    "steamcommunity.com",
                    "/sharedfiles/filedetails/?id=3070244462",
                    "builtin-workshop-image-repair",
                ),
            ] {
                let (client_io, server_io) = tokio::io::duplex(256 * 1024);
                let proxy_state = Arc::clone(&state);
                let _proxy_task = tokio::spawn(async move {
                    proxy::serve_tls_reverse_proxy_io(server_io, proxy_state, None).await;
                });

                let server_name = ServerName::try_from(host.to_string()).unwrap();
                let tls = connector.connect(server_name, client_io).await.unwrap();
                let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
                    .await
                    .unwrap();
                tokio::spawn(async move {
                    let _ = conn.await;
                });

                let req = http::Request::builder()
                    .method("GET")
                    .uri(path)
                    .header("Host", host)
                    .header(
                        "User-Agent",
                        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
                    )
                    .header("Accept", "text/html,application/xhtml+xml,*/*;q=0.8")
                    .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
                    .header("Accept-Encoding", "gzip, deflate, br, zstd")
                    .body(Full::new(Bytes::new()))
                    .unwrap();

                let resp = sender.send_request(req).await.unwrap();
                let status = resp.status();
                let location = resp
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let has_csp = resp.headers().contains_key("content-security-policy");
                let body = resp.into_body().collect().await.unwrap().to_bytes();
                let text = String::from_utf8_lossy(&body);
                eprintln!(
                    "[live-e2e] {host}{path} -> {status} len={} csp={has_csp} loc={:?}",
                    body.len(),
                    location
                );
                if status == http::StatusCode::TOO_MANY_REQUESTS
                    && path.starts_with("/sharedfiles/")
                {
                    // Steam Workshop occasionally rate-limits anonymous test requests on shared Akamai edges.
                    continue;
                }
                assert!(
                    status.is_success() || status.is_redirection(),
                    "Expected 2xx/3xx from live `{host}{path}`, got {status}: {}",
                    &text[..text.len().min(300)]
                );
                if status == http::StatusCode::OK {
                    assert!(
                        body.len() > 1000,
                        "Expected real Steam HTML body from `{host}{path}`, got {} bytes: {}",
                        body.len(),
                        &text[..text.len().min(200)]
                    );
                    assert!(
                        !has_csp,
                        "CSP header must be stripped on injected page `{host}{path}`"
                    );
                    let marker = format!("data-baozi-script=\"{expected_script_id}\"");
                    assert!(
                        text.contains(&marker),
                        "Expected injected script marker `{marker}` in `{host}{path}` HTML"
                    );
                }
            }
            let injected_total = metrics.scripts_injected.load(std::sync::atomic::Ordering::Relaxed);
            eprintln!("[live-e2e] total injected scripts = {injected_total}");
            assert!(
                injected_total >= 3,
                "Expected real userscript injections across live Steam pages, got {injected_total}"
            );
        });
    }

    #[test]
    fn loopback_tls_reverse_proxy_injects_scripts_and_handles_gm_xhr() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        rt.block_on(async {
            let ca = Arc::new(CertificateAuthority::generate_new().expect("generate test CA"));
            let resolver = Arc::new(DynamicCertResolver::new(Arc::clone(&ca)));

            // 1. Prepare a real TLS upstream server handler serving gzip-compressed Steam store HTML + CSP
            let upstream_provider = Arc::new(rustls::crypto::ring::default_provider());
            let upstream_tls_cfg = ServerConfig::builder_with_provider(upstream_provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_cert_resolver(
                    Arc::clone(&resolver) as Arc<dyn rustls::server::ResolvesServerCert>,
                );
            let upstream_acceptor = TlsAcceptor::from(Arc::new(upstream_tls_cfg));

            let upstream_connector: Arc<dyn Fn(String, u16) -> tokio::io::DuplexStream + Send + Sync> =
                Arc::new(move |_host, _port| {
                    let (client_end, server_end) = tokio::io::duplex(64 * 1024);
                    let acc = upstream_acceptor.clone();
                    tokio::spawn(async move {
                        let Ok(tls) = acc.accept(server_end).await else { return; };
                        let svc = service_fn(|req: Request<Incoming>| async move {
                            if req.headers().contains_key(header::IF_NONE_MATCH) {
                                return Ok::<_, std::convert::Infallible>(
                                    Response::builder()
                                        .status(StatusCode::NOT_MODIFIED)
                                        .body(Full::new(Bytes::new()))
                                        .unwrap(),
                                );
                            }
                            let html = "<!doctype html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'self'\"><title>CS2</title></head><body><div class=\"apphub_AppName\">Counter-Strike 2</div></body></html>";
                            let mut gz = GzEncoder::new(Vec::new(), Compression::default());
                            gz.write_all(html.as_bytes()).unwrap();
                            let compressed = gz.finish().unwrap();

                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                                    .header(header::CONTENT_ENCODING, "gzip")
                                    .header(header::ETAG, "\"v1\"")
                                    .header("Content-Security-Policy", "script-src 'self'")
                                    .header(header::CONTENT_LENGTH, compressed.len())
                                    .body(Full::new(Bytes::from(compressed)))
                                    .unwrap(),
                            )
                        });
                        let _ = hyper::server::conn::http1::Builder::new()
                            .serve_connection(TokioIo::new(tls), svc)
                            .await;
                    });
                    client_end
                });

            // 2. Configure Baozi reverse proxy pointing `store.steampowered.com` -> pinned 127.0.0.1
            let mut cfg = AcceleratorConfig::default_steam_preset();
            for rule in &mut cfg.rules {
                if rule.group == SteamGroupId::Store {
                    rule.forward_ip = Some("127.0.0.1".to_string());
                    rule.ignore_ssl_cert_verification = true;
                }
            }

            let metrics = Arc::new(ProxyMetrics::default());
            let logs = Arc::new(Mutex::new(VecDeque::new()));
            let mut raw_state = ProxyState::new(
                cfg,
                built_in_steam_scripts(),
                Arc::clone(&resolver),
                Arc::clone(&metrics),
                Arc::clone(&logs),
                Some(443),
            )
            .unwrap();
            raw_state.test_upstream_connector = Some(upstream_connector);
            let state = Arc::new(raw_state);

            // 3. Connect client <-> proxy over in-memory duplex stream (real TLS + real HTTP/1.1)
            let (client_io, server_io) = tokio::io::duplex(64 * 1024);
            let proxy_state = Arc::clone(&state);
            let proxy_task = tokio::spawn(async move {
                proxy::serve_tls_reverse_proxy_io(server_io, proxy_state, None).await;
            });

            // Client trusts ONLY our generated Baozi Root CA (real cryptographic chain + SAN validation!)
            let mut roots = RootCertStore::empty();
            roots
                .add(CertificateDer::from(ca.ca_cert_der().to_vec()))
                .expect("add Baozi Root CA to client trust store");

            let client_provider = Arc::new(rustls::crypto::ring::default_provider());
            let client_tls_cfg = ClientConfig::builder_with_provider(client_provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();
            let connector = TlsConnector::from(Arc::new(client_tls_cfg));

            let server_name = ServerName::try_from("store.steampowered.com".to_string()).unwrap();
            let tls = connector
                .connect(server_name, client_io)
                .await
                .expect("client must trust dynamically minted leaf cert signed by Baozi Root CA");

            let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
                .await
                .unwrap();
            tokio::spawn(async move {
                let _ = conn.await;
            });

            // 4. Request Steam store app page with If-None-Match -> verify cache bypass, gzip decode, CSP/meta-CSP/ETag strip, and userscript injection!
            let req = Request::builder()
                .method("GET")
                .uri("/app/730/CounterStrike_2/")
                .header(header::HOST, "store.steampowered.com")
                .header(header::IF_NONE_MATCH, "\"v1\"")
                .body(Full::new(Bytes::new()))
                .unwrap();

            let resp = sender.send_request(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(resp.headers().get("content-security-policy").is_none());
            assert!(resp.headers().get(header::CONTENT_ENCODING).is_none());
            assert!(resp.headers().get(header::ETAG).is_none());

            let body_bytes = resp.into_body().collect().await.unwrap().to_bytes();
            let html = String::from_utf8(body_bytes.to_vec()).unwrap();
            assert!(html.contains("Counter-Strike 2"));
            assert!(!html.to_ascii_lowercase().contains("content-security-policy"));
            assert!(html.contains("data-baozi-script=\"builtin-age-gate-bypass\""));
            assert!(html.contains("GM_xmlhttpRequest"));
            assert!(metrics.scripts_injected.load(std::sync::atomic::Ordering::Relaxed) >= 1);

            // 4b. Hot-reload: disable global script injection without restarting proxy
            state
                .script_injection_enabled
                .store(false, std::sync::atomic::Ordering::Relaxed);
            let req_off = Request::builder()
                .method("GET")
                .uri("/app/730/CounterStrike_2/")
                .header(header::HOST, "store.steampowered.com")
                .body(Full::new(Bytes::new()))
                .unwrap();
            let resp_off = sender.send_request(req_off).await.unwrap();
            assert_eq!(resp_off.status(), StatusCode::OK);
            assert_eq!(
                resp_off
                    .headers()
                    .get(header::CONTENT_ENCODING)
                    .and_then(|v| v.to_str().ok()),
                Some("gzip"),
                "when script injection is hot-disabled, proxy must stream upstream response untouched"
            );

            // 5. Verify `/__baozi__/gm_xhr` OPTIONS CORS preflight works locally
            let opt_req = Request::builder()
                .method("OPTIONS")
                .uri(crate::scripts::GM_XHR_ENDPOINT)
                .header(header::HOST, "store.steampowered.com")
                .body(Full::new(Bytes::new()))
                .unwrap();
            let opt_resp = sender.send_request(opt_req).await.unwrap();
            assert_eq!(opt_resp.status(), StatusCode::NO_CONTENT);
            assert_eq!(
                opt_resp
                    .headers()
                    .get("access-control-allow-origin")
                    .and_then(|v| v.to_str().ok()),
                Some("*")
            );

            proxy_task.abort();
        });
    }

    #[test]
    fn system_proxy_tunnels_unmatched_connect_transparently() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        rt.block_on(async {
            // In-memory echo server representing a non-Steam host
            let echo_connector: Arc<dyn Fn(String, u16) -> tokio::io::DuplexStream + Send + Sync> =
                Arc::new(|_host, _port| {
                    let (client_end, mut server_end) = tokio::io::duplex(16 * 1024);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 32];
                        if let Ok(n) = server_end.read(&mut buf).await {
                            let _ = server_end.write_all(&buf[..n]).await;
                        }
                    });
                    client_end
                });

            let ca = Arc::new(CertificateAuthority::generate_new().unwrap());
            let resolver = Arc::new(DynamicCertResolver::new(ca));
            let mut raw_state = ProxyState::new(
                AcceleratorConfig::default_steam_preset(),
                Vec::new(),
                resolver,
                Arc::new(ProxyMetrics::default()),
                Arc::new(Mutex::new(VecDeque::new())),
                None,
            )
            .unwrap();
            raw_state.test_upstream_connector = Some(echo_connector);
            let state = Arc::new(raw_state);

            let (mut client, server_io) = tokio::io::duplex(32 * 1024);
            let proxy_task = tokio::spawn(async move {
                proxy::serve_system_proxy_io(server_io, state).await;
            });

            // Send raw HTTP CONNECT targeting non-Steam host `example.com:443`
            let connect_req = "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n";
            client.write_all(connect_req.as_bytes()).await.unwrap();

            let mut hdr_buf = [0u8; 128];
            let n = client.read(&mut hdr_buf).await.unwrap();
            let hdr_str = String::from_utf8_lossy(&hdr_buf[..n]);
            assert!(hdr_str.starts_with("HTTP/1.1 200"));

            // Now raw bytes must tunnel transparently without TLS interception!
            client.write_all(b"ping-baozi").await.unwrap();
            let mut echo_buf = [0u8; 32];
            let en = client.read(&mut echo_buf).await.unwrap();
            assert_eq!(&echo_buf[..en], b"ping-baozi");

            proxy_task.abort();
        });
    }

    #[test]
    fn decompresses_gzip_deflate_and_brotli_bodies() {
        let payload = b"<html><body>Hello Steam Baozi</body></html>";

        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(payload).unwrap();
        assert_eq!(
            proxy::decompress_body(&gz.finish().unwrap(), "gzip").unwrap(),
            payload
        );

        let mut zl = flate2::write::ZlibEncoder::new(Vec::new(), Compression::default());
        zl.write_all(payload).unwrap();
        assert_eq!(
            proxy::decompress_body(&zl.finish().unwrap(), "deflate").unwrap(),
            payload
        );

        let mut br_buf = Vec::new();
        {
            let mut br = brotli::CompressorWriter::new(&mut br_buf, 4096, 4, 22);
            br.write_all(payload).unwrap();
        }
        assert_eq!(
            proxy::decompress_body(&br_buf, "br").unwrap(),
            payload
        );
    }
}
