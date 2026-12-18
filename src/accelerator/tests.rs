use std::collections::VecDeque;
use std::io::Write;
use std::net::IpAddr;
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
    assert_eq!(cfg.doh_url, "https://dns.alidns.com/dns-query");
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

    let resolver = DynamicCertResolver::with_capacity(Arc::new(ca_reloaded), 3);
    let ck1 = resolver
        .resolve_for_host("store.steampowered.com")
        .expect("mint leaf cert");
    assert_eq!(ck1.cert.len(), 2);
    assert_eq!(resolver.cached_count(), 1);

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
fn doh_json_parser_and_override_work() {
    let sample = r#"{
        "Status": 0,
        "Answer": [
            { "name": "store.steampowered.com.", "type": 5, "TTL": 300, "data": "edge.akamai.net." },
            { "name": "edge.akamai.net.", "type": 1, "TTL": 120, "data": "23.45.67.89" }
        ]
    }"#;
    let (ips, ttl) = doh::parse_doh_json(sample).expect("parse doh json");
    assert_eq!(ips, vec!["23.45.67.89".parse::<IpAddr>().unwrap()]);
    assert_eq!(ttl, 120);

    let resolver = DohResolver::new("https://dns.alidns.com/dns-query");
    assert_eq!(
        resolver
            .resolve_ip("store.steampowered.com", Some("1.2.3.4"))
            .unwrap(),
        "1.2.3.4".parse::<IpAddr>().unwrap()
    );
}

#[test]
fn elevated_helper_returns_none_for_normal_args() {
    let args = vec!["baozi.exe".to_string(), "--minimized".to_string()];
    assert_eq!(AcceleratorEngine::run_elevated_helper(&args), None);
}

