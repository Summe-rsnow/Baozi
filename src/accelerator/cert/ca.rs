//! Root CA persistence (with owner-only private key ACLs) and LRU-bounded leaf cert cache.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{Duration, Utc};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use super::der::{
    build_san_entries, compute_ski, der_bit_string, der_boolean, der_octet_string, der_oid,
    der_sequence, der_tlv, encode_ec_p256_spki, encode_extension, encode_tbs_certificate,
    encode_x509_name, parse_cert_not_after, random_serial, sha1_thumbprint_hex,
    sign_x509_certificate,
};
use super::{
    ROOT_CA_CERT_FILENAME, ROOT_CA_COMMON_NAME, ROOT_CA_KEY_FILENAME, ROOT_CA_ORG, cert_dir,
};

pub(crate) const MAX_CACHED_LEAF_CERTS: usize = 512;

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
            restrict_private_key_permissions(&key_path);
            return Ok(loaded);
        }

        let generated = Self::generate_new()?;
        let cert_pem = pem::encode(&pem::Pem::new("CERTIFICATE", generated.ca_cert_der.clone()));
        let key_pem = pem::encode(&pem::Pem::new("PRIVATE KEY", generated.ca_pkcs8_der.clone()));

        fs::write(&cert_path, cert_pem)
            .map_err(|e| format!("Failed to write Root CA cert {}: {e}", cert_path.display()))?;
        write_private_key_file(&key_path, key_pem.as_bytes())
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
        let expires_at =
            parse_cert_not_after(&ca_cert_der).unwrap_or_else(|| "Unknown".to_string());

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
            encode_extension(&[2, 5, 29, 19], true, &der_sequence(&[der_boolean(true)])),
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

#[derive(Default)]
struct LeafCertCache {
    entries: HashMap<String, Arc<CertifiedKey>>,
    order: VecDeque<String>,
}

impl LeafCertCache {
    fn get_lru(&mut self, key: &str) -> Option<Arc<CertifiedKey>> {
        let cert = self.entries.get(key).cloned()?;
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key.to_string());
        }
        Some(cert)
    }

    fn insert_lru(&mut self, key: String, cert: Arc<CertifiedKey>, max_entries: usize) {
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), cert);
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
            self.order.push_back(key);
            return;
        }
        while self.entries.len() >= max_entries.max(1) {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.entries.insert(key.clone(), cert);
        self.order.push_back(key);
    }
}

/// Dynamic SNI certificate resolver backed by a bounded LRU cache of generated leaf `CertifiedKey`s.
pub struct DynamicCertResolver {
    ca: Arc<CertificateAuthority>,
    cache: Arc<Mutex<LeafCertCache>>,
    max_entries: usize,
}

impl fmt::Debug for DynamicCertResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamicCertResolver")
            .field("ca", &self.ca)
            .field("max_entries", &self.max_entries)
            .finish()
    }
}

impl DynamicCertResolver {
    pub fn new(ca: Arc<CertificateAuthority>) -> Self {
        Self::with_capacity(ca, MAX_CACHED_LEAF_CERTS)
    }

    pub(crate) fn with_capacity(ca: Arc<CertificateAuthority>, max_entries: usize) -> Self {
        Self {
            ca,
            cache: Arc::new(Mutex::new(LeafCertCache::default())),
            max_entries: max_entries.max(1),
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

        {
            let mut guard = self
                .cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(cert) = guard.get_lru(&key) {
                return Ok(cert);
            }
        }

        let generated = self.ca.generate_leaf(&key)?;

        let mut guard = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = guard.get_lru(&key) {
            return Ok(existing);
        }
        guard.insert_lru(key, Arc::clone(&generated), self.max_entries);

        Ok(generated)
    }

    pub fn cached_count(&self) -> usize {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries
            .len()
    }

    #[cfg(test)]
    pub(crate) fn contains_cached_host(&self, host: &str) -> bool {
        let key = host.trim().to_ascii_lowercase();
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries
            .contains_key(&key)
    }
}

impl ResolvesServerCert for DynamicCertResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let sni = client_hello.server_name().unwrap_or("localhost");
        self.resolve_for_host(sni).ok()
    }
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

fn write_private_key_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(bytes)?;
        f.flush()?;
    }
    #[cfg(not(unix))]
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        f.write_all(bytes)?;
        f.flush()?;
    }
    restrict_private_key_permissions(path);
    Ok(())
}

fn restrict_private_key_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let principal = crate::accelerator::elevate::current_user_sid_windows()
            .map(|sid| format!("*{sid}"))
            .or_else(|| {
                std::env::var("USERNAME")
                    .ok()
                    .filter(|u| !u.trim().is_empty())
            });
        let Some(principal) = principal else {
            return;
        };
        let grant_arg = format!("{principal}:(F)");
        let path_str = path.to_string_lossy().to_string();
        if let Ok(output) = std::process::Command::new("icacls")
            .args([&path_str, "/inheritance:r", "/grant:r", &grant_arg])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            && !output.status.success()
        {
            log::warn!(
                "icacls failed to restrict Root CA key permissions on {}: {}",
                path.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
    }
}
