//! TLS MITM reverse proxy handler, upstream HTTP/SOCKS5 forwarding, decompression, and userscript injection.

mod pool;
mod response;
mod session;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use http::{
    HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, Uri, header,
};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;

use crate::accelerator::config::{AccelerateRule, ProxyType, normalize_host};
use crate::scripts::{self, GM_XHR_ENDPOINT, UserScript};

use super::gm_xhr::handle_gm_xhr_request;
use super::http_forward::{is_hop_by_hop_header, plain_error_response};
use super::{
    MAX_BUFFERED_REQUEST_BYTES, MAX_INJECTABLE_HTML_BYTES, ProxyBody, ProxyState, empty_body,
};

pub(super) use pool::{NoCertVerification, UpstreamConnPool};
use pool::{UpstreamTarget, send_upstream_https_request};
use response::{build_final_response, build_streaming_response};
#[cfg(test)]
pub(crate) use response::{decompress_body, is_html_document_request};
#[cfg(not(test))]
use response::{decompress_body, is_html_document_request};
use session::is_steam_community_host;
#[cfg(test)]
pub(crate) use session::{
    capture_steam_session_from_headers, capture_steam_session_from_set_cookies,
};
#[cfg(not(test))]
use session::{capture_steam_session_from_headers, capture_steam_session_from_set_cookies};

pub(super) async fn handle_https_request(
    req: Request<Incoming>,
    state: Arc<ProxyState>,
    fallback_host: Option<String>,
) -> Response<ProxyBody> {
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
    let Some(ref active_rule) = matched_rule else {
        return plain_error_response(
            StatusCode::FORBIDDEN,
            "Host not allowed by Steam acceleration rules",
        );
    };
    if active_rule.proxy_type == ProxyType::Direct {
        return plain_error_response(
            StatusCode::FORBIDDEN,
            "Direct-bypass host is not permitted on reverse proxy endpoint",
        );
    }
    if !state.allow_private_proxy_targets && super::is_disallowed_ssrf_host(&host) {
        return plain_error_response(StatusCode::FORBIDDEN, "Blocked private or loopback target");
    }

    // Handle explicit Redirect rules
    if active_rule.proxy_type == ProxyType::Redirect
        && let Some(ref target) = active_rule.forward_domain
    {
        let target = target.trim();
        if !target.is_empty() {
            let loc = format!("https://{target}{pq}");
            state.push_log("info", &host, "redirect", format!("302 -> {loc}"));
            return Response::builder()
                .status(StatusCode::FOUND)
                .header(header::LOCATION, loc)
                .header(header::CONTENT_LENGTH, "0")
                .body(empty_body())
                .unwrap_or_else(|_| Response::new(empty_body()));
        }
    }

    let upstream_port = state.upstream_port_override.unwrap_or(443);
    let ignore_cert = matched_rule
        .as_ref()
        .is_some_and(|r| r.ignore_ssl_cert_verification);
    let connector = if ignore_cert {
        &state.insecure_connector
    } else {
        &state.verified_connector
    };

    let active_scripts: Arc<Vec<UserScript>> =
        if state.script_injection_enabled.load(Ordering::Relaxed) {
            state
                .scripts
                .read()
                .map(|g| Arc::clone(&*g))
                .unwrap_or_else(|_| Arc::new(Vec::new()))
        } else {
            Arc::new(Vec::new())
        };

    let (parts, req_body) = req.into_parts();
    let req_bytes = match Limited::new(req_body, MAX_BUFFERED_REQUEST_BYTES)
        .collect()
        .await
    {
        Ok(c) => c.to_bytes(),
        Err(err) => {
            let status = if err
                .downcast_ref::<http_body_util::LengthLimitError>()
                .is_some()
            {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::BAD_REQUEST
            };
            return plain_error_response(status, &format!("Request body read error: {err}"));
        }
    };

    // Only strip conditional cache headers on actual HTML document navigations eligible for injection.
    let should_consider_inject = active_scripts
        .iter()
        .any(|s| s.enabled && scripts::url_matches_script(&full_url, s))
        && is_html_document_request(&parts.method, &pq, &parts.headers);

    let out_req = match build_upstream_request(
        &parts.method,
        &pq,
        &parts.headers,
        &host,
        should_consider_inject,
        req_bytes,
    ) {
        Ok(r) => r,
        Err(resp) => return resp,
    };

    let target = UpstreamTarget {
        connector,
        ignore_cert,
        upstream_port,
        host: &host,
    };

    let (upstream_resp, upstream_label) =
        match send_upstream_https_request(&state, &target, out_req).await {
            Ok(r) => r,
            Err(err_resp) => return err_resp,
        };

    let (resp_parts, resp_body) = upstream_resp.into_parts();
    if is_steam_community_host(&host) {
        capture_steam_session_from_set_cookies(&state.captured_steam_session, &resp_parts.headers);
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
    let declared_len_fits = resp_parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
        .is_none_or(|len| len <= MAX_INJECTABLE_HTML_BYTES);

    // Stream non-HTML, non-200, or oversized responses directly without buffering in RAM.
    if !(should_consider_inject
        && resp_parts.status == StatusCode::OK
        && is_html
        && declared_len_fits)
    {
        if let Some(len) = resp_parts
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
        {
            state
                .metrics
                .bytes_transferred
                .fetch_add(len, Ordering::Relaxed);
        }
        state.push_log(
            "info",
            &host,
            "proxy",
            format!(
                "{} {} -> {}",
                resp_parts.status.as_u16(),
                pq,
                upstream_label
            ),
        );
        return build_streaming_response(resp_parts.status, &resp_parts.headers, resp_body);
    }

    let raw_resp_bytes = match Limited::new(resp_body, MAX_INJECTABLE_HTML_BYTES)
        .collect()
        .await
    {
        Ok(c) => c.to_bytes(),
        Err(err) => {
            return plain_error_response(
                StatusCode::BAD_GATEWAY,
                &format!("Upstream body read error: {err}"),
            );
        }
    };

    if raw_resp_bytes.len() <= MAX_INJECTABLE_HTML_BYTES {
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
        format!(
            "{} {} -> {}",
            resp_parts.status.as_u16(),
            pq,
            upstream_label
        ),
    );

    build_final_response(
        resp_parts.status,
        &resp_parts.headers,
        raw_resp_bytes,
        false,
    )
}

fn build_upstream_request(
    method: &Method,
    pq: &str,
    headers: &HeaderMap,
    host: &str,
    should_consider_inject: bool,
    req_bytes: Bytes,
) -> Result<Request<Full<Bytes>>, Response<ProxyBody>> {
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
            out_builder = out_builder.header(header::ACCEPT_ENCODING, "gzip, deflate, br");
            continue;
        }
        out_builder = out_builder.header(name, val);
    }
    if should_consider_inject && !has_accept_encoding {
        out_builder = out_builder.header(header::ACCEPT_ENCODING, "gzip, deflate, br");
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
