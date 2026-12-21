//! Authenticated, SSRF-hardened `GM_xmlhttpRequest` bridge endpoint.

use std::collections::HashMap;
use std::io::Read;
use std::net::ToSocketAddrs;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use serde::{Deserialize, Serialize};

use crate::accelerator::config::{AcceleratorConfig, normalize_host};
use crate::scripts::GM_XHR_TOKEN_HEADER;

use super::{ProxyState, is_disallowed_ssrf_host, is_disallowed_ssrf_ip};

pub(crate) const MAX_GM_XHR_REQUEST_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_GM_XHR_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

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

fn is_valid_gm_xhr_origin(origin: &str, req_host: &str, config: &AcceleratorConfig) -> bool {
    let Ok(parsed) = url::Url::parse(origin.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return false;
    }
    let Some(origin_host) = parsed.host_str().map(normalize_host) else {
        return false;
    };
    if origin_host.is_empty() {
        return false;
    }
    let normalized_req_host = normalize_host(req_host);
    (!normalized_req_host.is_empty() && origin_host == normalized_req_host)
        || config.match_host(&origin_host).is_some()
}

fn validate_gm_xhr_url(
    raw_url: &str,
    allow_private: bool,
) -> Result<url::Url, (StatusCode, String)> {
    let parsed = url::Url::parse(raw_url.trim())
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("Invalid GM_xhr URL: {e}")))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err((
            StatusCode::BAD_REQUEST,
            "Only http:// and https:// URLs are permitted".to_string(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err((
            StatusCode::BAD_REQUEST,
            "Credentials in URL are not permitted".to_string(),
        ));
    }
    let Some(host) = parsed.host_str() else {
        return Err((
            StatusCode::BAD_REQUEST,
            "Missing host in GM_xhr URL".to_string(),
        ));
    };
    if !allow_private && is_disallowed_ssrf_host(host) {
        return Err((
            StatusCode::FORBIDDEN,
            format!("Blocked private or loopback GM_xhr target `{host}`"),
        ));
    }
    let port = parsed
        .port_or_known_default()
        .unwrap_or(if parsed.scheme() == "https" { 443 } else { 80 });
    if !allow_private {
        let resolved: Vec<_> = (host, port)
            .to_socket_addrs()
            .map_err(|e| {
                (
                    StatusCode::BAD_GATEWAY,
                    format!("DNS resolution failed: {e}"),
                )
            })?
            .collect();
        if resolved.is_empty() {
            return Err((
                StatusCode::BAD_GATEWAY,
                "DNS resolution returned no addresses".to_string(),
            ));
        }
        if resolved.iter().any(|sa| is_disallowed_ssrf_ip(sa.ip())) {
            return Err((
                StatusCode::FORBIDDEN,
                format!("Blocked private or loopback GM_xhr resolution for `{host}`"),
            ));
        }
    }
    Ok(parsed)
}

pub(super) async fn handle_gm_xhr_request(
    req: Request<Incoming>,
    state: &Arc<ProxyState>,
) -> Response<Full<Bytes>> {
    let req_host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let origin_header = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    if let Some(ref origin) = origin_header
        && !is_valid_gm_xhr_origin(origin, &req_host, &state.config)
    {
        return gm_xhr_json_response(
            StatusCode::FORBIDDEN,
            serde_json::json!({ "error": "Origin not permitted for GM_xhr bridge" }).to_string(),
            None,
        );
    }

    if req.method() == Method::OPTIONS {
        let Some(ref origin) = origin_header else {
            return gm_xhr_json_response(
                StatusCode::FORBIDDEN,
                serde_json::json!({ "error": "Missing Origin on CORS preflight" }).to_string(),
                None,
            );
        };
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.as_str())
            .header(header::VARY, "Origin")
            .header("Access-Control-Allow-Methods", "POST")
            .header(
                "Access-Control-Allow-Headers",
                format!("Content-Type, {GM_XHR_TOKEN_HEADER}"),
            )
            .header(header::CONTENT_LENGTH, "0")
            .body(Full::new(Bytes::new()))
            .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())));
    }

    if req.method() != Method::POST {
        return gm_xhr_json_response(
            StatusCode::METHOD_NOT_ALLOWED,
            serde_json::json!({ "error": "GM_xmlhttpRequest bridge requires POST" }).to_string(),
            origin_header.as_deref(),
        );
    }

    let provided_token = req
        .headers()
        .get(GM_XHR_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let token_valid = !provided_token.is_empty()
        && constant_time_eq(provided_token.as_bytes(), state.gm_xhr_token.as_bytes());
    if !token_valid {
        return gm_xhr_json_response(
            StatusCode::FORBIDDEN,
            serde_json::json!({ "error": "Invalid or missing GM_xhr session token" }).to_string(),
            origin_header.as_deref(),
        );
    }

    let body_bytes = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(err) => {
            return gm_xhr_json_response(
                StatusCode::BAD_REQUEST,
                serde_json::json!({ "error": format!("Failed to read body: {err}") }).to_string(),
                origin_header.as_deref(),
            );
        }
    };
    if body_bytes.len() > MAX_GM_XHR_REQUEST_BYTES {
        return gm_xhr_json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            serde_json::json!({ "error": "GM_xhr request body too large" }).to_string(),
            origin_header.as_deref(),
        );
    }

    let xhr_req: GmXhrRequest = match serde_json::from_slice(&body_bytes) {
        Ok(r) => r,
        Err(err) => {
            return gm_xhr_json_response(
                StatusCode::BAD_REQUEST,
                serde_json::json!({ "error": format!("Invalid GM_xhr JSON: {err}") }).to_string(),
                origin_header.as_deref(),
            );
        }
    };

    let url_check = xhr_req.url.clone();
    let allow_private = state.allow_private_proxy_targets;
    let validated =
        tokio::task::spawn_blocking(move || validate_gm_xhr_url(&url_check, allow_private)).await;
    match validated {
        Ok(Ok(_)) => {}
        Ok(Err((status, err))) => {
            return gm_xhr_json_response(
                status,
                serde_json::json!({ "error": err }).to_string(),
                origin_header.as_deref(),
            );
        }
        Err(err) => {
            return gm_xhr_json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                serde_json::json!({ "error": format!("Task join error: {err}") }).to_string(),
                origin_header.as_deref(),
            );
        }
    }

    state.push_log("info", "gm_xhr", &xhr_req.method, xhr_req.url.clone());

    let proxy_url = state.upstream_proxy.as_ref().map(|p| p.ureq_proxy_url());
    let result =
        tokio::task::spawn_blocking(move || execute_gm_xhr(xhr_req, proxy_url.as_deref())).await;
    match result {
        Ok(Ok(resp)) => gm_xhr_json_response(
            StatusCode::OK,
            serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string()),
            origin_header.as_deref(),
        ),
        Ok(Err(err)) => gm_xhr_json_response(
            StatusCode::BAD_GATEWAY,
            serde_json::json!({ "error": err }).to_string(),
            origin_header.as_deref(),
        ),
        Err(err) => gm_xhr_json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            serde_json::json!({ "error": format!("Task join error: {err}") }).to_string(),
            origin_header.as_deref(),
        ),
    }
}

