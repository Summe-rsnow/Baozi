//! Pure-Rust X.509 v3 Root CA + dynamic per-SNI leaf certificate generator using `ring` + ASN.1 DER + `pem`.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Datelike, Duration, Timelike, Utc};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest as Sha2Digest, Sha256};

use super::elevate;

pub const ROOT_CA_COMMON_NAME: &str = "Baozi Local Steam Root CA";
pub const ROOT_CA_ORG: &str = "Baozi";
pub const ROOT_CA_CERT_FILENAME: &str = "baozi-root-ca.crt";
pub const ROOT_CA_KEY_FILENAME: &str = "baozi-root-ca.key";

const MAX_CACHED_LEAF_CERTS: usize = 512;

/// Status of the local Baozi Root CA on disk and in the Windows Root trust store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CertStatus {
    Missing,
    GeneratedNotInstalled,
    Installed {
        thumbprint: String,
        expires_at: String,
    },
}

/// Loaded Root CA keypair and DER certificate capable of minting per-SNI leaf certificates.
pub struct CertificateAuthority {
    ca_cert_der: Vec<u8>,
    ca_pkcs8_der: Vec<u8>,
    ca_key_pair: EcdsaKeyPair,
    ca_ski: [u8; 20],
    expires_at: String,
    thumbprint: String,
    rng: SystemRandom,
}

