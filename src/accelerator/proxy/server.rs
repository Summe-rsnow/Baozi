//! TCP/TLS accept loops for `Hosts443` and `SystemProxy` listeners.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use http::{Request, Response, StatusCode, header};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::watch;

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
