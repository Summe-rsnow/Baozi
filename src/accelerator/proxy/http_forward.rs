//! SystemProxy HTTP/CONNECT handling with pre-200 TCP connect check and SSRF IP blocking.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use http::{HeaderName, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite, copy_bidirectional};
use tokio::net::TcpStream;

use crate::accelerator::config::{ProxyType, normalize_host};

use super::tls_mitm::handle_https_request;
use super::{ProxyState, UPSTREAM_CONNECT_TIMEOUT, resolve_public_socket_addrs};

pub(super) async fn handle_system_proxy_request(
    req: Request<Incoming>,
    state: Arc<ProxyState>,
) -> Response<Full<Bytes>> {
    if req.method() == Method::CONNECT {
        return handle_connect_tunnel(req, state).await;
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

async fn handle_connect_tunnel(
    req: Request<Incoming>,
    state: Arc<ProxyState>,
) -> Response<Full<Bytes>> {
    let Some(authority) = req.uri().authority().map(|a| a.to_string()) else {
        return plain_error_response(StatusCode::BAD_REQUEST, "Missing CONNECT authority");
    };
    let (target_host, target_port) = split_authority(&authority, 443);
    let matched_steam = state
        .config
        .match_host(&target_host)
        .is_some_and(|r| r.proxy_type != ProxyType::Direct);

    if matched_steam && (target_port == 443 || state.upstream_port_override.is_some()) {
        state.push_log(
            "info",
            &target_host,
            "connect-mitm",
            format!("Intercepting Steam TLS tunnel for {authority}"),
        );
        let st = Arc::clone(&state);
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
                        st.push_log(
                            "warn",
                            &target_host,
                            "mitm-tls",
                            format!("MITM TLS accept failed: {err}"),
                        );
                    }
                }
            }
        });

        return Response::builder()
            .status(StatusCode::OK)
            .body(Full::new(Bytes::new()))
            .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())));
    }

    // Transparent TCP tunnel for all non-Steam domains (SSRF-checked + connected BEFORE 200 OK!)
    #[cfg(test)]
    if let Some(ref connector_fn) = state.test_upstream_connector {
        if !state.allow_private_proxy_targets && super::is_disallowed_ssrf_host(&target_host) {
            return plain_error_response(
                StatusCode::FORBIDDEN,
                "Blocked private or loopback CONNECT target",
            );
        }
        let upstream = connector_fn(target_host.clone(), target_port);
        return spawn_tunnel_upgrade_and_ok(req, upstream, state);
    }

    let addrs = match resolve_public_socket_addrs(
        &target_host,
        target_port,
        state.allow_private_proxy_targets,
    )
    .await
    {
        Ok(addrs) => addrs,
        Err((status, msg)) => return plain_error_response(status, &msg),
    };

    let mut upstream_stream: Option<TcpStream> = None;
    let mut saw_timeout = false;
    for addr in addrs.into_iter().take(4) {
        match tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(tcp)) => {
                let _ = tcp.set_nodelay(true);
                upstream_stream = Some(tcp);
                break;
            }
            Ok(Err(_)) => {}
            Err(_) => {
                saw_timeout = true;
            }
        }
    }

    let Some(upstream) = upstream_stream else {
        return plain_error_response(
            if saw_timeout {
                StatusCode::GATEWAY_TIMEOUT
            } else {
                StatusCode::BAD_GATEWAY
            },
            "Failed to establish upstream CONNECT tunnel",
        );
    };

    spawn_tunnel_upgrade_and_ok(req, upstream, state)
}

fn spawn_tunnel_upgrade_and_ok<U>(
    req: Request<Incoming>,
    mut upstream: U,
    state: Arc<ProxyState>,
) -> Response<Full<Bytes>>
where
    U: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        if let Ok(upgraded) = hyper::upgrade::on(req).await {
            let mut client_io = TokioIo::new(upgraded);
            if let Ok((up, down)) = copy_bidirectional(&mut client_io, &mut upstream).await {
                state
                    .metrics
                    .bytes_transferred
                    .fetch_add(up + down, Ordering::Relaxed);
            }
        }
    });

    Response::builder()
        .status(StatusCode::OK)
        .body(Full::new(Bytes::new()))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

async fn forward_plain_http(
    req: Request<Incoming>,
    state: &Arc<ProxyState>,
) -> Response<Full<Bytes>> {
    let Some(host) = req.uri().host().map(|h| h.to_string()) else {
        return plain_error_response(
            StatusCode::BAD_REQUEST,
            "Missing host in HTTP proxy request",
        );
    };
    let port = req.uri().port_u16().unwrap_or(80);
    let addrs =
        match resolve_public_socket_addrs(&host, port, state.allow_private_proxy_targets).await {
            Ok(a) => a,
            Err((status, msg)) => return plain_error_response(status, &msg),
        };

    let mut connected = None;
    for addr in addrs.into_iter().take(4) {
        if let Ok(Ok(s)) =
            tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, TcpStream::connect(addr)).await
        {
            connected = Some(s);
            break;
        }
    }
    let Some(stream) = connected else {
        return plain_error_response(
            StatusCode::BAD_GATEWAY,
            "Failed to connect to HTTP upstream",
        );
    };

    let (parts, body) = req.into_parts();
    let body_bytes = match body.collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return plain_error_response(StatusCode::BAD_REQUEST, "Failed to read request body");
        }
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
        return plain_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to build upstream request",
        );
    };

    let Ok((mut sender, conn)) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await
    else {
        return plain_error_response(StatusCode::BAD_GATEWAY, "Upstream HTTP handshake failed");
    };
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let Ok(resp) = sender.send_request(out_req).await else {
        return plain_error_response(StatusCode::BAD_GATEWAY, "Upstream HTTP request failed");
    };
    let (r_parts, r_body) = resp.into_parts();
    let r_bytes = r_body
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();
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

pub(super) fn plain_error_response(status: StatusCode, msg: &str) -> Response<Full<Bytes>> {
    let bytes = Bytes::from(msg.as_bytes().to_vec());
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(Full::new(bytes))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

pub(super) fn is_hop_by_hop_header(name: &HeaderName) -> bool {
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