#[test]
fn loopback_tls_reverse_proxy_verifies_upstream_injects_scripts_and_protects_gm_xhr() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let ca = Arc::new(CertificateAuthority::generate_new().expect("generate test CA"));
        let resolver = Arc::new(DynamicCertResolver::new(Arc::clone(&ca)));

        #[allow(deprecated)]
        let upstream_provider = Arc::new(rustls::crypto::ring::default_provider());
        let upstream_tls_cfg = ServerConfig::builder_with_provider(upstream_provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(
                Arc::clone(&resolver) as Arc<dyn rustls::server::ResolvesServerCert>,
            );
        let upstream_acceptor = TlsAcceptor::from(Arc::new(upstream_tls_cfg));

        let upstream_connector: Arc<dyn Fn(String, u16) -> tokio::io::DuplexStream + Send + Sync> =
            Arc::new(move |_host, _port| {
                let (client_end, server_end) = tokio::io::duplex(64 * 1024);
                let acc = upstream_acceptor.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acc.accept(server_end).await else { return; };
                    let svc = service_fn(|req: Request<Incoming>| async move {
                        if req.headers().contains_key(header::IF_NONE_MATCH) {
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::NOT_MODIFIED)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap(),
                            );
                        }
                        let html = "<!doctype html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'self'\"><title>CS2</title></head><body><div class=\"apphub_AppName\">Counter-Strike 2</div></body></html>";
                        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
                        gz.write_all(html.as_bytes()).unwrap();
                        let compressed = gz.finish().unwrap();

                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                                .header(header::CONTENT_ENCODING, "gzip")
                                .header(header::ETAG, "\"v1\"")
                                .header("Content-Security-Policy", "script-src 'self'")
                                .header(header::CONTENT_LENGTH, compressed.len())
                                .body(Full::new(Bytes::from(compressed)))
                                .unwrap(),
                        )
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(tls), svc)
                        .await;
                });
                client_end
            });

        // 1. Default preset has ignore_ssl_cert_verification = false.
        // Without trusting `ca`, upstream TLS verification MUST reject the untrusted upstream cert (502)!
        let mut cfg_untrusted = AcceleratorConfig::default_steam_preset();
        for rule in &mut cfg_untrusted.rules {
            if rule.group == SteamGroupId::Store {
                rule.forward_ip = Some("127.0.0.1".to_string());
            }
        }
        let mut raw_untrusted = ProxyState::new(
            cfg_untrusted,
            built_in_steam_scripts(),
            Arc::clone(&resolver),
            Arc::new(ProxyMetrics::default()),
            Arc::new(Mutex::new(VecDeque::new())),
            Some(443),
        )
        .unwrap();
        raw_untrusted.test_upstream_connector = Some(Arc::clone(&upstream_connector));
        let untrusted_state = Arc::new(raw_untrusted);

        let mut client_roots = RootCertStore::empty();
        client_roots
            .add(CertificateDer::from(ca.ca_cert_der().to_vec()))
            .unwrap();
        let client_tls_cfg = ClientConfig::builder_with_provider(Arc::new(
            #[allow(deprecated)]
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(client_roots.clone())
        .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(client_tls_cfg));

        {
            let (client_io, server_io) = tokio::io::duplex(64 * 1024);
            let task = tokio::spawn(async move {
                proxy::serve_tls_reverse_proxy_io(server_io, untrusted_state, None).await;
            });
            let server_name = ServerName::try_from("store.steampowered.com".to_string()).unwrap();
            let tls = connector.connect(server_name, client_io).await.unwrap();
            let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
                .await
                .unwrap();
            tokio::spawn(async move {
                let _ = conn.await;
            });
            let req = Request::builder()
                .method("GET")
                .uri("/app/730/")
                .header(header::HOST, "store.steampowered.com")
                .body(Full::new(Bytes::new()))
                .unwrap();
            let resp = sender.send_request(req).await.unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::BAD_GATEWAY,
                "untrusted upstream cert must be rejected when ignore_ssl_cert_verification is false"
            );
            task.abort();
        }

        // 2. With `ca` in upstream root store and default ignore_ssl_cert_verification = false,
        // TLS verification succeeds against `sni_override = steamstore-a.akamaihd.net`.
        let mut cfg = AcceleratorConfig::default_steam_preset();
        for rule in &mut cfg.rules {
            if rule.group == SteamGroupId::Store {
                rule.forward_ip = Some("127.0.0.1".to_string());
            }
        }
        let metrics = Arc::new(ProxyMetrics::default());
        let logs = Arc::new(Mutex::new(VecDeque::new()));
        let mut raw_state = ProxyState::new_with_roots(
            cfg,
            built_in_steam_scripts(),
            Arc::clone(&resolver),
            Arc::clone(&metrics),
            Arc::clone(&logs),
            Some(443),
            client_roots,
        )
        .unwrap();
        raw_state.test_upstream_connector = Some(upstream_connector);
        let session_token = raw_state.gm_xhr_token.clone();
        let state = Arc::new(raw_state);

        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let proxy_state = Arc::clone(&state);
        let proxy_task = tokio::spawn(async move {
            proxy::serve_tls_reverse_proxy_io(server_io, proxy_state, None).await;
        });

        let server_name = ServerName::try_from("store.steampowered.com".to_string()).unwrap();
        let tls = connector.connect(server_name, client_io).await.unwrap();
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });

        // 3. Inject scripts + embed session token
        let req = Request::builder()
            .method("GET")
            .uri("/app/730/CounterStrike_2/")
            .header(header::HOST, "store.steampowered.com")
            .header(header::IF_NONE_MATCH, "\"v1\"")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let resp = sender.send_request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get("content-security-policy").is_none());
        assert!(resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert!(resp.headers().get(header::ETAG).is_none());

        let body_bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let html = String::from_utf8(body_bytes.to_vec()).unwrap();
        assert!(html.contains("Counter-Strike 2"));
        assert!(!html.to_ascii_lowercase().contains("content-security-policy"));
        assert!(html.contains("data-baozi-script=\"builtin-age-gate-bypass\""));
        assert!(html.contains(&session_token));
        assert!(metrics.scripts_injected.load(std::sync::atomic::Ordering::Relaxed) >= 1);

        // 4. GM_XHR security checks:
        // 4a. Evil Origin on OPTIONS must be rejected (never Access-Control-Allow-Origin: *)
        let evil_opt = Request::builder()
            .method("OPTIONS")
            .uri(GM_XHR_ENDPOINT)
            .header(header::HOST, "store.steampowered.com")
            .header(header::ORIGIN, "https://evil.example.com")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let evil_opt_resp = sender.send_request(evil_opt).await.unwrap();
        assert_eq!(evil_opt_resp.status(), StatusCode::FORBIDDEN);
        assert!(evil_opt_resp.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());

        // 4b. Steam Origin on OPTIONS reflects exact Origin (not *)
        let steam_opt = Request::builder()
            .method("OPTIONS")
            .uri(GM_XHR_ENDPOINT)
            .header(header::HOST, "store.steampowered.com")
            .header(header::ORIGIN, "https://store.steampowered.com")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let steam_opt_resp = sender.send_request(steam_opt).await.unwrap();
        assert_eq!(steam_opt_resp.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            steam_opt_resp
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some("https://store.steampowered.com")
        );

        // 4c. POST without valid X-Baozi-Token must return 403
        let unauth_post = Request::builder()
            .method("POST")
            .uri(GM_XHR_ENDPOINT)
            .header(header::HOST, "store.steampowered.com")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(r#"{"url":"https://example.com"}"#)))
            .unwrap();
        let unauth_resp = sender.send_request(unauth_post).await.unwrap();
        assert_eq!(unauth_resp.status(), StatusCode::FORBIDDEN);

        // 4d. POST with valid token targeting loopback / metadata SSRF must return 403
        for ssrf_url in [
            "http://127.0.0.1:8080/secret",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.1/admin",
            "http://localhost/health",
        ] {
            let ssrf_req = Request::builder()
                .method("POST")
                .uri(GM_XHR_ENDPOINT)
                .header(header::HOST, "store.steampowered.com")
                .header(header::CONTENT_TYPE, "application/json")
                .header(GM_XHR_TOKEN_HEADER, session_token.as_str())
                .body(Full::new(Bytes::from(
                    serde_json::json!({ "url": ssrf_url }).to_string(),
                )))
                .unwrap();
            let ssrf_resp = sender.send_request(ssrf_req).await.unwrap();
            assert_eq!(
                ssrf_resp.status(),
                StatusCode::FORBIDDEN,
                "SSRF target {ssrf_url} must be blocked"
            );
        }

        proxy_task.abort();

        // 5. GM_XHR response size cap (> 8 MiB rejected)
        let big_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let big_port = big_listener.local_addr().unwrap().port();
        let big_server = tokio::spawn(async move {
            if let Ok((stream, _)) = big_listener.accept().await {
                let svc = service_fn(|_req: Request<Incoming>| async move {
                    let body = vec![b'a'; 9 * 1024 * 1024];
                    Ok::<_, std::convert::Infallible>(
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_LENGTH, body.len())
                            .body(Full::new(Bytes::from(body)))
                            .unwrap(),
                    )
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            }
        });

        let mut cap_roots = RootCertStore::empty();
        cap_roots
            .add(CertificateDer::from(ca.ca_cert_der().to_vec()))
            .unwrap();
        let mut cap_raw = ProxyState::new_with_roots(
            AcceleratorConfig::default_steam_preset(),
            Vec::new(),
            Arc::clone(&resolver),
            Arc::new(ProxyMetrics::default()),
            Arc::new(Mutex::new(VecDeque::new())),
            None,
            cap_roots,
        )
        .unwrap();
        cap_raw.allow_private_proxy_targets = true;
        let cap_token = cap_raw.gm_xhr_token.clone();
        let cap_state = Arc::new(cap_raw);

        let (cap_client_io, cap_server_io) = tokio::io::duplex(64 * 1024);
        let cap_task = tokio::spawn(async move {
            proxy::serve_tls_reverse_proxy_io(cap_server_io, cap_state, None).await;
        });
        let cap_tls = connector
            .connect(
                ServerName::try_from("store.steampowered.com".to_string()).unwrap(),
                cap_client_io,
            )
            .await
            .unwrap();
        let (mut cap_sender, cap_conn) = hyper::client::conn::http1::handshake(TokioIo::new(cap_tls))
            .await
            .unwrap();
        tokio::spawn(async move {
            let _ = cap_conn.await;
        });

        let big_req = Request::builder()
            .method("POST")
            .uri(GM_XHR_ENDPOINT)
            .header(header::HOST, "store.steampowered.com")
            .header(header::CONTENT_TYPE, "application/json")
            .header(GM_XHR_TOKEN_HEADER, cap_token.as_str())
            .body(Full::new(Bytes::from(
                serde_json::json!({ "url": format!("http://127.0.0.1:{big_port}/big") })
                    .to_string(),
            )))
            .unwrap();
        let big_resp = cap_sender.send_request(big_req).await.unwrap();
        assert_eq!(big_resp.status(), StatusCode::BAD_GATEWAY);
        let big_body = big_resp.into_body().collect().await.unwrap().to_bytes();
        let big_text = String::from_utf8_lossy(&big_body);
        assert!(
            big_text.contains("exceeded"),
            "Expected size cap error, got: {big_text}"
        );
        cap_task.abort();
        big_server.abort();
    });
}

