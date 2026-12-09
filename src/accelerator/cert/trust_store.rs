//! Windows Root trust store inspection, installation, and removal via `certutil`.

use std::path::Path;

use super::ca::{CertificateAuthority, ensure_ca_files};
use super::{CertStatus, ROOT_CA_CERT_FILENAME, ROOT_CA_KEY_FILENAME, cert_dir};
use crate::accelerator::elevate;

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
        let user_ok =
            run_certutil(&["-user", "-addstore", "Root", &cert_path.to_string_lossy()]).is_ok();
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
