//! TCP/TLS accept loops for `Hosts443` and `SystemProxy` listeners.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, StatusCode, header};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, watch};

pub(crate) const MAX_CONCURRENT_PROXY_CONNS: usize = 256;
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(50);

use crate::accelerator::config::normalize_host;

use super::http_forward::handle_system_proxy_request;
use super::tls_mitm::handle_https_request;
use super::{ProxyMetrics, ProxyState};

pub(super) struct ActiveConnGuard(Arc<ProxyMetrics>);

impl ActiveConnGuard {
    pub(super) fn enter(metrics: &Arc<ProxyMetrics>) -> Self {
        metrics.active_connections.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(metrics))
    }
}

impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.0.active_connections.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Bundles a connection's semaphore permit and active-connection metrics guard so
/// upgraded `CONNECT` tunnels can take ownership and keep both held until tunnel close.
pub(super) struct ConnLease {
    _permit: Option<OwnedSemaphorePermit>,
    _guard: ActiveConnGuard,
}

impl ConnLease {
    pub(super) fn new(permit: Option<OwnedSemaphorePermit>, metrics: &Arc<ProxyMetrics>) -> Self {
        Self {
            _permit: permit,
            _guard: ActiveConnGuard::enter(metrics),
        }
    }
}

/// Runs the Mode A (`Hosts443`) TLS reverse proxy accept loop until `shutdown` signals `true`.
pub(crate) async fn run_hosts443_server(
    https_listener: TcpListener,
    http_listener: Option<TcpListener>,
    state: Arc<ProxyState>,
    mut shutdown: watch::Receiver<bool>,
) {
    let conn_limit = Arc::clone(&state.conn_limit);

    if let Some(http80) = http_listener {
        let mut http_shutdown = shutdown.clone();
        let http_state = Arc::clone(&state);
        let http_limit = Arc::clone(&conn_limit);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = http_shutdown.changed() => break,
                    accept_res = http80.accept() => {
                        let (stream, _) = match accept_res {
                            Ok(pair) => pair,
                            Err(err) => {
                                http_state.push_log("warn", "127.0.0.1:80", "accept", format!("HTTP80 accept error: {err}"));
                                tokio::select! {
                                    _ = http_shutdown.changed() => break,
                                    _ = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => continue,
                                }
                            }
                        };
                        let permit = tokio::select! {
                            _ = http_shutdown.changed() => break,
                            res = Arc::clone(&http_limit).acquire_owned() => match res {
                                Ok(p) => p,
                                Err(_) => break,
                            }
                        };
                        let st = Arc::clone(&http_state);
                        tokio::spawn(async move {
                            let _permit = permit;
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
                let (tcp, _peer) = match accept_res {
                    Ok(pair) => pair,
                    Err(err) => {
                        state.push_log("warn", "127.0.0.1:443", "accept", format!("HTTPS accept error: {err}"));
                        tokio::select! {
                            _ = shutdown.changed() => break,
                            _ = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => continue,
                        }
                    }
                };
                let permit = tokio::select! {
                    _ = shutdown.changed() => break,
                    res = Arc::clone(&conn_limit).acquire_owned() => match res {
                        Ok(p) => p,
                        Err(_) => break,
                    }
                };
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    let _permit = permit;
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
    let conn_limit = Arc::clone(&state.conn_limit);

    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            accept_res = listener.accept() => {
                let (tcp, _peer) = match accept_res {
                    Ok(pair) => pair,
                    Err(err) => {
                        state.push_log("warn", "system-proxy", "accept", format!("SystemProxy accept error: {err}"));
                        tokio::select! {
                            _ = shutdown.changed() => break,
                            _ = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => continue,
                        }
                    }
                };
                let permit = tokio::select! {
                    _ = shutdown.changed() => break,
                    res = Arc::clone(&conn_limit).acquire_owned() => match res {
                        Ok(p) => p,
                        Err(_) => break,
                    }
                };
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    let lease = Arc::new(Mutex::new(Some(ConnLease::new(Some(permit), &st.metrics))));
                    serve_system_proxy_io_with_lease(tcp, st, lease).await;
                });
            }
        }
    }
}

#[cfg(test)]
pub(crate) async fn serve_system_proxy_io<IO>(io: IO, state: Arc<ProxyState>)
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let permit = Arc::clone(&state.conn_limit).try_acquire_owned().ok();
    let lease = Arc::new(Mutex::new(Some(ConnLease::new(permit, &state.metrics))));
    serve_system_proxy_io_with_lease(io, state, lease).await;
}

async fn serve_system_proxy_io_with_lease<IO>(
    io: IO,
    state: Arc<ProxyState>,
    conn_lease: Arc<Mutex<Option<ConnLease>>>,
) where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let st_svc = Arc::clone(&state);
    let lease_svc = Arc::clone(&conn_lease);
    let svc = service_fn(move |req: Request<Incoming>| {
        let st_inner = Arc::clone(&st_svc);
        let lease_inner = Arc::clone(&lease_svc);
        async move {
            Ok::<_, std::convert::Infallible>(
                handle_system_proxy_request(req, st_inner, lease_inner).await,
            )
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
            state.push_log(
                "warn",
                forced_host.as_deref().unwrap_or("-"),
                "tls-accept",
                format!("TLS handshake failed: {err}"),
            );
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