fn execute_gm_xhr(req: GmXhrRequest, proxy_url: Option<&str>) -> Result<GmXhrResponse, String> {
    let timeout_ms = req.timeout_ms.unwrap_or(15_000).clamp(1_000, 30_000);
    let mut cfg_builder = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(timeout_ms)))
        .http_status_as_error(false)
        .max_redirects(0);
    if let Some(url) = proxy_url
        && let Ok(proxy) = ureq::Proxy::new(url)
    {
        cfg_builder = cfg_builder.proxy(Some(proxy));
    }
    let cfg = cfg_builder.build();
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

    let mut raw_buf = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take((MAX_GM_XHR_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut raw_buf)
        .map_err(|e| format!("Failed reading GM_xmlhttpRequest response: {e}"))?;
    if raw_buf.len() > MAX_GM_XHR_RESPONSE_BYTES {
        return Err(format!(
            "GM_xmlhttpRequest response exceeded {} MiB limit",
            MAX_GM_XHR_RESPONSE_BYTES / (1024 * 1024)
        ));
    }
    let response_text = String::from_utf8_lossy(&raw_buf).into_owned();

    Ok(GmXhrResponse {
        status: status.as_u16(),
        status_text: status.canonical_reason().unwrap_or("").to_string(),
        response_headers: header_lines,
        response_text,
        final_url: req.url,
    })
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn gm_xhr_json_response(
    status: StatusCode,
    body: String,
    validated_origin: Option<&str>,
) -> Response<Full<Bytes>> {
    let bytes = Bytes::from(body.into_bytes());
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CONTENT_LENGTH, bytes.len());
    if let Some(origin) = validated_origin {
        builder = builder
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
            .header(header::VARY, "Origin");
    }
    builder
        .body(Full::new(bytes))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}
