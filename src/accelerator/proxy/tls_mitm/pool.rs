//! Upstream TLS verifier opt-in, HTTP/1.1 keep-alive connection pool, and upstream tunnel dispatch.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::{DigitallySignedStruct, SignatureScheme};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsConnector;

use crate::accelerator::upstream::connect_via_upstream;

use super::super::http_forward::plain_error_response;
use super::super::{ProxyBody, ProxyState, UPSTREAM_CONNECT_TIMEOUT, UPSTREAM_TLS_TIMEOUT};

/// Explicit opt-in `rustls` verifier ONLY for custom rules setting `ignore_ssl_cert_verification: true`.
/// Default Steam rules ALWAYS use `verified_connector` (full WebPKI + SAN + signature checks).
#[derive(Debug)]
pub(in crate::accelerator::proxy) struct NoCertVerification;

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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PoolKey {
    host: String,
    port: u16,
    ignore_cert: bool,
}

struct PooledSender {
    sender: SendRequest<Full<Bytes>>,
    last_used: Instant,
}

struct UpstreamPoolInner {
    idle: HashMap<PoolKey, VecDeque<PooledSender>>,
    last_sweep: Instant,
}

/// Lightweight HTTP/1.1 keep-alive connection pool for upstream TLS tunnels.
pub(crate) struct UpstreamConnPool {
    inner: Mutex<UpstreamPoolInner>,
}

impl UpstreamConnPool {
    pub(in crate::accelerator::proxy) fn new() -> Self {
        Self {
            inner: Mutex::new(UpstreamPoolInner {
                idle: HashMap::new(),
                last_sweep: Instant::now(),
            }),
        }
    }

    fn take(&self, key: &PoolKey) -> Option<SendRequest<Full<Bytes>>> {
        let mut guard = self.inner.lock().ok()?;
        let queue = guard.idle.get_mut(key)?;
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
        if let Ok(mut guard) = self.inner.lock() {
            let now = Instant::now();
            // Periodically sweep expired/closed entries across ALL hosts so idle keys don't leak.
            if now.saturating_duration_since(guard.last_sweep) >= POOL_IDLE_TTL {
                guard.idle.retain(|_, q| {
                    q.retain(|e| {
                        now.saturating_duration_since(e.last_used) <= POOL_IDLE_TTL
                            && !e.sender.is_closed()
                    });
                    !q.is_empty()
                });
                guard.last_sweep = now;
            }
            let queue = guard.idle.entry(key).or_default();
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

pub(super) struct UpstreamTarget<'a> {
    pub(super) connector: &'a TlsConnector,
    pub(super) ignore_cert: bool,
    pub(super) upstream_port: u16,
    pub(super) host: &'a str,
}

pub(super) async fn send_upstream_https_request(
    state: &Arc<ProxyState>,
    target: &UpstreamTarget<'_>,
    out_req: Request<Full<Bytes>>,
) -> Result<(Response<Incoming>, String), Response<ProxyBody>> {
    #[cfg(test)]
    if let Some(ref connector_fn) = state.test_upstream_connector {
        let server_name = build_upstream_server_name(target.host)?;
        let stream = connector_fn(target.host.to_string(), target.upstream_port);
        let resp = send_http1_over_tls(
            state,
            target.connector,
            server_name,
            stream,
            target.host,
            out_req,
        )
        .await?;
        return Ok((resp, "test-upstream".to_string()));
    }

    let Some(ref upstream_proxy) = state.upstream_proxy else {
        return Err(plain_error_response(
            StatusCode::BAD_GATEWAY,
            "未配置上游 HTTP/SOCKS5 代理，请先在「设置 → Steam 代理」中填写可用代理地址",
        ));
    };

    let upstream_label = upstream_proxy.display_redacted();
    let pool_key = PoolKey {
        host: target.host.to_string(),
        port: target.upstream_port,
        ignore_cert: target.ignore_cert,
    };

    // 1. Fast path: try reusing an idle keep-alive TLS connection from the pool.
    let mut pending_req = out_req;
    if let Some(mut sender) = state.upstream_pool.take(&pool_key)
        && sender.ready().await.is_ok()
    {
        match sender.try_send_request(pending_req).await {
            Ok(resp) => {
                state.upstream_pool.put(pool_key, sender);
                return Ok((resp, upstream_label));
            }
            Err(mut err) => {
                if let Some(recovered) = err.take_message() {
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

    // Defense-in-depth SSRF check before dialing any upstream host.
    if !state.allow_private_proxy_targets && super::super::is_disallowed_ssrf_host(target.host) {
        return Err(plain_error_response(
            StatusCode::FORBIDDEN,
            "Blocked private or loopback upstream target",
        ));
    }

    // 2. Cold path: open a fresh TCP tunnel via the user-configured HTTP/SOCKS5 upstream proxy.
    let tcp = match connect_via_upstream(
        upstream_proxy,
        target.host,
        target.upstream_port,
        UPSTREAM_CONNECT_TIMEOUT,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => {
            state.push_log("error", target.host, "upstream-proxy", &err);
            return Err(plain_error_response(StatusCode::BAD_GATEWAY, &err));
        }
    };

    let server_name = build_upstream_server_name(target.host)?;
    let (resp, sender) = send_http1_over_tls_pooled(
        state,
        target.connector,
        server_name,
        tcp,
        target.host,
        pending_req,
    )
    .await?;
    state.upstream_pool.put(pool_key, sender);
    Ok((resp, upstream_label))
}

async fn send_http1_over_tls_pooled<IO>(
    state: &Arc<ProxyState>,
    connector: &TlsConnector,
    server_name: ServerName<'static>,
    io: IO,
    host: &str,
    out_req: Request<Full<Bytes>>,
) -> Result<(Response<Incoming>, SendRequest<Full<Bytes>>), Response<ProxyBody>>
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
) -> Result<Response<Incoming>, Response<ProxyBody>>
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

fn build_upstream_server_name(host: &str) -> Result<ServerName<'static>, Response<ProxyBody>> {
    ServerName::try_from(host.to_string()).map_err(|_| {
        plain_error_response(
            StatusCode::BAD_REQUEST,
            &format!("Invalid TLS server name `{host}`"),
        )
    })
}
