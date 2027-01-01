mod proxy_tests;

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use flate2::Compression;
use flate2::write::GzEncoder;
use http::{Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use rustls_pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::scripts::{GM_XHR_ENDPOINT, GM_XHR_TOKEN_HEADER, built_in_steam_scripts};

use super::proxy::{ProxyMetrics, ProxyState};
use super::*;

fn unique_temp_dir(label: &str) -> std::path::PathBuf {
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("baozi-test-{label}-{}-{ns}", std::process::id()))
}

#[test]
fn steam_preset_enables_tls_verification_and_json_roundtrips() {
    let cfg = AcceleratorConfig::default_steam_preset();
    assert_eq!(cfg.system_proxy_port, 26501);
    assert!(cfg.upstream_proxy.is_empty());
    assert_eq!(cfg.rules.len(), 6);

    for rule in &cfg.rules {
        assert!(
            !rule.ignore_ssl_cert_verification,
            "default Steam rule `{}` must verify upstream TLS certificates",
            rule.id
        );
    }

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
        cfg.match_host("STORE.STEAMPOWERED.COM:443")
            .map(|r| r.group),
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
        domains
            .iter()
            .filter(|d| d.as_str() == "api.steampowered.com")
            .count(),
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

    let applied_again = apply_hosts_block(&applied1, &domains1);
    assert_eq!(applied1, applied_again);

    let domains2 = vec!["login.steampowered.com".to_string()];
    let updated = apply_hosts_block(&applied1, &domains2);
    assert_eq!(updated.matches(BAOZI_HOSTS_START).count(), 1);
    assert_eq!(updated.matches(BAOZI_HOSTS_END).count(), 1);
    assert!(updated.contains("127.0.0.1 login.steampowered.com"));
    assert!(!updated.contains("steamcommunity.com"));

    let removed = remove_hosts_block(&updated);
    assert!(!has_baozi_hosts_block(&removed));
    assert_eq!(removed, original);
}

