//! Minimal, strict ASN.1 DER X.509 v3 encoder, SAN builder, and validity parser.

use std::net::IpAddr;

use chrono::{DateTime, Datelike, Timelike, Utc};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::EcdsaKeyPair;

pub(super) fn sha1_thumbprint_hex(der: &[u8]) -> String {
    let d = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, der);
    d.as_ref().iter().map(|b| format!("{b:02X}")).collect()
}

pub(super) fn compute_ski(pub_key_bytes: &[u8]) -> [u8; 20] {
    let hash = digest::digest(&digest::SHA256, pub_key_bytes);
    let mut ski = [0u8; 20];
    ski.copy_from_slice(&hash.as_ref()[..20]);
    ski
}

pub(super) fn random_serial(rng: &SystemRandom) -> Result<Vec<u8>, String> {
    let mut bytes = [0u8; 16];
    rng.fill(&mut bytes)
        .map_err(|_| "Failed to generate random certificate serial".to_string())?;
    // Ensure positive non-zero DER INTEGER without extra sign byte
    bytes[0] &= 0x7F;
    bytes[0] |= 0x01;
    Ok(bytes.to_vec())
}

pub(super) fn build_san_entries(host: &str) -> Vec<Vec<u8>> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        let octets: Vec<u8> = match ip {
            IpAddr::V4(v4) => v4.octets().to_vec(),
            IpAddr::V6(v6) => v6.octets().to_vec(),
        };
        return vec![der_tlv(0x87, &octets)];
    }

    // Emit the exact requested hostname only (never widen to parent wildcards like `*.co.uk`).
    vec![der_tlv(0x82, host.as_bytes())]
}

fn der_len(len: usize) -> Vec<u8> {
    if len < 128 {
        vec![len as u8]
    } else if len < 256 {
        vec![0x81, len as u8]
    } else if len < 65536 {
        vec![0x82, (len >> 8) as u8, len as u8]
    } else {
        vec![0x83, (len >> 16) as u8, (len >> 8) as u8, len as u8]
    }
}

pub(super) fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 4 + content.len());
    out.push(tag);
    out.extend_from_slice(&der_len(content.len()));
    out.extend_from_slice(content);
    out
}

pub(super) fn der_sequence(items: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = items.iter().map(Vec::len).sum();
    let mut content = Vec::with_capacity(total);
    for item in items {
        content.extend_from_slice(item);
    }
    der_tlv(0x30, &content)
}

fn der_set(items: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = items.iter().map(Vec::len).sum();
    let mut content = Vec::with_capacity(total);
    for item in items {
        content.extend_from_slice(item);
    }
    der_tlv(0x31, &content)
}

pub(super) fn der_boolean(val: bool) -> Vec<u8> {
    der_tlv(0x01, &[if val { 0xFF } else { 0x00 }])
}

fn der_integer_u8(val: u8) -> Vec<u8> {
    if val >= 0x80 {
        der_tlv(0x02, &[0x00, val])
    } else {
        der_tlv(0x02, &[val])
    }
}

fn der_integer_unsigned(bytes: &[u8]) -> Vec<u8> {
    let first_nonzero = bytes
        .iter()
        .position(|&b| b != 0)
        .unwrap_or(bytes.len().saturating_sub(1));
    let trimmed = if bytes.is_empty() {
        &[0u8][..]
    } else {
        &bytes[first_nonzero..]
    };
    if trimmed[0] >= 0x80 {
        let mut padded = Vec::with_capacity(trimmed.len() + 1);
        padded.push(0x00);
        padded.extend_from_slice(trimmed);
        der_tlv(0x02, &padded)
    } else {
        der_tlv(0x02, trimmed)
    }
}

pub(super) fn der_bit_string(unused_bits: u8, bytes: &[u8]) -> Vec<u8> {
    let mut content = Vec::with_capacity(1 + bytes.len());
    content.push(unused_bits);
    content.extend_from_slice(bytes);
    der_tlv(0x03, &content)
}

pub(super) fn der_octet_string(bytes: &[u8]) -> Vec<u8> {
    der_tlv(0x04, bytes)
}

fn der_utf8_string(s: &str) -> Vec<u8> {
    der_tlv(0x0C, s.as_bytes())
}