impl fmt::Debug for CertificateAuthority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertificateAuthority")
            .field("thumbprint", &self.thumbprint)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl CertificateAuthority {
    /// Loads an existing Root CA from `dir`, or generates and persists a new 10-year ECDSA P-256 Root CA.
    pub fn load_or_generate(dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(dir)
            .map_err(|e| format!("Failed to create cert directory {}: {e}", dir.display()))?;

        let cert_path = dir.join(ROOT_CA_CERT_FILENAME);
        let key_path = dir.join(ROOT_CA_KEY_FILENAME);

        if cert_path.exists()
            && key_path.exists()
            && let Ok(loaded) = Self::load_from_paths(&cert_path, &key_path)
        {
            return Ok(loaded);
        }

        let generated = Self::generate_new()?;
        let cert_pem = pem::encode(&pem::Pem::new("CERTIFICATE", generated.ca_cert_der.clone()));
        let key_pem = pem::encode(&pem::Pem::new("PRIVATE KEY", generated.ca_pkcs8_der.clone()));

        fs::write(&cert_path, cert_pem)
            .map_err(|e| format!("Failed to write Root CA cert {}: {e}", cert_path.display()))?;
        fs::write(&key_path, key_pem)
            .map_err(|e| format!("Failed to write Root CA key {}: {e}", key_path.display()))?;

        Ok(generated)
    }

    /// Loads an existing Root CA from explicit PEM certificate & key paths.
    pub fn load_from_paths(cert_path: &Path, key_path: &Path) -> Result<Self, String> {
        let cert_raw = fs::read_to_string(cert_path)
            .map_err(|e| format!("Failed to read CA cert {}: {e}", cert_path.display()))?;
        let key_raw = fs::read_to_string(key_path)
            .map_err(|e| format!("Failed to read CA key {}: {e}", key_path.display()))?;

        let cert_pem = pem::parse(&cert_raw)
            .map_err(|e| format!("Failed to parse CA cert PEM: {e}"))?;
        let key_pem = pem::parse(&key_raw)
            .map_err(|e| format!("Failed to parse CA key PEM: {e}"))?;

        let ca_cert_der = cert_pem.into_contents();
        let ca_pkcs8_der = key_pem.into_contents();
        let rng = SystemRandom::new();
        let ca_key_pair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_ASN1_SIGNING,
            &ca_pkcs8_der,
            &rng,
        )
        .map_err(|e| format!("Invalid Root CA ECDSA P-256 PKCS#8 private key: {e}"))?;

        let ca_ski = compute_ski(ca_key_pair.public_key().as_ref());
        let thumbprint = sha1_thumbprint_hex(&ca_cert_der);
        let expires_at = parse_cert_not_after(&ca_cert_der)
            .unwrap_or_else(|| "Unknown".to_string());

        Ok(Self {
            ca_cert_der,
            ca_pkcs8_der,
            ca_key_pair,
            ca_ski,
            expires_at,
            thumbprint,
            rng,
        })
    }

    /// Generates an in-memory 10-year ECDSA P-256 Root CA certificate and keypair.
    pub fn generate_new() -> Result<Self, String> {
        let rng = SystemRandom::new();
        let pkcs8_doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .map_err(|e| format!("Failed to generate Root CA ECDSA P-256 keypair: {e}"))?;
        let ca_pkcs8_der = pkcs8_doc.as_ref().to_vec();
        let ca_key_pair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_ASN1_SIGNING,
            &ca_pkcs8_der,
            &rng,
        )
        .map_err(|e| format!("Failed to load generated Root CA keypair: {e}"))?;

        let pub_bytes = ca_key_pair.public_key().as_ref();
        let ca_ski = compute_ski(pub_bytes);

        let now = Utc::now();
        let not_before = now - Duration::days(1);
        let not_after = now + Duration::days(3650); // 10-year validity
        let serial = random_serial(&rng)?;

        let name_der = encode_x509_name(ROOT_CA_ORG, ROOT_CA_COMMON_NAME);
        let spki_der = encode_ec_p256_spki(pub_bytes);
        let extensions = vec![
            // BasicConstraints: CA = true (critical)
            encode_extension(
                &[2, 5, 29, 19],
                true,
                &der_sequence(&[der_boolean(true)]),
            ),
            // KeyUsage: keyCertSign (bit 5) | cRLSign (bit 6) => 0x06 with 1 unused bit (critical)
            encode_extension(&[2, 5, 29, 15], true, &der_bit_string(1, &[0x06])),
            // SubjectKeyIdentifier
            encode_extension(&[2, 5, 29, 14], false, &der_octet_string(&ca_ski)),
        ];

        let tbs_der = encode_tbs_certificate(
            &serial,
            &name_der,
            not_before,
            not_after,
            &name_der,
            &spki_der,
            &extensions,
        );
        let ca_cert_der = sign_x509_certificate(&tbs_der, &ca_key_pair, &rng)?;
        let thumbprint = sha1_thumbprint_hex(&ca_cert_der);
        let expires_at = not_after.format("%Y-%m-%dT%H:%M:%SZ").to_string();

        Ok(Self {
            ca_cert_der,
            ca_pkcs8_der,
            ca_key_pair,
            ca_ski,
            expires_at,
            thumbprint,
            rng,
        })
    }

    /// DER-encoded Root CA X.509 certificate bytes.
    pub fn ca_cert_der(&self) -> &[u8] {
        &self.ca_cert_der
    }

    /// Uppercase SHA-1 hex thumbprint matching Windows `certutil` format.
    pub fn thumbprint_sha1(&self) -> &str {
        &self.thumbprint
    }

    /// RFC 3339 UTC expiration timestamp of the Root CA.
    pub fn expires_at(&self) -> &str {
        &self.expires_at
    }

    /// Mints a 365-day ECDSA P-256 leaf `CertifiedKey` signed by this Root CA for `host`.
    pub fn generate_leaf(&self, host: &str) -> Result<Arc<CertifiedKey>, String> {
        let host = host.trim().to_ascii_lowercase();
        let effective_host = if host.is_empty() {
            "localhost".to_string()
        } else {
            host
        };

        let pkcs8_doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &self.rng)
            .map_err(|e| format!("Failed to generate leaf ECDSA keypair: {e}"))?;
        let leaf_pkcs8 = pkcs8_doc.as_ref().to_vec();
        let leaf_kp = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_ASN1_SIGNING,
            &leaf_pkcs8,
            &self.rng,
        )
        .map_err(|e| format!("Failed to parse generated leaf keypair: {e}"))?;

        let leaf_pub = leaf_kp.public_key().as_ref();
        let leaf_ski = compute_ski(leaf_pub);

        let now = Utc::now();
        let not_before = now - Duration::days(1);
        let not_after = now + Duration::days(365);
        let serial = random_serial(&self.rng)?;

        let issuer_der = encode_x509_name(ROOT_CA_ORG, ROOT_CA_COMMON_NAME);
        let subject_der = encode_x509_name(ROOT_CA_ORG, &effective_host);
        let spki_der = encode_ec_p256_spki(leaf_pub);

        let san_entries = build_san_entries(&effective_host);
        let eku_val = der_sequence(&[der_oid(&[1, 3, 6, 1, 5, 5, 7, 3, 1])]); // id-kp-serverAuth
        let aki_val = der_sequence(&[der_tlv(0x80, &self.ca_ski)]);

        let extensions = vec![
            // BasicConstraints: CA = false (critical)
            encode_extension(&[2, 5, 29, 19], true, &der_sequence(&[])),
            // KeyUsage: digitalSignature (bit 0 => 0x80, 7 unused bits)
            encode_extension(&[2, 5, 29, 15], true, &der_bit_string(7, &[0x80])),
            // ExtendedKeyUsage: serverAuth
            encode_extension(&[2, 5, 29, 37], false, &eku_val),
            // SubjectAlternativeName
            encode_extension(&[2, 5, 29, 17], false, &der_sequence(&san_entries)),
            // AuthorityKeyIdentifier
            encode_extension(&[2, 5, 29, 35], false, &aki_val),
            // SubjectKeyIdentifier
            encode_extension(&[2, 5, 29, 14], false, &der_octet_string(&leaf_ski)),
        ];

        let tbs_der = encode_tbs_certificate(
            &serial,
            &issuer_der,
            not_before,
            not_after,
            &subject_der,
            &spki_der,
            &extensions,
        );
        let leaf_cert_der = sign_x509_certificate(&tbs_der, &self.ca_key_pair, &self.rng)?;

        let signing_key = rustls::crypto::ring::default_provider()
            .key_provider
            .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_pkcs8)))
            .map_err(|e| format!("Failed to load leaf key into rustls: {e}"))?;

        let chain = vec![
            CertificateDer::from(leaf_cert_der),
            CertificateDer::from(self.ca_cert_der.clone()),
        ];

        Ok(Arc::new(CertifiedKey::new(chain, signing_key)))
    }
}

