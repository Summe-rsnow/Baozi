//! Pure-Rust X.509 v3 Root CA + dynamic per-SNI leaf certificate generator using `ring` + ASN.1 DER + `pem`.

mod ca;
mod der;
mod trust_store;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use ca::{CertificateAuthority, DynamicCertResolver, ensure_ca_files};
pub use trust_store::{
    inspect_ca_status, inspect_ca_status_in_dir, install_ca_windows, uninstall_ca_windows,
};

pub const ROOT_CA_COMMON_NAME: &str = "Baozi Local Steam Root CA";
pub const ROOT_CA_ORG: &str = "Baozi";
pub const ROOT_CA_CERT_FILENAME: &str = "baozi-root-ca.crt";
pub const ROOT_CA_KEY_FILENAME: &str = "baozi-root-ca.key";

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

/// Returns `%LOCALAPPDATA%\Baozi\certs` (or platform equivalent), failing closed if unavailable
/// instead of falling back to a shared temp directory.
pub fn cert_dir() -> Result<PathBuf, String> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
            && !local_app_data.trim().is_empty()
        {
            return Ok(PathBuf::from(local_app_data).join("Baozi").join("certs"));
        }
        Err(
            "LOCALAPPDATA is unavailable; refusing to store Root CA in a temp directory"
                .to_string(),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return Ok(PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("baozi")
                .join("certs"));
        }
        Err("HOME is unavailable; refusing to store Root CA in a temp directory".to_string())
    }
}
