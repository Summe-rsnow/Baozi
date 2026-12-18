//! DNS-over-HTTPS (RFC 8484 wireformat + JSON) resolver with in-memory TTL cache,
//! `forward_ip` override, direct-IP DoH fallbacks, direct UDP DNS fallback, and system DNS fallback.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs, UdpSocket};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use base64::Engine;
use serde::Deserialize;

const MIN_TTL_SECS: u64 = 30;
const MAX_TTL_SECS: u64 = 600;
const DOH_TIMEOUT_SECS: u64 = 5;
const UDP_DNS_TIMEOUT_SECS: u64 = 2;

/// Direct-IP DoH fallback endpoints (immune to local hosts loops and DNS pollution).
const FALLBACK_DOH_ENDPOINTS: &[&str] = &[
    "https://223.5.5.5/dns-query",
    "https://223.5.5.5/resolve",
    "https://1.12.12.12/dns-query",
];

/// Direct public UDP DNS fallbacks (bypass system hosts file completely).
const FALLBACK_UDP_SERVERS: &[&str] = &["223.5.5.5:53", "119.29.29.29:53"];

#[derive(Debug, Clone)]
struct CacheEntry {
    ips: Vec<IpAddr>,
    expires_at: Instant,
}

#[derive(Debug, Deserialize)]
struct DohJsonResponse {
    #[serde(rename = "Status", default)]
    status: u32,
    #[serde(rename = "Answer", default)]
    answer: Vec<DohAnswer>,
}

#[derive(Debug, Deserialize)]
struct DohAnswer {
    #[serde(rename = "type", default)]
    record_type: u16,
    #[serde(rename = "TTL", default)]
    ttl: u64,
    #[serde(default)]
    data: String,
}

/// Thread-safe DoH resolver with TTL caching, per-IP 429 cooldowns, and pinned IP override support.
#[derive(Debug, Clone)]
pub struct DohResolver {
    doh_url: String,
    cache: Arc<RwLock<HashMap<String, CacheEntry>>>,
    rate_limited: Arc<RwLock<HashMap<IpAddr, Instant>>>,
}