pub(super) fn der_oid(arcs: &[u32]) -> Vec<u8> {
    assert!(arcs.len() >= 2);
    let mut content = Vec::new();
    content.push((arcs[0] * 40 + arcs[1]) as u8);
    for &arc in &arcs[2..] {
        let mut buf = [0u8; 5];
        let mut n = 0;
        let mut v = arc;
        buf[0] = (v & 0x7F) as u8;
        v >>= 7;
        n += 1;
        while v > 0 {
            buf[n] = ((v & 0x7F) as u8) | 0x80;
            v >>= 7;
            n += 1;
        }
        for i in (0..n).rev() {
            content.push(buf[i]);
        }
    }
    der_tlv(0x06, &content)
}

fn der_time(dt: DateTime<Utc>) -> Vec<u8> {
    let year = dt.year();
    if (1950..=2049).contains(&year) {
        let s = format!(
            "{:02}{:02}{:02}{:02}{:02}{:02}Z",
            year % 100,
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second()
        );
        der_tlv(0x17, s.as_bytes())
    } else {
        let s = format!(
            "{:04}{:02}{:02}{:02}{:02}{:02}Z",
            year,
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second()
        );
        der_tlv(0x18, s.as_bytes())
    }
}

fn encode_ecdsa_sha256_alg_id() -> Vec<u8> {
    // RFC 5758: ecdsa-with-SHA256 MUST omit parameters
    der_sequence(&[der_oid(&[1, 2, 840, 10045, 4, 3, 2])])
}

pub(super) fn encode_ec_p256_spki(uncompressed_pub_key: &[u8]) -> Vec<u8> {
    let alg = der_sequence(&[
        der_oid(&[1, 2, 840, 10045, 2, 1]),    // id-ecPublicKey
        der_oid(&[1, 2, 840, 10045, 3, 1, 7]), // prime256v1 (secp256r1)
    ]);
    let pk = der_bit_string(0, uncompressed_pub_key);
    der_sequence(&[alg, pk])
}

pub(super) fn encode_x509_name(org: &str, common_name: &str) -> Vec<u8> {
    let o_rdn = der_set(&[der_sequence(&[
        der_oid(&[2, 5, 4, 10]),
        der_utf8_string(org),
    ])]);
    let cn_rdn = der_set(&[der_sequence(&[
        der_oid(&[2, 5, 4, 3]),
        der_utf8_string(common_name),
    ])]);
    der_sequence(&[o_rdn, cn_rdn])
}

pub(super) fn encode_extension(oid: &[u32], critical: bool, value_der: &[u8]) -> Vec<u8> {
    let mut parts = vec![der_oid(oid)];
    if critical {
        parts.push(der_boolean(true));
    }
    parts.push(der_octet_string(value_der));
    der_sequence(&parts)
}

pub(super) fn encode_tbs_certificate(
    serial: &[u8],
    issuer_der: &[u8],
    not_before: DateTime<Utc>,
    not_after: DateTime<Utc>,
    subject_der: &[u8],
    spki_der: &[u8],
    extensions: &[Vec<u8>],
) -> Vec<u8> {
    let version = der_tlv(0xA0, &der_integer_u8(2)); // X.509 v3
    let serial_der = der_integer_unsigned(serial);
    let sig_alg = encode_ecdsa_sha256_alg_id();
    let validity = der_sequence(&[der_time(not_before), der_time(not_after)]);
    let exts_seq = der_sequence(extensions);
    let exts_explicit = der_tlv(0xA3, &exts_seq);

    der_sequence(&[
        version,
        serial_der,
        sig_alg,
        issuer_der.to_vec(),
        validity,
        subject_der.to_vec(),
        spki_der.to_vec(),
        exts_explicit,
    ])
}

pub(super) fn sign_x509_certificate(
    tbs_der: &[u8],
    signer: &EcdsaKeyPair,
    rng: &SystemRandom,
) -> Result<Vec<u8>, String> {
    let sig = signer
        .sign(rng, tbs_der)
        .map_err(|_| "Failed to sign X.509 certificate with ECDSA P-256".to_string())?;
    let sig_alg = encode_ecdsa_sha256_alg_id();
    let sig_bits = der_bit_string(0, sig.as_ref());
    Ok(der_sequence(&[tbs_der.to_vec(), sig_alg, sig_bits]))
}

