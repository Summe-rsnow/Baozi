//! Pure-Rust X.509 v3 Root CA + dynamic per-SNI leaf certificate generator using `ring` + ASN.1 DER + `pem`.

mod ca;
mod der;
mod trust_store;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use ca::{CertificateAuthority, DynamicCertResolver, ensure_ca_files};
pub(crate) use trust_store::{install_ca_machine_direct, uninstall_ca_machine_direct};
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

/// Returns `%LOCALAPPDATA%\Baozi\certs` (or a fallback directory if unavailable).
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
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("baozi")
                .join("certs");
        }
    }
    std::env::temp_dir().join("Baozi").join("certs")
}