impl DohResolver {
    pub fn new(doh_url: impl Into<String>) -> Self {
        Self {
            doh_url: doh_url.into(),
            cache: Arc::new(RwLock::new(HashMap::new())),
            rate_limited: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn doh_url(&self) -> &str {
        &self.doh_url
    }

    /// Resolves `host` to its primary preferred `IpAddr`.
    pub fn resolve_ip(&self, host: &str, forward_ip: Option<&str>) -> Result<IpAddr, String> {
        let ips = self.resolve_ips(host, forward_ip)?;
        ips.into_iter()
            .next()
            .ok_or_else(|| format!("No usable IP resolved for `{host}`"))
    }

    /// Resolves `host` to a prioritized list of candidate `IpAddr`s using:
    /// 1. Explicit `forward_ip` override if provided;
    /// 2. Direct IP literal if `host` is already an IP;
    /// 3. In-memory TTL cache (ordered with last-known-good IPs first);
    /// 4. Configured DoH URL (supports both RFC 8484 wireformat `/dns-query` and JSON `/resolve`);
    /// 5. Built-in direct-IP DoH fallbacks (`223.5.5.5`, `1.12.12.12`);
    /// 6. Direct UDP DNS fallback (`223.5.5.5:53`, `119.29.29.29:53`) bypassing `hosts`;
    /// 7. System DNS fallback (filtering loopback for external hosts to avoid Hosts443 loops).
    pub fn resolve_ips(&self, host: &str, forward_ip: Option<&str>) -> Result<Vec<IpAddr>, String> {
        if let Some(pinned) = forward_ip.map(str::trim).filter(|s| !s.is_empty()) {
            let ip = pinned
                .parse::<IpAddr>()
                .map_err(|e| format!("Invalid forward_ip `{pinned}`: {e}"))?;
            return Ok(vec![ip]);
        }

        let clean_host = host.trim().to_ascii_lowercase();
        if clean_host.is_empty() {
            return Err("Cannot resolve empty hostname".to_string());
        }

        if let Ok(ip) = clean_host.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }

        if let Ok(guard) = self.cache.read()
            && let Some(entry) = guard.get(&clean_host)
            && entry.expires_at > Instant::now()
            && !entry.ips.is_empty()
        {
            return Ok(self.prioritize_healthy_ips(entry.ips.clone()));
        }

        let mut last_err = String::new();

        if clean_host != "localhost" {
            let agent = build_direct_doh_agent();

            // 1. Try configured DoH URL first.
            let configured = self.doh_url.trim();
            if !configured.is_empty() {
                match query_doh_endpoint(&agent, configured, &clean_host) {
                    Ok((ips, ttl)) if !ips.is_empty() => {
                        self.insert_cache(&clean_host, ips.clone(), ttl);
                        return Ok(ips);
                    }
                    Ok(_) => last_err = format!("DoH `{configured}` returned no usable IPs"),
                    Err(e) => last_err = e,
                }
            }

            // 2. Try built-in direct-IP DoH fallback endpoints.
            for &endpoint in FALLBACK_DOH_ENDPOINTS {
                if endpoint.eq_ignore_ascii_case(configured) {
                    continue;
                }
                match query_doh_endpoint(&agent, endpoint, &clean_host) {
                    Ok((ips, ttl)) if !ips.is_empty() => {
                        self.insert_cache(&clean_host, ips.clone(), ttl);
                        return Ok(ips);
                    }
                    Ok(_) => {}
                    Err(e) => last_err = e,
                }
            }

            // 3. Direct UDP DNS fallback (immune to local hosts loopback & HTTPS proxy issues).
            for &server in FALLBACK_UDP_SERVERS {
                match query_udp_dns(server, &clean_host) {
                    Ok((ips, ttl)) if !ips.is_empty() => {
                        self.insert_cache(&clean_host, ips.clone(), ttl);
                        return Ok(ips);
                    }
                    Ok(_) => {}
                    Err(e) => last_err = e,
                }
            }
        }

        // 4. Fallback to system DNS (skip loopback for external hostnames so Hosts443 never loops).
        let allow_loopback = clean_host == "localhost";
        let addrs = (clean_host.as_str(), 443).to_socket_addrs().map_err(|e| {
            if last_err.is_empty() {
                format!("Failed to resolve `{clean_host}` via DoH and system DNS: {e}")
            } else {
                format!("Failed to resolve `{clean_host}` (DoH/UDP: {last_err}; system DNS: {e})")
            }
        })?;

        let mut resolved: Vec<IpAddr> = Vec::new();
        for sa in addrs {
            let ip = sa.ip();
            if (allow_loopback || !ip.is_loopback()) && !resolved.contains(&ip) {
                resolved.push(ip);
            }
        }

        // Prefer IPv4 first for broad CDN compatibility.
        resolved.sort_by_key(|ip| if ip.is_ipv4() { 0 } else { 1 });

        if !resolved.is_empty() {
            self.insert_cache(&clean_host, resolved.clone(), MIN_TTL_SECS);
            Ok(resolved)
        } else if last_err.is_empty() {
            Err(format!(
                "No non-loopback IP found for `{clean_host}` (DoH failed and system DNS returned only loopback)"
            ))
        } else {
            Err(format!(
                "No non-loopback IP found for `{clean_host}` (last DoH/UDP error: {last_err}; system DNS returned only loopback)"
            ))
        }
    }

    /// Promotes a verified reachable IP to the front of the cache entry for `host`.
    pub fn promote_ip(&self, host: &str, good_ip: IpAddr) {
        let key = host.trim().to_ascii_lowercase();
        if let Ok(mut guard) = self.cache.write()
            && let Some(entry) = guard.get_mut(&key)
            && let Some(pos) = entry.ips.iter().position(|&ip| ip == good_ip)
            && pos > 0
        {
            entry.ips.remove(pos);
            entry.ips.insert(0, good_ip);
        }
    }

    /// Demotes a timed-out or failed IP to the back of the cache entry for `host`.
    pub fn demote_ip(&self, host: &str, bad_ip: IpAddr) {
        let key = host.trim().to_ascii_lowercase();
        if let Ok(mut guard) = self.cache.write()
            && let Some(entry) = guard.get_mut(&key)
            && entry.ips.len() > 1
            && let Some(pos) = entry.ips.iter().position(|&ip| ip == bad_ip)
        {
            entry.ips.remove(pos);
            entry.ips.push(bad_ip);
        }
    }

    /// Marks `ip` as temporarily rate-limited (HTTP 429) for `cooldown` and demotes it.
    pub fn mark_ip_rate_limited(&self, host: &str, ip: IpAddr, cooldown: Duration) {
        if let Ok(mut guard) = self.rate_limited.write() {
            let now = Instant::now();
            guard.retain(|_, until| *until > now);
            guard.insert(ip, now + cooldown);
        }
        self.demote_ip(host, ip);
    }

    /// Returns `true` if `ip` is currently inside a 429 rate-limit cooldown window.
    pub fn is_ip_rate_limited(&self, ip: IpAddr) -> bool {
        self.rate_limited
            .read()
            .ok()
            .and_then(|g| g.get(&ip).copied())
            .is_some_and(|until| until > Instant::now())
    }

    /// Moves non-rate-limited IPs ahead of any IPs currently in 429 cooldown.
    fn prioritize_healthy_ips(&self, mut ips: Vec<IpAddr>) -> Vec<IpAddr> {
        let Ok(guard) = self.rate_limited.read() else {
            return ips;
        };
        if guard.is_empty() {
            return ips;
        }
        let now = Instant::now();
        ips.sort_by_key(|ip| {
            if guard.get(ip).is_some_and(|until| *until > now) {
                1u8
            } else {
                0u8
            }
        });
        ips
    }

    /// Manually seeds the in-memory cache (useful for tests or custom overrides).
    pub fn insert_cache(&self, host: &str, ips: Vec<IpAddr>, ttl_secs: u64) {
        if ips.is_empty() {
            return;
        }
        let clamped = ttl_secs.clamp(MIN_TTL_SECS, MAX_TTL_SECS);
        if let Ok(mut guard) = self.cache.write() {
            guard.insert(
                host.trim().to_ascii_lowercase(),
                CacheEntry {
                    ips,
                    expires_at: Instant::now() + Duration::from_secs(clamped),
                },
            );
        }
    }

    pub fn clear_cache(&self) {
        if let Ok(mut guard) = self.cache.write() {
            guard.clear();
        }
    }
}

fn build_direct_doh_agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(DOH_TIMEOUT_SECS)))
        .proxy(None)
        .build();
    ureq::Agent::new_with_config(config)
}

