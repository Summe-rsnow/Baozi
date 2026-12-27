//! Thread-safe controller managing the Steam-only accelerator runtime lifecycle.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::watch;

use crate::scripts::UserScript;

use super::cert::{
    CertStatus, CertificateAuthority, DynamicCertResolver, cert_dir, inspect_ca_status,
    install_ca_windows, uninstall_ca_windows,
};
use super::config::{AcceleratorConfig, ProxyMode};
use super::elevate;
use super::hosts::{self, clear_system_hosts, write_system_hosts};
use super::proxy::{ProxyMetrics, ProxyState, run_hosts443_server, run_system_proxy_server};
use super::stats::{ProxyLogEntry, ProxyStats};
use super::sysproxy::{
    SystemProxySnapshot, clear_system_proxy_snapshot, enable_system_proxy,
    persist_system_proxy_snapshot, restore_system_proxy, snapshot_system_proxy,
};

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
        if let Some(ref snap) = session.sysproxy_snapshot {
            match restore_system_proxy(snap) {
                Ok(()) => clear_system_proxy_snapshot(),
                Err(err) => errors.push(err),
            }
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

    /// Starts the local Steam proxy in the mode configured by `config` with the given `scripts`.
    /// Requires a valid user-configured HTTP/SOCKS5 `upstream_proxy`.
    /// Stops any existing session first and rolls back Hosts/SystemProxy on startup errors.
    pub fn start(&self, config: AcceleratorConfig, scripts: Vec<UserScript>) -> Result<(), String> {
        self.stop()?;
        self.inner.metrics.reset();

        if super::upstream::UpstreamProxy::parse(&config.upstream_proxy)?.is_none() {
            return Err(
                "请先在「设置 → Steam 代理」中填写可用的 HTTP / SOCKS5 上游代理地址（如 http://127.0.0.1:7890）"
                    .to_string(),
            );
        }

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
                    return Err(
                        "没有已启用的 Steam 代理域名，请至少开启一个 Steam 分组".to_string()
                    );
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
                    format!("Hosts 代理已启动，托管 {} 个 Steam 域名", domains.len()),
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
                    TcpListener::bind(addr)
                        .await
                        .map_err(|e| format!("无法监听系统代理端口 {addr}: {e}"))
                })?;

                let pre_snap = match snapshot_system_proxy() {
                    Ok(snap) => snap,
                    Err(err) => {
                        drop(listener);
                        runtime.shutdown_timeout(Duration::from_secs(1));
                        return Err(err);
                    }
                };
                if let Err(err) = persist_system_proxy_snapshot(&pre_snap) {
                    drop(listener);
                    runtime.shutdown_timeout(Duration::from_secs(1));
                    return Err(err);
                }

                let snapshot = match enable_system_proxy(config.system_proxy_port) {
                    Ok(snap) => snap,
                    Err(err) => {
                        match restore_system_proxy(&pre_snap) {
                            Ok(()) => clear_system_proxy_snapshot(),
                            Err(restore_err) => {
                                log::warn!(
                                    "Failed to rollback partial system proxy change (keeping recovery snapshot): {restore_err}"
                                );
                            }
                        }
                        drop(listener);
                        runtime.shutdown_timeout(Duration::from_secs(1));
                        return Err(err);
                    }
                };

                state.push_log(
                    "info",
                    &addr.to_string(),
                    "start",
                    format!(
                        "系统代理模式已启动（端口 {}），仅拦截 Steam 域名",
                        config.system_proxy_port
                    ),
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
                *list = Arc::new(scripts);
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

    /// Restores any stale system proxy snapshot left from an unclean previous exit.
    pub fn cleanup_stale_sysproxy_on_startup() -> Result<bool, String> {
        super::sysproxy::cleanup_stale_sysproxy_on_startup()
    }

    /// Entry-point hook for on-demand UAC helper invocations (`--baozi-elevated ...`).
    pub fn run_elevated_helper(args: &[String]) -> Option<i32> {
        elevate::run_elevated_helper(args)
    }
}
