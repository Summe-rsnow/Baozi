//! Async Tokio + Hyper 1 + `tokio-rustls` dual-mode local proxy server (`Hosts443` & `SystemProxy`).

mod gm_xhr;
mod http_forward;
mod server;
mod tls_mitm;

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::Utc;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use ring::rand::{SecureRandom, SystemRandom};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use tokio::sync::Semaphore;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::scripts::UserScript;

use super::cert::DynamicCertResolver;
use super::config::{AcceleratorConfig, ProxyMode, normalize_host};
use super::upstream::UpstreamProxy;
use super::{ProxyLogEntry, ProxyStats};

#[cfg(test)]
pub(crate) use gm_xhr::{execute_gm_xhr_for_test, validate_gm_xhr_url};
#[cfg(test)]
pub(crate) use http_forward::copy_bidirectional_idle;
#[cfg(test)]
pub(crate) use server::{
    MAX_CONCURRENT_PROXY_CONNS, serve_system_proxy_io, serve_tls_reverse_proxy_io,
};
pub(crate) use server::{run_hosts443_server, run_system_proxy_server};
#[cfg(test)]
pub(crate) use tls_mitm::{
    capture_steam_session_from_headers, capture_steam_session_from_set_cookies, decompress_body,
    is_html_document_request,
};

const MAX_LOG_ENTRIES: usize = 500;
pub(super) const MAX_INJECTABLE_HTML_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_BUFFERED_REQUEST_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_CONCURRENT_GM_XHR: usize = 16;
pub(super) const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
pub(super) const UPSTREAM_TLS_TIMEOUT: Duration = Duration::from_secs(8);

pub(super) type ProxyBody = BoxBody<Bytes, hyper::Error>;

pub(super) fn full_body(bytes: Bytes) -> ProxyBody {
    Full::new(bytes).map_err(|never| match never {}).boxed()
}

pub(super) fn empty_body() -> ProxyBody {
    full_body(Bytes::new())
}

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
    pub scripts: Arc<RwLock<Arc<Vec<UserScript>>>>,
    pub gm_xhr_token: String,
    pub allow_private_proxy_targets: bool,
    pub tls_acceptor: TlsAcceptor,
    pub verified_connector: TlsConnector,
    pub insecure_connector: TlsConnector,
    pub upstream_pool: Arc<tls_mitm::UpstreamConnPool>,
    pub upstream_proxy: Option<UpstreamProxy>,
    pub conn_limit: Arc<Semaphore>,
    pub gm_xhr_limit: Arc<Semaphore>,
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
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Self::new_with_roots(
            config,
            scripts,
            cert_resolver,
            metrics,
            logs,
            upstream_port_override,
            root_store,
        )
    }

    pub(crate) fn new_with_roots(
        config: AcceleratorConfig,
        scripts: Vec<UserScript>,
        cert_resolver: Arc<DynamicCertResolver>,
        metrics: Arc<ProxyMetrics>,
        logs: Arc<Mutex<VecDeque<ProxyLogEntry>>>,
        upstream_port_override: Option<u16>,
        root_store: RootCertStore,
    ) -> Result<Self, String> {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());

        let server_cfg = ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("Failed to configure TLS server protocol versions: {e}"))?
            .with_no_client_auth()
            .with_cert_resolver(cert_resolver);

        let verified_cfg = ClientConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("Failed to configure verified TLS client: {e}"))?
            .with_root_certificates(root_store)
            .with_no_client_auth();

        let insecure_cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("Failed to configure explicit opt-in TLS client: {e}"))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(tls_mitm::NoCertVerification))
            .with_no_client_auth();

        let upstream_proxy = UpstreamProxy::parse(&config.upstream_proxy)?;
        let gm_xhr_token = generate_session_token()?;

        let script_injection_enabled = Arc::new(AtomicBool::new(config.enable_script_injection));
        let scripts = Arc::new(RwLock::new(Arc::new(scripts)));

        Ok(Self {
            config,
            script_injection_enabled,
            scripts,
            gm_xhr_token,
            allow_private_proxy_targets: false,
            tls_acceptor: TlsAcceptor::from(Arc::new(server_cfg)),
            verified_connector: TlsConnector::from(Arc::new(verified_cfg)),
            insecure_connector: TlsConnector::from(Arc::new(insecure_cfg)),
            upstream_pool: Arc::new(tls_mitm::UpstreamConnPool::new()),
            upstream_proxy,
            conn_limit: Arc::new(Semaphore::new(server::MAX_CONCURRENT_PROXY_CONNS)),
            gm_xhr_limit: Arc::new(Semaphore::new(MAX_CONCURRENT_GM_XHR)),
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

fn generate_session_token() -> Result<String, String> {
    let rng = SystemRandom::new();
    let mut raw = [0u8; 32];
    rng.fill(&mut raw)
        .map_err(|_| "Failed to generate GM_XHR session token".to_string())?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

/// Returns `true` if `ip` is loopback, private (RFC1918 / ULA), link-local (metadata),
/// CGNAT, unspecified, multicast, or documentation.
pub(crate) fn is_disallowed_ssrf_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_disallowed_ipv4(v4),
        IpAddr::V6(v6) => is_disallowed_ipv6(v6),
    }
}

fn is_disallowed_ipv4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    let is_cgnat = o[0] == 100 && (o[1] & 0b1100_0000) == 64;
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_documentation()
        || is_cgnat
        || o[0] == 0
}