fn query_doh_endpoint(
    agent: &ureq::Agent,
    endpoint: &str,
    host: &str,
) -> Result<(Vec<IpAddr>, u64), String> {
    let lower = endpoint.to_ascii_lowercase();
    let prefer_json = lower.contains("/resolve");

    if prefer_json {
        query_doh_json(agent, endpoint, host).or_else(|_| query_doh_wire(agent, endpoint, host))
    } else {
        query_doh_wire(agent, endpoint, host).or_else(|_| query_doh_json(agent, endpoint, host))
    }
}

fn query_doh_wire(
    agent: &ureq::Agent,
    endpoint: &str,
    host: &str,
) -> Result<(Vec<IpAddr>, u64), String> {
    let packet = encode_dns_query_a(host)?;
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&packet);
    let separator = if endpoint.contains('?') { '&' } else { '?' };
    let url = format!("{}{separator}dns={encoded}", endpoint.trim());

    let mut resp = agent
        .get(&url)
        .header("Accept", "application/dns-message")
        .call()
        .map_err(|e| format!("DoH wire request to `{endpoint}` failed: {e}"))?;

    let bytes = resp
        .body_mut()
        .read_to_vec()
        .map_err(|e| format!("Failed to read DoH wire response from `{endpoint}`: {e}"))?;

    parse_dns_wire_response(&bytes)
}

fn query_doh_json(
    agent: &ureq::Agent,
    endpoint: &str,
    host: &str,
) -> Result<(Vec<IpAddr>, u64), String> {
    let separator = if endpoint.contains('?') { '&' } else { '?' };
    let url = format!("{}{separator}name={host}&type=A", endpoint.trim());

    let mut resp = agent
        .get(&url)
        .header("Accept", "application/dns-json")
        .call()
        .map_err(|e| format!("DoH JSON request to `{endpoint}` failed: {e}"))?;

    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Failed to read DoH JSON response from `{endpoint}`: {e}"))?;

    parse_doh_json(&body)
}