#[test]
fn ca_and_dynamic_leaf_certs_validate_and_evict_lru() {
    let dir = unique_temp_dir("certs");
    assert_eq!(cert::inspect_ca_status_in_dir(&dir), CertStatus::Missing);

    let ca = CertificateAuthority::load_or_generate(&dir).expect("generate root CA");
    assert!(dir.join(ROOT_CA_CERT_FILENAME).exists());
    assert!(dir.join(ROOT_CA_KEY_FILENAME).exists());
    assert_eq!(ca.thumbprint_sha1().len(), 40);
    assert!(ca.expires_at().ends_with('Z'));

    let ca_reloaded = CertificateAuthority::load_or_generate(&dir).expect("reload root CA");
    assert_eq!(ca.ca_cert_der(), ca_reloaded.ca_cert_der());
    assert_eq!(ca.thumbprint_sha1(), ca_reloaded.thumbprint_sha1());

    let mut test_cfg = AcceleratorConfig::default_steam_preset();
    test_cfg.rules.push(AccelerateRule {
        id: "test-lru".to_string(),
        group: SteamGroupId::Store,
        name: "Test LRU".to_string(),
        enabled: true,
        match_domains: vec!["b.com".into(), "c.com".into(), "d.com".into()],
        forward_domain: None,
        forward_ip: None,
        proxy_type: ProxyType::ReverseProxy,
        sni_override: None,
        ignore_ssl_cert_verification: false,
    });
    let resolver =
        DynamicCertResolver::with_capacity_and_config(Arc::new(ca_reloaded), 3, test_cfg);
    let ck1 = resolver
        .resolve_for_host("store.steampowered.com")
        .expect("mint leaf cert");
    assert_eq!(ck1.cert.len(), 2);
    assert_eq!(resolver.cached_count(), 1);
    // Disallowed non-configured host must be rejected.
    assert!(resolver.resolve_for_host("evil.example.com").is_err());
    // Leaf cert must not widen SAN to wildcard parent (`*.steampowered.com`).
    assert!(
        !ck1.cert[0]
            .as_ref()
            .windows(b"*.steampowered.com".len())
            .any(|w| w == b"*.steampowered.com"),
        "leaf cert must not contain wildcard parent SAN"
    );

    let ck2 = resolver
        .resolve_for_host("STORE.STEAMPOWERED.COM")
        .expect("cache hit");
    assert!(Arc::ptr_eq(&ck1, &ck2));
    assert_eq!(resolver.cached_count(), 1);

    // LRU eviction: insert b.com, c.com -> touch store.steampowered.com -> insert d.com => b.com evicted
    resolver.resolve_for_host("b.com").unwrap();
    resolver.resolve_for_host("c.com").unwrap();
    assert_eq!(resolver.cached_count(), 3);
    let _ = resolver.resolve_for_host("store.steampowered.com").unwrap();
    resolver.resolve_for_host("d.com").unwrap();
    assert_eq!(resolver.cached_count(), 3);
    assert!(resolver.contains_cached_host("store.steampowered.com"));
    assert!(!resolver.contains_cached_host("b.com"));
    assert!(resolver.contains_cached_host("c.com"));
    assert!(resolver.contains_cached_host("d.com"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn engine_requires_configured_upstream_proxy_before_starting() {
    let engine = AcceleratorEngine::new();
    let cfg = AcceleratorConfig::default_steam_preset();
    let err = engine
        .start(cfg, Vec::new())
        .expect_err("starting without upstream proxy must fail with clear guidance");
    assert!(err.contains("上游代理"), "unexpected error: {err}");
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
    assert_eq!(proxy::decompress_body(&br_buf, "br").unwrap(), payload);
}

#[test]
fn html_document_request_filter_skips_workshop_assets_and_xhr() {
    use http::{HeaderMap, HeaderValue, Method, header};

    let mut doc_headers = HeaderMap::new();
    doc_headers.insert(
        header::ACCEPT,
        HeaderValue::from_static("text/html,application/xhtml+xml,*/*;q=0.8"),
    );
    doc_headers.insert("sec-fetch-dest", HeaderValue::from_static("document"));
    assert!(proxy::is_html_document_request(
        &Method::GET,
        "/sharedfiles/filedetails/?id=123456",
        &doc_headers
    ));

    let mut script_headers = HeaderMap::new();
    script_headers.insert("sec-fetch-dest", HeaderValue::from_static("script"));
    assert!(!proxy::is_html_document_request(
        &Method::GET,
        "/public/javascript/workshop.js",
        &script_headers
    ));

    let mut xhr_headers = HeaderMap::new();
    xhr_headers.insert(
        "x-requested-with",
        HeaderValue::from_static("XMLHttpRequest"),
    );
    assert!(!proxy::is_html_document_request(
        &Method::GET,
        "/sharedfiles/ajaxgetcomments/?id=123456",
        &xhr_headers
    ));

    assert!(!proxy::is_html_document_request(
        &Method::GET,
        "/public/images/skin_1/icon.png",
        &HeaderMap::new()
    ));
    assert!(!proxy::is_html_document_request(
        &Method::POST,
        "/sharedfiles/filedetails/?id=123456",
        &doc_headers
    ));
}

#[test]
fn captures_steam_session_from_multi_cookie_and_set_cookie_headers() {
    use http::{HeaderMap, HeaderValue, header};

    let slot = Mutex::new(None);
    let mut req_headers = HeaderMap::new();
    req_headers.append(
        header::COOKIE,
        HeaderValue::from_static("sessionid=sid_abc"),
    );
    req_headers.append(
        header::COOKIE,
        HeaderValue::from_static("steamLoginSecure=76561198000000099%7C%7CeyJhbGciOiJFZERTQSJ9"),
    );
    proxy::capture_steam_session_from_headers(&slot, &req_headers);
    assert_eq!(
        slot.lock().unwrap().clone(),
        Some((
            "76561198000000099%7C%7CeyJhbGciOiJFZERTQSJ9".to_string(),
            "sid_abc".to_string()
        ))
    );

    // Response Set-Cookie refreshes session token and ignores "deleted"
    let mut resp_headers = HeaderMap::new();
    resp_headers.append(
        header::SET_COOKIE,
        HeaderValue::from_static("steamLoginSecure=deleted; Path=/"),
    );
    proxy::capture_steam_session_from_set_cookies(&slot, &resp_headers);
    assert_eq!(
        slot.lock().unwrap().as_ref().map(|(s, _)| s.as_str()),
        Some("76561198000000099%7C%7CeyJhbGciOiJFZERTQSJ9")
    );

    let mut refresh_headers = HeaderMap::new();
    refresh_headers.append(
        header::SET_COOKIE,
        HeaderValue::from_static(
            "steamLoginSecure=76561198000000099%7C%7CNEW_TOKEN_1234567890; Path=/; Secure; HttpOnly",
        ),
    );
    proxy::capture_steam_session_from_set_cookies(&slot, &refresh_headers);
    assert_eq!(
        slot.lock().unwrap().clone(),
        Some((
            "76561198000000099%7C%7CNEW_TOKEN_1234567890".to_string(),
            "sid_abc".to_string()
        ))
    );
}

#[test]
fn read_hosts_file_propagates_non_not_found_errors_and_treats_missing_as_empty() {
    let missing = unique_temp_dir("missing-hosts").join("hosts");
    assert_eq!(hosts::read_hosts_file(&missing).unwrap(), "");

    let dir = unique_temp_dir("invalid-utf8-hosts");
    std::fs::create_dir_all(&dir).unwrap();
    let bad_file = dir.join("hosts");
    std::fs::write(&bad_file, [0xff_u8, 0xfe, 0x00, 0x80]).unwrap();
    assert!(
        hosts::read_hosts_file(&bad_file).is_err(),
        "non-UTF-8 hosts file must return Err instead of wiping hosts"
    );
    assert!(
        hosts::read_hosts_file(&dir).is_err(),
        "reading a directory as hosts must return Err"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sysproxy_snapshot_persists_loads_and_clears() {
    let dir = unique_temp_dir("sysproxy-snap");
    let snap_path = dir.join("sysproxy-snapshot.json");
    assert_eq!(sysproxy::load_snapshot_from_path(&snap_path).unwrap(), None);

    let snap = SystemProxySnapshot {
        proxy_enable: 1,
        proxy_server: Some("127.0.0.1:7890".to_string()),
        proxy_override: Some("localhost;<local>".to_string()),
    };
    sysproxy::persist_snapshot_to_path(&snap_path, &snap).unwrap();
    assert_eq!(
        sysproxy::load_snapshot_from_path(&snap_path).unwrap(),
        Some(snap)
    );

    // Overwriting an existing snapshot atomically replaces it without leaving .tmp files.
    let snap2 = SystemProxySnapshot {
        proxy_enable: 0,
        proxy_server: None,
        proxy_override: Some("localhost".to_string()),
    };
    sysproxy::persist_snapshot_to_path(&snap_path, &snap2).unwrap();
    assert_eq!(
        sysproxy::load_snapshot_from_path(&snap_path).unwrap(),
        Some(snap2)
    );
    let leftover_tmps: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(
        leftover_tmps.is_empty(),
        "atomic snapshot persist must not leave .tmp files: {leftover_tmps:?}"
    );

    sysproxy::clear_snapshot_at_path(&snap_path);
    assert_eq!(sysproxy::load_snapshot_from_path(&snap_path).unwrap(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hosts_atomic_write_creates_and_replaces_without_leftover_tmp() {
    let dir = unique_temp_dir("hosts-atomic");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("hosts");

    hosts::write_hosts_file_atomic(&path, "127.0.0.1 localhost\r\n").unwrap();
    assert_eq!(
        hosts::read_hosts_file(&path).unwrap(),
        "127.0.0.1 localhost\r\n"
    );

    hosts::write_hosts_file_atomic(
        &path,
        "127.0.0.1 localhost\r\n127.0.0.1 store.steampowered.com\r\n",
    )
    .unwrap();
    assert_eq!(
        hosts::read_hosts_file(&path).unwrap(),
        "127.0.0.1 localhost\r\n127.0.0.1 store.steampowered.com\r\n"
    );

    let tmps: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(tmps.is_empty(), "leftover temp files: {tmps:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