fn is_disallowed_ipv6(v6: Ipv6Addr) -> bool {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_disallowed_ipv4(mapped);
    }
    let seg0 = v6.segments()[0];
    let is_unique_local = (seg0 & 0xfe00) == 0xfc00;
    let is_link_local = (seg0 & 0xffc0) == 0xfe80;
    v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || is_unique_local || is_link_local
}

/// Returns `true` if `host` is a local/private hostname or a disallowed SSRF IP literal.
pub(crate) fn is_disallowed_ssrf_host(raw_host: &str) -> bool {
    let host = normalize_host(raw_host);
    if host.is_empty() {
        return true;
    }
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_disallowed_ssrf_ip(ip);
    }
    false
}

/// Resolves `(host, port)` and verifies that all resolved IPs are public (non-SSRF).
pub(crate) async fn resolve_public_socket_addrs(
    host: &str,
    port: u16,
    allow_private: bool,
) -> Result<Vec<SocketAddr>, (http::StatusCode, String)> {
    if !allow_private && is_disallowed_ssrf_host(host) {
        return Err((
            http::StatusCode::FORBIDDEN,
            format!("Blocked private or loopback target `{host}`"),
        ));
    }
    let clean = normalize_host(host);
    if let Ok(ip) = clean.parse::<IpAddr>() {
        if !allow_private && is_disallowed_ssrf_ip(ip) {
            return Err((
                http::StatusCode::FORBIDDEN,
                format!("Blocked private or loopback IP `{ip}`"),
            ));
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    let lookup_res = tokio::time::timeout(
        UPSTREAM_CONNECT_TIMEOUT,
        tokio::net::lookup_host((clean.as_str(), port)),
    )
    .await;

    let addrs: Vec<SocketAddr> = match lookup_res {
        Ok(Ok(iter)) => iter.collect(),
        Ok(Err(err)) => {
            return Err((
                http::StatusCode::BAD_GATEWAY,
                format!("DNS resolution failed for `{clean}`: {err}"),
            ));
        }
        Err(_) => {
            return Err((
                http::StatusCode::GATEWAY_TIMEOUT,
                format!("DNS resolution timed out for `{clean}`"),
            ));
        }
    };

    if addrs.is_empty() {
        return Err((
            http::StatusCode::BAD_GATEWAY,
            format!("No addresses resolved for `{clean}`"),
        ));
    }

    if !allow_private && addrs.iter().any(|sa| is_disallowed_ssrf_ip(sa.ip())) {
        return Err((
            http::StatusCode::FORBIDDEN,
            format!("Blocked private or loopback resolution for `{clean}`"),
        ));
    }

    Ok(addrs)
}