fn query_udp_dns(server: &str, host: &str) -> Result<(Vec<IpAddr>, u64), String> {
    let packet = encode_dns_query_a(host)?;
    let socket = UdpSocket::bind("0.0.0.0:0")
        .map_err(|e| format!("Failed to bind UDP socket for DNS query: {e}"))?;
    let timeout = Duration::from_secs(UDP_DNS_TIMEOUT_SECS);
    let _ = socket.set_read_timeout(Some(timeout));
    let _ = socket.set_write_timeout(Some(timeout));

    socket
        .send_to(&packet, server)
        .map_err(|e| format!("UDP DNS send to `{server}` failed: {e}"))?;

    let mut buf = [0u8; 1500];
    let (len, _) = socket
        .recv_from(&mut buf)
        .map_err(|e| format!("UDP DNS recv from `{server}` failed: {e}"))?;

    parse_dns_wire_response(&buf[..len])
}

/// Encodes a minimal RFC 1035 DNS A-record query packet (RD=1, QDCOUNT=1).
pub(crate) fn encode_dns_query_a(host: &str) -> Result<Vec<u8>, String> {
    let trimmed = host.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        return Err("Cannot encode DNS query for empty hostname".to_string());
    }

    let mut out = Vec::with_capacity(trimmed.len() + 20);
    // Transaction ID (0x1234), Flags (0x0100 = standard query, RD=1), QDCOUNT=1, AN/NS/AR=0
    out.extend_from_slice(&[
        0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]);

    for label in trimmed.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 {
            return Err(format!("Invalid DNS label `{label}` in `{host}`"));
        }
        out.push(bytes.len() as u8);
        out.extend_from_slice(bytes);
    }
    out.push(0x00); // root label
    out.extend_from_slice(&[0x00, 0x01]); // QTYPE = A (1)
    out.extend_from_slice(&[0x00, 0x01]); // QCLASS = IN (1)
    Ok(out)
}

/// Parses an RFC 1035 DNS wireformat response and extracts non-loopback A/AAAA records.
pub(crate) fn parse_dns_wire_response(bytes: &[u8]) -> Result<(Vec<IpAddr>, u64), String> {
    if bytes.len() < 12 {
        return Err("DNS wire response truncated (< 12 bytes)".to_string());
    }
    let flags = u16::from_be_bytes([bytes[2], bytes[3]]);
    let qr = (flags & 0x8000) != 0;
    let rcode = flags & 0x000F;
    if !qr {
        return Err("DNS wire payload is not a response".to_string());
    }
    if rcode != 0 {
        return Err(format!("DNS wire response returned RCODE {rcode}"));
    }

    let qdcount = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    let ancount = u16::from_be_bytes([bytes[6], bytes[7]]) as usize;

    let mut offset = 12usize;
    for _ in 0..qdcount {
        offset = skip_dns_name(bytes, offset)?;
        if offset + 4 > bytes.len() {
            return Err("DNS wire question truncated".to_string());
        }
        offset += 4; // QTYPE + QCLASS
    }

    let mut ips = Vec::new();
    let mut min_ttl = MAX_TTL_SECS;

    for _ in 0..ancount {
        if offset >= bytes.len() {
            break;
        }
        offset = skip_dns_name(bytes, offset)?;
        if offset + 10 > bytes.len() {
            return Err("DNS wire answer header truncated".to_string());
        }
        let rtype = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]);
        let ttl = u32::from_be_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as u64;
        let rdlength = u16::from_be_bytes([bytes[offset + 8], bytes[offset + 9]]) as usize;
        offset += 10;
        if offset + rdlength > bytes.len() {
            return Err("DNS wire answer RDATA truncated".to_string());
        }
        let rdata = &bytes[offset..offset + rdlength];
        offset += rdlength;

        let parsed_ip = match (rtype, rdlength) {
            (1, 4) => Some(IpAddr::V4(Ipv4Addr::new(
                rdata[0], rdata[1], rdata[2], rdata[3],
            ))),
            (28, 16) => {
                let arr: [u8; 16] = rdata.try_into().expect("16-byte AAAA slice");
                Some(IpAddr::V6(Ipv6Addr::from(arr)))
            }
            _ => None,
        };

        if let Some(ip) = parsed_ip
            && !ip.is_loopback()
        {
            ips.push(ip);
            if ttl > 0 {
                min_ttl = min_ttl.min(ttl);
            }
        }
    }

    ips.sort_by_key(|ip| if ip.is_ipv4() { 0 } else { 1 });

    if ips.is_empty() {
        return Err("DNS wire response contained no usable A/AAAA records".to_string());
    }

    Ok((ips, min_ttl.clamp(MIN_TTL_SECS, MAX_TTL_SECS)))
}