#[test]
fn system_proxy_tunnels_unmatched_connect_and_blocks_ssrf_and_checks_connect_before_200() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let echo_connector: Arc<dyn Fn(String, u16) -> tokio::io::DuplexStream + Send + Sync> =
            Arc::new(|_host, _port| {
                let (client_end, mut server_end) = tokio::io::duplex(16 * 1024);
                tokio::spawn(async move {
                    let mut buf = [0u8; 32];
                    if let Ok(n) = server_end.read(&mut buf).await {
                        let _ = server_end.write_all(&buf[..n]).await;
                    }
                });
                client_end
            });

        let ca = Arc::new(CertificateAuthority::generate_new().unwrap());
        let resolver = Arc::new(DynamicCertResolver::new(ca));

        // 1. Transparent tunnel for non-Steam public host
        let mut raw_state = ProxyState::new(
            AcceleratorConfig::default_steam_preset(),
            Vec::new(),
            Arc::clone(&resolver),
            Arc::new(ProxyMetrics::default()),
            Arc::new(Mutex::new(VecDeque::new())),
            None,
        )
        .unwrap();
        raw_state.test_upstream_connector = Some(echo_connector);
        let state = Arc::new(raw_state);

        let (mut client, server_io) = tokio::io::duplex(32 * 1024);
        let proxy_task = tokio::spawn(async move {
            proxy::serve_system_proxy_io(server_io, state).await;
        });

        let connect_req = "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n";
        client.write_all(connect_req.as_bytes()).await.unwrap();

        let mut hdr_buf = [0u8; 128];
        let n = client.read(&mut hdr_buf).await.unwrap();
        let hdr_str = String::from_utf8_lossy(&hdr_buf[..n]);
        assert!(hdr_str.starts_with("HTTP/1.1 200"));

        client.write_all(b"ping-baozi").await.unwrap();
        let mut echo_buf = [0u8; 32];
        let en = client.read(&mut echo_buf).await.unwrap();
        assert_eq!(&echo_buf[..en], b"ping-baozi");
        proxy_task.abort();

        // 2. SSRF block on CONNECT 127.0.0.1 / 169.254.169.254
        let ssrf_state = Arc::new(
            ProxyState::new(
                AcceleratorConfig::default_steam_preset(),
                Vec::new(),
                Arc::clone(&resolver),
                Arc::new(ProxyMetrics::default()),
                Arc::new(Mutex::new(VecDeque::new())),
                None,
            )
            .unwrap(),
        );
        let (mut ssrf_client, ssrf_server) = tokio::io::duplex(16 * 1024);
        let ssrf_task = tokio::spawn(async move {
            proxy::serve_system_proxy_io(ssrf_server, ssrf_state).await;
        });
        ssrf_client
            .write_all(b"CONNECT 127.0.0.1:8080 HTTP/1.1\r\nHost: 127.0.0.1:8080\r\n\r\n")
            .await
            .unwrap();
        let mut ssrf_buf = [0u8; 256];
        let sn = ssrf_client.read(&mut ssrf_buf).await.unwrap();
        let ssrf_hdr = String::from_utf8_lossy(&ssrf_buf[..sn]);
        assert!(
            ssrf_hdr.starts_with("HTTP/1.1 403"),
            "CONNECT to loopback must be blocked with 403, got: {ssrf_hdr}"
        );
        ssrf_task.abort();

        // 3. Unreachable port must return 502/504 BEFORE 200 OK (when private targets are allowed for test)
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unused_port = listener.local_addr().unwrap().port();
        drop(listener);

        let mut fail_state = ProxyState::new(
            AcceleratorConfig::default_steam_preset(),
            Vec::new(),
            resolver,
            Arc::new(ProxyMetrics::default()),
            Arc::new(Mutex::new(VecDeque::new())),
            None,
        )
        .unwrap();
        fail_state.allow_private_proxy_targets = true;
        let fail_state = Arc::new(fail_state);
        let (mut fail_client, fail_server) = tokio::io::duplex(16 * 1024);
        let fail_task = tokio::spawn(async move {
            proxy::serve_system_proxy_io(fail_server, fail_state).await;
        });
        let req = format!(
            "CONNECT 127.0.0.1:{unused_port} HTTP/1.1\r\nHost: 127.0.0.1:{unused_port}\r\n\r\n"
        );
        fail_client.write_all(req.as_bytes()).await.unwrap();
        let mut fail_buf = [0u8; 256];
        let fn_read = fail_client.read(&mut fail_buf).await.unwrap();
        let fail_hdr = String::from_utf8_lossy(&fail_buf[..fn_read]);
        assert!(
            fail_hdr.starts_with("HTTP/1.1 502") || fail_hdr.starts_with("HTTP/1.1 504"),
            "Failed upstream TCP connect must NOT return 200 OK, got: {fail_hdr}"
        );
        fail_task.abort();
    });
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
fn doh_rate_limit_cooldown_deprioritizes_429_ip() {
    let doh = DohResolver::new("https://dns.alidns.com/dns-query");
    let ip1: std::net::IpAddr = "23.1.17.10".parse().unwrap();
    let ip2: std::net::IpAddr = "23.1.17.20".parse().unwrap();
    doh.insert_cache("steamstore-a.akamaihd.net", vec![ip1, ip2], 120);

    assert_eq!(
        doh.resolve_ips("steamstore-a.akamaihd.net", None).unwrap(),
        vec![ip1, ip2]
    );
    doh.mark_ip_rate_limited(
        "steamstore-a.akamaihd.net",
        ip1,
        std::time::Duration::from_secs(60),
    );
    assert!(doh.is_ip_rate_limited(ip1));
    assert!(!doh.is_ip_rate_limited(ip2));
    assert_eq!(
        doh.resolve_ips("steamstore-a.akamaihd.net", None).unwrap(),
        vec![ip2, ip1]
    );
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
