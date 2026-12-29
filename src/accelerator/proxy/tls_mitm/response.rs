//! Response construction, bounded decompression, and HTML navigation classification.

use std::io::Read;

use bytes::Bytes;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use http::{HeaderMap, Method, Response, StatusCode, header};
use http_body_util::BodyExt;
use hyper::body::Incoming;

use super::super::http_forward::is_hop_by_hop_header;
use super::super::{MAX_INJECTABLE_HTML_BYTES, ProxyBody, empty_body, full_body};

pub(super) fn build_final_response(
    status: StatusCode,
    headers: &HeaderMap,
    body: Bytes,
    strip_encoding_and_csp: bool,
) -> Response<ProxyBody> {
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
                || name
                    .as_str()
                    .eq_ignore_ascii_case("content-security-policy")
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
        .body(full_body(body))
        .unwrap_or_else(|_| Response::new(empty_body()))
}

pub(super) fn build_streaming_response(
    status: StatusCode,
    orig_headers: &HeaderMap,
    body: Incoming,
) -> Response<ProxyBody> {
    let mut builder = Response::builder().status(status);
    for (name, val) in orig_headers {
        if is_hop_by_hop_header(name) || name.as_str().eq_ignore_ascii_case("alt-svc") {
            continue;
        }
        builder = builder.header(name, val);
    }
    builder
        .body(body.boxed())
        .unwrap_or_else(|_| Response::new(empty_body()))
}

pub(crate) fn decompress_body(raw: &[u8], content_encoding: &str) -> Result<Vec<u8>, String> {
    let enc = content_encoding
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let cap = (MAX_INJECTABLE_HTML_BYTES + 1) as u64;
    let out = match enc.as_str() {
        "" | "identity" => {
            if raw.len() > MAX_INJECTABLE_HTML_BYTES {
                return Err("HTML response exceeds injectable size limit".to_string());
            }
            return Ok(raw.to_vec());
        }
        "gzip" | "x-gzip" => {
            let mut dec = GzDecoder::new(raw).take(cap);
            let mut out = Vec::new();
            dec.read_to_end(&mut out)
                .map_err(|e| format!("gzip decompression failed: {e}"))?;
            out
        }
        "deflate" => {
            let mut out = Vec::new();
            let mut zlib = ZlibDecoder::new(raw).take(cap);
            if zlib.read_to_end(&mut out).is_ok() {
                out
            } else {
                out.clear();
                let mut raw_def = DeflateDecoder::new(raw).take(cap);
                raw_def
                    .read_to_end(&mut out)
                    .map_err(|e| format!("deflate decompression failed: {e}"))?;
                out
            }
        }
        "br" => {
            let mut dec = brotli::Decompressor::new(raw, 4096).take(cap);
            let mut out = Vec::new();
            dec.read_to_end(&mut out)
                .map_err(|e| format!("brotli decompression failed: {e}"))?;
            out
        }
        other => return Err(format!("Unsupported Content-Encoding `{other}`")),
    };

    if out.len() > MAX_INJECTABLE_HTML_BYTES {
        return Err("Decompressed HTML exceeds injectable size limit".to_string());
    }
    Ok(out)
}

/// Returns `true` only when a request looks like a top-level HTML document navigation
/// eligible for userscript injection (avoiding cache-busting on JS/CSS/images/XHR).
pub(crate) fn is_html_document_request(method: &Method, pq: &str, headers: &HeaderMap) -> bool {
    if *method != Method::GET {
        return false;
    }
    if let Some(dest) = headers
        .get("sec-fetch-dest")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        && !dest.is_empty()
    {
        return dest.eq_ignore_ascii_case("document")
            || dest.eq_ignore_ascii_case("iframe")
            || dest.eq_ignore_ascii_case("frame");
    }
    if let Some(xhr) = headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        && xhr.eq_ignore_ascii_case("xmlhttprequest")
    {
        return false;
    }
    let path_only = pq.split('?').next().unwrap_or(pq).to_ascii_lowercase();
    for ext in [
        ".js", ".mjs", ".css", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".ico", ".woff",
        ".woff2", ".ttf", ".json", ".xml", ".mp4", ".webm", ".vdf", ".zip",
    ] {
        if path_only.ends_with(ext) {
            return false;
        }
    }
    match headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()) {
        Some(accept) => {
            let lower = accept.to_ascii_lowercase();
            lower.contains("text/html") || lower.contains("*/*")
        }
        None => true,
    }
}