fn skip_dns_name(bytes: &[u8], mut offset: usize) -> Result<usize, String> {
    let mut jumped_steps = 0usize;
    while offset < bytes.len() {
        let len = bytes[offset];
        if len == 0 {
            return Ok(offset + 1);
        }
        if (len & 0xC0) == 0xC0 {
            if offset + 2 > bytes.len() {
                return Err("DNS wire name compression pointer truncated".to_string());
            }
            return Ok(offset + 2);
        }
        let label_len = len as usize;
        offset += 1 + label_len;
        jumped_steps += 1;
        if jumped_steps > 128 || offset > bytes.len() {
            return Err("Malformed DNS wire name".to_string());
        }
    }
    Err("Unterminated DNS wire name".to_string())
}

pub(crate) fn parse_doh_json(body: &str) -> Result<(Vec<IpAddr>, u64), String> {
    let parsed: DohJsonResponse =
        serde_json::from_str(body).map_err(|e| format!("Invalid DoH JSON payload: {e}"))?;
    if parsed.status != 0 {
        return Err(format!("DoH query returned DNS status {}", parsed.status));
    }

    let mut ips = Vec::new();
    let mut min_ttl = MAX_TTL_SECS;

    for ans in parsed.answer {
        // Type 1 = A (IPv4), Type 28 = AAAA (IPv6)
        if ans.record_type != 1 && ans.record_type != 28 {
            continue;
        }
        if let Ok(ip) = ans.data.trim().parse::<IpAddr>()
            && !ip.is_loopback()
        {
            ips.push(ip);
            if ans.ttl > 0 {
                min_ttl = min_ttl.min(ans.ttl);
            }
        }
    }

    if ips.is_empty() {
        return Err("DoH response contained no usable A/AAAA records".to_string());
    }

    Ok((ips, min_ttl.clamp(MIN_TTL_SECS, MAX_TTL_SECS)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_parses_rfc8484_dns_wire_response() {
        let query = encode_dns_query_a("store.steampowered.com").expect("encode query");
        assert!(query.len() > 20);
        // Header flags RD=1, QDCOUNT=1
        assert_eq!(query[2], 0x01);
        assert_eq!(query[5], 0x01);

        // Craft a DNS response mirroring the query + 2 answers (loopback filtered + real A record)
        let mut resp = query.clone();
        resp[2] = 0x81; // QR=1, RD=1
        resp[3] = 0x80; // RA=1, RCODE=0
        resp[6] = 0x00;
        resp[7] = 0x02; // ANCOUNT = 2

        // Answer 1: compressed pointer 0xC00C, TYPE=A, CLASS=IN, TTL=60, RDATA=127.0.0.1 (should be ignored)
        resp.extend_from_slice(&[
            0xC0, 0x0C, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3C, 0x00, 0x04, 127, 0, 0, 1,
        ]);
        // Answer 2: compressed pointer 0xC00C, TYPE=A, CLASS=IN, TTL=90, RDATA=23.1.17.37
        resp.extend_from_slice(&[
            0xC0, 0x0C, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x5A, 0x00, 0x04, 23, 1, 17, 37,
        ]);

        let (ips, ttl) = parse_dns_wire_response(&resp).expect("parse wire response");
        assert_eq!(ips, vec!["23.1.17.37".parse::<IpAddr>().unwrap()]);
        assert_eq!(ttl, 90);
    }
}