/// Dynamic SNI certificate resolver backed by an in-memory cache of generated leaf `CertifiedKey`s.
pub struct DynamicCertResolver {
    ca: Arc<CertificateAuthority>,
    cache: Arc<RwLock<HashMap<String, Arc<CertifiedKey>>>>,
}

impl fmt::Debug for DynamicCertResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamicCertResolver")
            .field("ca", &self.ca)
            .finish()
    }
}

impl DynamicCertResolver {
    pub fn new(ca: Arc<CertificateAuthority>) -> Self {
        Self {
            ca,
            cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Resolves (or generates and caches) a leaf `CertifiedKey` for `host`.
    pub fn resolve_for_host(&self, host: &str) -> Result<Arc<CertifiedKey>, String> {
        let key = {
            let trimmed = host.trim().to_ascii_lowercase();
            if trimmed.is_empty() {
                "localhost".to_string()
            } else {
                trimmed
            }
        };

        if let Ok(guard) = self.cache.read()
            && let Some(cert) = guard.get(&key)
        {
            return Ok(Arc::clone(cert));
        }

        let generated = self.ca.generate_leaf(&key)?;

        if let Ok(mut guard) = self.cache.write() {
            if guard.len() >= MAX_CACHED_LEAF_CERTS {
                guard.clear();
            }
            guard.insert(key, Arc::clone(&generated));
        }

        Ok(generated)
    }

    pub fn cached_count(&self) -> usize {
        self.cache.read().map(|g| g.len()).unwrap_or(0)
    }
}

impl ResolvesServerCert for DynamicCertResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let sni = client_hello.server_name().unwrap_or("localhost");
        self.resolve_for_host(sni).ok()
    }
}

/// Returns `%LOCALAPPDATA%\Baozi\certs` (or a fallback temp directory if unavailable).
pub fn cert_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
            && !local_app_data.trim().is_empty()
        {
            return PathBuf::from(local_app_data).join("Baozi").join("certs");
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home).join(".local").join("share").join("baozi").join("certs");
            }
        }
    }
    std::env::temp_dir().join("Baozi").join("certs")
}

/// Ensures the Baozi Root CA `.crt` and `.key` exist in `cert_dir()` and returns `(cert_path, key_path)`.
pub fn ensure_ca_files() -> Result<(PathBuf, PathBuf), String> {
    let dir = cert_dir();
    let _ca = CertificateAuthority::load_or_generate(&dir)?;
    Ok((
        dir.join(ROOT_CA_CERT_FILENAME),
        dir.join(ROOT_CA_KEY_FILENAME),
    ))
}

/// Inspects the Root CA files on disk and Windows trust store installation state.
pub fn inspect_ca_status() -> CertStatus {
    inspect_ca_status_in_dir(&cert_dir())
}