/// Extracts the raw `subjectPublicKey` bit-string bytes (excluding the `unused_bits` byte)
/// from a DER-encoded X.509 certificate so loaded keys can be verified against their cert.
pub(crate) fn parse_cert_spki_pub_key(der: &[u8]) -> Option<&[u8]> {
    let (tag, cert_body, _) = read_der_tlv(der)?;
    if tag != 0x30 {
        return None;
    }
    let (tbs_tag, mut tbs, _) = read_der_tlv(cert_body)?;
    if tbs_tag != 0x30 {
        return None;
    }
    if tbs.first().copied() == Some(0xA0) {
        let (_, _, rest) = read_der_tlv(tbs)?;
        tbs = rest;
    }
    // Skip serialNumber, signature, issuer, validity, subject
    for _ in 0..5 {
        let (_, _, rest) = read_der_tlv(tbs)?;
        tbs = rest;
    }
    let (spki_tag, spki, _) = read_der_tlv(tbs)?;
    if spki_tag != 0x30 {
        return None;
    }
    // Skip algorithmIdentifier
    let (_, _, rest_spki) = read_der_tlv(spki)?;
    let (bs_tag, bs_bytes, _) = read_der_tlv(rest_spki)?;
    if bs_tag != 0x03 || bs_bytes.first().copied() != Some(0) {
        return None;
    }
    Some(&bs_bytes[1..])
}

/// Reads the `notAfter` timestamp from a DER-encoded X.509 certificate and formats it as RFC 3339.
pub(crate) fn parse_cert_not_after(der: &[u8]) -> Option<String> {
    let (tag, cert_body, _) = read_der_tlv(der)?;
    if tag != 0x30 {
        return None;
    }
    let (tbs_tag, mut tbs, _) = read_der_tlv(cert_body)?;
    if tbs_tag != 0x30 {
        return None;
    }

    // Optional [0] version
    if tbs.first().copied() == Some(0xA0) {
        let (_, _, rest) = read_der_tlv(tbs)?;
        tbs = rest;
    }
    // serialNumber, signature, issuer
    for _ in 0..3 {
        let (_, _, rest) = read_der_tlv(tbs)?;
        tbs = rest;
    }
    // validity SEQUENCE
    let (val_tag, validity, _) = read_der_tlv(tbs)?;
    if val_tag != 0x30 {
        return None;
    }
    // Skip notBefore
    let (_, _, rest_val) = read_der_tlv(validity)?;
    // Read notAfter
    let (time_tag, time_bytes, _) = read_der_tlv(rest_val)?;
    let raw = std::str::from_utf8(time_bytes).ok()?;

    if time_tag == 0x17 && raw.len() == 13 && raw.ends_with('Z') {
        let yy: u32 = raw[0..2].parse().ok()?;
        let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
        return Some(format!(
            "{:04}-{}-{}T{}:{}:{}Z",
            year,
            &raw[2..4],
            &raw[4..6],
            &raw[6..8],
            &raw[8..10],
            &raw[10..12]
        ));
    }
    if time_tag == 0x18 && raw.len() == 15 && raw.ends_with('Z') {
        return Some(format!(
            "{}-{}-{}T{}:{}:{}Z",
            &raw[0..4],
            &raw[4..6],
            &raw[6..8],
            &raw[8..10],
            &raw[10..12],
            &raw[12..14]
        ));
    }
    None
}

fn read_der_tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let &tag = input.first()?;
    let &first_len = input.get(1)?;
    let (len, header_len) = if first_len < 0x80 {
        (first_len as usize, 2usize)
    } else {
        let num_bytes = (first_len & 0x7F) as usize;
        if num_bytes == 0 || num_bytes > 4 || input.len() < 2 + num_bytes {
            return None;
        }
        let mut l = 0usize;
        for &b in &input[2..2 + num_bytes] {
            l = (l << 8) | (b as usize);
        }
        (l, 2 + num_bytes)
    };
    let end = header_len.checked_add(len)?;
    if end > input.len() {
        return None;
    }
    Some((tag, &input[header_len..end], &input[end..]))
}