/// Testable helper that inspects CA file status inside a specific directory.
pub fn inspect_ca_status_in_dir(dir: &Path) -> CertStatus {
    let cert_path = dir.join(ROOT_CA_CERT_FILENAME);
    let key_path = dir.join(ROOT_CA_KEY_FILENAME);
    if !cert_path.exists() || !key_path.exists() {
        return CertStatus::Missing;
    }

    let Ok(ca) = CertificateAuthority::load_from_paths(&cert_path, &key_path) else {
        return CertStatus::Missing;
    };

    if is_cert_installed_windows(ca.thumbprint_sha1()) {
        CertStatus::Installed {
            thumbprint: ca.thumbprint_sha1().to_string(),
            expires_at: ca.expires_at().to_string(),
        }
    } else {
        CertStatus::GeneratedNotInstalled
    }
}

/// Ensures the Root CA exists and installs it into the Windows Root certificate store.
pub fn install_ca_windows() -> Result<CertStatus, String> {
    let (cert_path, key_path) = ensure_ca_files()?;
    let ca = CertificateAuthority::load_from_paths(&cert_path, &key_path)?;

    if is_cert_installed_windows(ca.thumbprint_sha1()) {
        return Ok(CertStatus::Installed {
            thumbprint: ca.thumbprint_sha1().to_string(),
            expires_at: ca.expires_at().to_string(),
        });
    }

    #[cfg(target_os = "windows")]
    {
        // Try CurrentUser\Root first (no UAC required, trusted by Steam CEF/Chrome/Edge/WinHTTP).
        let user_ok = run_certutil(&["-user", "-addstore", "Root", &cert_path.to_string_lossy()])
            .is_ok();
        if !user_ok {
            // Fall back to LocalMachine\Root via direct call or on-demand UAC elevation helper.
            let direct_ok =
                run_certutil(&["-addstore", "Root", &cert_path.to_string_lossy()]).is_ok();
            if !direct_ok {
                elevate::request_install_cert(&cert_path)?;
            }
        }

        if is_cert_installed_windows(ca.thumbprint_sha1()) {
            Ok(CertStatus::Installed {
                thumbprint: ca.thumbprint_sha1().to_string(),
                expires_at: ca.expires_at().to_string(),
            })
        } else {
            Err("Certificate installation did not complete or was cancelled by user".to_string())
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = elevate::request_install_cert;
        Ok(CertStatus::GeneratedNotInstalled)
    }
}

/// Removes the Baozi Root CA from Windows CurrentUser and LocalMachine Root trust stores.
pub fn uninstall_ca_windows() -> Result<(), String> {
    let dir = cert_dir();
    let cert_path = dir.join(ROOT_CA_CERT_FILENAME);
    let key_path = dir.join(ROOT_CA_KEY_FILENAME);
    if !cert_path.exists() || !key_path.exists() {
        return Ok(());
    }

    let ca = CertificateAuthority::load_from_paths(&cert_path, &key_path)?;
    let thumbprint = ca.thumbprint_sha1();

    #[cfg(target_os = "windows")]
    {
        if verify_certutil_store(&["-user", "-verifystore", "Root", thumbprint]) {
            let _ = run_certutil(&["-user", "-delstore", "Root", thumbprint]);
        }
        if verify_certutil_store(&["-verifystore", "Root", thumbprint])
            && run_certutil(&["-delstore", "Root", thumbprint]).is_err()
        {
            elevate::request_uninstall_cert(thumbprint)?;
        }
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (thumbprint, elevate::request_uninstall_cert);
        Ok(())
    }
}

/// Runs `certutil -addstore Root <cert_path>` directly (used by elevated UAC worker).
pub(crate) fn install_ca_machine_direct(cert_path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        run_certutil(&["-addstore", "Root", &cert_path.to_string_lossy()])
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = cert_path;
        Ok(())
    }
}

/// Runs `certutil -delstore Root <thumbprint>` directly (used by elevated UAC worker).
pub(crate) fn uninstall_ca_machine_direct(thumbprint: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        run_certutil(&["-delstore", "Root", thumbprint])
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = thumbprint;
        Ok(())
    }
}

fn is_cert_installed_windows(thumbprint: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        verify_certutil_store(&["-user", "-verifystore", "Root", thumbprint])
            || verify_certutil_store(&["-verifystore", "Root", thumbprint])
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = thumbprint;
        false
    }
}

#[cfg(target_os = "windows")]
fn verify_certutil_store(args: &[&str]) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    std::process::Command::new("certutil")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn run_certutil(args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let output = std::process::Command::new("certutil")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to launch certutil: {e}"))?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        Err(format!(
            "certutil failed (exit {:?}): {} {}",
            output.status.code(),
            stdout.trim(),
            stderr.trim()
        ))
    }
}

fn sha1_thumbprint_hex(der: &[u8]) -> String {
    let d = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, der);
    d.as_ref().iter().map(|b| format!("{b:02X}")).collect()
}

fn compute_ski(pub_key_bytes: &[u8]) -> [u8; 20] {
    let hash = Sha256::digest(pub_key_bytes);
    let mut ski = [0u8; 20];
    ski.copy_from_slice(&hash[..20]);
    ski
}

fn random_serial(rng: &SystemRandom) -> Result<Vec<u8>, String> {
    let mut bytes = [0u8; 16];
    rng.fill(&mut bytes)
        .map_err(|_| "Failed to generate random certificate serial".to_string())?;
    // Ensure positive non-zero DER INTEGER without extra sign byte
    bytes[0] &= 0x7F;
    bytes[0] |= 0x01;
    Ok(bytes.to_vec())
}

fn build_san_entries(host: &str) -> Vec<Vec<u8>> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        let octets: Vec<u8> = match ip {
            IpAddr::V4(v4) => v4.octets().to_vec(),
            IpAddr::V6(v6) => v6.octets().to_vec(),
        };
        return vec![der_tlv(0x87, &octets)];
    }

    let mut dns_names = vec![host.to_string()];

    // Add wildcard SAN `*.<parent>` when parent has at least 2 labels (e.g. `store.steampowered.com` -> `*.steampowered.com`)
    // or `*.<host>` for 2-label domains like `steamcommunity.com`.
    let labels: Vec<&str> = host.split('.').filter(|s| !s.is_empty()).collect();
    if labels.len() >= 3 {
        let parent = labels[1..].join(".");
        let wildcard = format!("*.{parent}");
        if !dns_names.contains(&wildcard) {
            dns_names.push(wildcard);
        }
    } else if labels.len() == 2 {
        let wildcard = format!("*.{host}");
        if !dns_names.contains(&wildcard) {
            dns_names.push(wildcard);
        }
    }

    dns_names
        .into_iter()
        .map(|name| der_tlv(0x82, name.as_bytes()))
        .collect()
}

// ---------------------------------------------------------------------------
// Minimal, strict ASN.1 DER X.509 v3 encoder & Validity parser
// ---------------------------------------------------------------------------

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

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 4 + content.len());
    out.push(tag);
    out.extend_from_slice(&der_len(content.len()));
    out.extend_from_slice(content);
    out
}

fn der_sequence(items: &[Vec<u8>]) -> Vec<u8> {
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

fn der_boolean(val: bool) -> Vec<u8> {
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
    let first_nonzero = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len().saturating_sub(1));
    let trimmed = if bytes.is_empty() { &[0u8][..] } else { &bytes[first_nonzero..] };
    if trimmed[0] >= 0x80 {
        let mut padded = Vec::with_capacity(trimmed.len() + 1);
        padded.push(0x00);
        padded.extend_from_slice(trimmed);
        der_tlv(0x02, &padded)
    } else {
        der_tlv(0x02, trimmed)
    }
}

fn der_bit_string(unused_bits: u8, bytes: &[u8]) -> Vec<u8> {
    let mut content = Vec::with_capacity(1 + bytes.len());
    content.push(unused_bits);
    content.extend_from_slice(bytes);
    der_tlv(0x03, &content)
}

fn der_octet_string(bytes: &[u8]) -> Vec<u8> {
    der_tlv(0x04, bytes)
}

fn der_utf8_string(s: &str) -> Vec<u8> {
    der_tlv(0x0C, s.as_bytes())
}

fn der_oid(arcs: &[u32]) -> Vec<u8> {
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

fn encode_ec_p256_spki(uncompressed_pub_key: &[u8]) -> Vec<u8> {
    let alg = der_sequence(&[
        der_oid(&[1, 2, 840, 10045, 2, 1]),       // id-ecPublicKey
        der_oid(&[1, 2, 840, 10045, 3, 1, 7]),    // prime256v1 (secp256r1)
    ]);
    let pk = der_bit_string(0, uncompressed_pub_key);
    der_sequence(&[alg, pk])
}

fn encode_x509_name(org: &str, common_name: &str) -> Vec<u8> {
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

fn encode_extension(oid: &[u32], critical: bool, value_der: &[u8]) -> Vec<u8> {
    let mut parts = vec![der_oid(oid)];
    if critical {
        parts.push(der_boolean(true));
    }
    parts.push(der_octet_string(value_der));
    der_sequence(&parts)
}

fn encode_tbs_certificate(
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

fn sign_x509_certificate(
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
