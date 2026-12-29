//! On-demand UAC elevation helper for privileged Hosts and Machine Root CA operations.
//!
//! IMPORTANT: Elevated operations execute via hidden system binaries (`powershell.exe` with an
//! inline `-EncodedCommand` script for byte-exact hosts replacement, and `certutil.exe` for
//! machine Root CA store updates) rather than re-launching `std::env::current_exe()`. Staged
//! hosts data is written inside a per-invocation owner/SYSTEM/Administrators DACL-locked
//! directory and verified by SHA-256 before replacement.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine;
#[cfg(any(target_os = "windows", test))]
use bento::ps_single_quote;
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};

use super::hosts;

pub(crate) fn request_write_hosts(domains: &[String]) -> Result<(), String> {
    let hosts_path = hosts::system_hosts_path();
    let original = hosts::read_hosts_file(&hosts_path)?;
    let updated = hosts::apply_hosts_block(&original, domains);
    elevated_replace_hosts_file("write-hosts", &hosts_path, &updated)
}

pub(crate) fn request_clear_hosts() -> Result<(), String> {
    let hosts_path = hosts::system_hosts_path();
    let original = hosts::read_hosts_file(&hosts_path)?;
    if !hosts::has_baozi_hosts_block(&original) {
        return Ok(());
    }
    let cleaned = hosts::remove_hosts_block(&original);
    elevated_replace_hosts_file("clear-hosts", &hosts_path, &cleaned)
}

pub(crate) fn request_install_cert(cert_path: &Path) -> Result<(), String> {
    elevated_run_certutil(
        "install-cert",
        &["-addstore", "Root", &cert_path.to_string_lossy()],
    )
}

pub(crate) fn request_uninstall_cert(thumbprint: &str) -> Result<(), String> {
    elevated_run_certutil("uninstall-cert", &["-delstore", "Root", thumbprint])
}

pub(crate) fn request_restore_hosts_permissions() -> Result<(), String> {
    let hosts_path = hosts::system_hosts_path();
    elevated_run_icacls(
        "restore-hosts-acl",
        &[&hosts_path.to_string_lossy(), "/reset"],
    )
}

#[cfg(target_os = "windows")]
struct StagingDirGuard(PathBuf);

#[cfg(target_os = "windows")]
impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(target_os = "windows")]
fn elevated_replace_hosts_file(
    action: &str,
    hosts_path: &Path,
    content: &str,
) -> Result<(), String> {
    let staging_dir = create_exclusive_staging_dir(action)?;
    let (staged_hosts, expected_sha256) =
        write_staged_hosts_file(&staging_dir.0, content.as_bytes())
            .map_err(|e| format!("Failed to stage updated hosts content: {e}"))?;

    // Execute hosts replacement inline via `-EncodedCommand` (no executable `.ps1` in `%TEMP%`)
    // and verify the staged bytes' SHA-256 inside the elevated process before copying.
    let script_body =
        build_hosts_copy_script(&staged_hosts, hosts_path, Some(&expected_sha256), None);
    let ps_cmd = build_elevated_inline_powershell_command(&script_body);
    run_hidden_powershell_uac(action, &ps_cmd)
}

#[cfg(not(target_os = "windows"))]
fn elevated_replace_hosts_file(
    action: &str,
    _hosts_path: &Path,
    _content: &str,
) -> Result<(), String> {
    Err(format!(
        "Elevated `{action}` requires administrator/root privileges on this platform"
    ))
}

#[cfg(target_os = "windows")]
fn elevated_run_certutil(action: &str, certutil_args: &[&str]) -> Result<(), String> {
    let ps_cmd = build_elevated_certutil_command(certutil_args);
    run_hidden_powershell_uac(action, &ps_cmd)
}

#[cfg(not(target_os = "windows"))]
fn elevated_run_certutil(action: &str, _certutil_args: &[&str]) -> Result<(), String> {
    Err(format!(
        "Elevated `{action}` requires administrator/root privileges on this platform"
    ))
}

#[cfg(target_os = "windows")]
fn elevated_run_icacls(action: &str, icacls_args: &[&str]) -> Result<(), String> {
    let ps_cmd = build_elevated_icacls_command(icacls_args);
    run_hidden_powershell_uac(action, &ps_cmd)
}

#[cfg(not(target_os = "windows"))]
fn elevated_run_icacls(action: &str, _icacls_args: &[&str]) -> Result<(), String> {
    Err(format!(
        "Elevated `{action}` requires administrator/root privileges on this platform"
    ))
}

pub(crate) fn system_root_dir() -> PathBuf {
    if let Ok(raw) = std::env::var("SystemRoot") {
        let p = PathBuf::from(raw.trim());
        if p.is_absolute() && p.is_dir() {
            return p;
        }
    }
    PathBuf::from(r"C:\Windows")
}

pub(crate) fn system32_binary(relative_path: &str) -> PathBuf {
    system_root_dir().join("System32").join(relative_path)
}

#[cfg(any(target_os = "windows", test))]
fn powershell_exe_path() -> PathBuf {
    system32_binary(r"WindowsPowerShell\v1.0\powershell.exe")
}

#[cfg(any(target_os = "windows", test))]
fn certutil_exe_path() -> PathBuf {
    system32_binary("certutil.exe")
}

pub(crate) fn icacls_exe_path() -> PathBuf {
    system32_binary("icacls.exe")
}

#[cfg(target_os = "windows")]
fn whoami_exe_path() -> PathBuf {
    system32_binary("whoami.exe")
}

#[cfg(target_os = "windows")]
pub(crate) fn current_user_sid_windows() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let output = std::process::Command::new(whoami_exe_path())
        .args(["/user", "/fo", "csv", "/nh"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_whoami_user_sid(&stdout)
}

/// Restricts `path` permissions to the current user, `SYSTEM`, and `Administrators`
/// (removing inherited ACEs). Fails closed when the current user SID or `icacls.exe` fails.
pub(crate) fn restrict_path_owner_system_admins_only(
    path: &Path,
    is_dir: bool,
) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if is_dir { 0o700 } else { 0o600 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|e| format!("Failed to restrict permissions on {}: {e}", path.display()))
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let sid = current_user_sid_windows()
            .ok_or_else(|| "Failed to resolve current Windows user SID for ACL".to_string())?;
        let inherit = if is_dir { "(OI)(CI)" } else { "" };
        let grant_user = format!("*{sid}:{inherit}(F)");
        let grant_system = format!("*S-1-5-18:{inherit}(F)");
        let grant_admins = format!("*S-1-5-32-544:{inherit}(F)");
        let path_str = path.to_string_lossy().to_string();

        let output = std::process::Command::new(icacls_exe_path())
            .args([
                &path_str,
                "/inheritance:r",
                "/grant:r",
                &grant_user,
                "/grant:r",
                &grant_system,
                "/grant:r",
                &grant_admins,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to invoke System32 icacls.exe: {e}"))?;

        if !output.status.success() {
            return Err(format!(
                "icacls failed to restrict ACL on {}: {}",
                path.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(())
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = (path, is_dir);
        Ok(())
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn parse_whoami_user_sid(csv_output: &str) -> Option<String> {
    for line in csv_output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let sid_field = trimmed.rsplit(',').next()?.trim().trim_matches('"');
        if sid_field.starts_with("S-1-")
            && sid_field.len() >= 8
            && sid_field
                .chars()
                .all(|c| c.is_ascii_digit() || c == '-' || c == 'S')
        {
            return Some(sid_field.to_string());
        }
    }
    None
}

#[cfg(target_os = "windows")]
const ELEVATED_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

#[cfg(target_os = "windows")]
fn run_hidden_powershell_uac(action: &str, ps_cmd: &str) -> Result<(), String> {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const MAX_CAPTURED_STDERR: usize = 64 * 1024;

    let ps_exe = powershell_exe_path();
    if !ps_exe.is_file() {
        return Err(format!(
            "PowerShell executable not found at {}",
            ps_exe.display()
        ));
    }

    let mut child = std::process::Command::new(ps_exe)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            ps_cmd,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Failed to launch PowerShell UAC prompt: {e}"))?;

    // Drain stderr concurrently before polling `try_wait()` so >4 KiB output cannot deadlock the child.
    let stderr_handle = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut captured = Vec::new();
            let mut chunk = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                if captured.len() < MAX_CAPTURED_STDERR {
                    let take = n.min(MAX_CAPTURED_STDERR - captured.len());
                    captured.extend_from_slice(&chunk[..take]);
                }
            }
            String::from_utf8_lossy(&captured).into_owned()
        })
    });

    let deadline = std::time::Instant::now() + ELEVATED_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(handle) = stderr_handle {
                        let _ = handle.join();
                    }
                    return Err(format!(
                        "Elevated `{action}` timed out after {}s",
                        ELEVATED_TIMEOUT.as_secs()
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = stderr_handle {
                    let _ = handle.join();
                }
                return Err(format!("Failed waiting for elevated `{action}`: {e}"));
            }
        }
    };

    let stderr_buf = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();

    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "Elevated `{action}` cancelled or failed (exit {:?}): {}",
            status.code(),
            stderr_buf.trim()
        ))
    }
}

#[cfg(any(target_os = "windows", test))]
fn quote_windows_arg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in raw.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

#[cfg(any(target_os = "windows", test))]
fn encode_ps_utf16le_base64(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(any(target_os = "windows", test))]
fn sha256_upper_hex(bytes: &[u8]) -> String {
    let d = digest::digest(&digest::SHA256, bytes);
    d.as_ref().iter().map(|b| format!("{b:02X}")).collect()
}

/// Builds a tiny, self-contained PowerShell script that verifies the staged hosts file's SHA-256
/// digest (when supplied), copies it to a sibling temporary file, and atomically replaces the
/// system hosts file (keeping a `.baozi.bak` backup when replacing an existing file).
#[cfg(any(target_os = "windows", test))]
pub(crate) fn build_hosts_copy_script(
    staged_hosts: &Path,
    hosts_path: &Path,
    expected_sha256: Option<&str>,
    grant_user_sid: Option<&str>,
) -> String {
    let src = ps_single_quote(&staged_hosts.to_string_lossy());
    let dst = ps_single_quote(&hosts_path.to_string_lossy());
    let mut script = String::from("$ErrorActionPreference = 'Stop'\r\n");
    if let Some(hash) = expected_sha256 {
        let hash_escaped = ps_single_quote(&hash.to_ascii_uppercase());
        script.push_str(&format!(
            "$hasher = [System.Security.Cryptography.SHA256]::Create()\r\n\
             try {{\r\n\
               $actual = [System.BitConverter]::ToString($hasher.ComputeHash([System.IO.File]::ReadAllBytes({src}))).Replace('-', '')\r\n\
             }} finally {{\r\n\
               $hasher.Dispose()\r\n\
             }}\r\n\
             if ($actual -cne {hash_escaped}) {{ throw 'Staged hosts SHA-256 mismatch' }}\r\n"
        ));
    }
    script.push_str(&format!(
        "$dst = {dst}\r\n\
         $dir = [System.IO.Path]::GetDirectoryName($dst)\r\n\
         $tmp = [System.IO.Path]::Combine($dir, 'hosts.baozi.tmp')\r\n\
         $bak = [System.IO.Path]::Combine($dir, 'hosts.baozi.bak')\r\n\
         try {{\r\n\
           [System.IO.File]::Copy({src}, $tmp, $true)\r\n\
           if (Test-Path -LiteralPath $dst) {{\r\n\
             try {{ [System.IO.File]::SetAttributes($dst, [System.IO.FileAttributes]::Normal) }} catch {{}}\r\n\
             if (Test-Path -LiteralPath $bak) {{\r\n\
               try {{ [System.IO.File]::SetAttributes($bak, [System.IO.FileAttributes]::Normal) }} catch {{}}\r\n\
             }}\r\n\
             [System.IO.File]::Replace($tmp, $dst, $bak, $true)\r\n\
           }} else {{\r\n\
             [System.IO.File]::Move($tmp, $dst)\r\n\
           }}\r\n\
         }} finally {{\r\n\
           if (Test-Path -LiteralPath $tmp) {{ Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue }}\r\n\
         }}\r\n"
    ));
    if let Some(sid) = grant_user_sid {
        let grant_arg = ps_single_quote(&format!("*{sid}:(M)"));
        let icacls = ps_single_quote(&icacls_exe_path().to_string_lossy());
        script.push_str(&format!(
            "try {{ & {icacls} $dst /grant {grant_arg} | Out-Null }} catch {{}}\r\n"
        ));
    }
    script
}

/// Builds the `Start-Process powershell.exe -Verb RunAs` launcher executing `script_body`
/// inline via `-EncodedCommand` so no executable `.ps1` file is staged on disk.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn build_elevated_inline_powershell_command(script_body: &str) -> String {
    let encoded = encode_ps_utf16le_base64(script_body);
    let win_args = [
        quote_windows_arg("-NoProfile"),
        quote_windows_arg("-NonInteractive"),
        quote_windows_arg("-WindowStyle"),
        quote_windows_arg("Hidden"),
        quote_windows_arg("-EncodedCommand"),
        quote_windows_arg(&encoded),
    ];
    let arg_str = ps_single_quote(&win_args.join(" "));
    let ps_exe = ps_single_quote(&powershell_exe_path().to_string_lossy());
    format!(
        "$p = Start-Process -FilePath {ps_exe} -ArgumentList {arg_str} -WindowStyle Hidden -Verb RunAs -Wait -PassThru; exit $p.ExitCode"
    )
}

/// Builds the `Start-Process certutil.exe -Verb RunAs` launcher for machine Root CA operations.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn build_elevated_certutil_command(certutil_args: &[&str]) -> String {
    let win_args: Vec<String> = certutil_args.iter().map(|a| quote_windows_arg(a)).collect();
    let arg_str = ps_single_quote(&win_args.join(" "));
    let certutil_exe = ps_single_quote(&certutil_exe_path().to_string_lossy());
    format!(
        "$p = Start-Process -FilePath {certutil_exe} -ArgumentList {arg_str} -WindowStyle Hidden -Verb RunAs -Wait -PassThru; exit $p.ExitCode"
    )
}

/// Builds the `Start-Process icacls.exe -Verb RunAs` launcher for resetting hosts file permissions.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn build_elevated_icacls_command(icacls_args: &[&str]) -> String {
    let win_args: Vec<String> = icacls_args.iter().map(|a| quote_windows_arg(a)).collect();
    let arg_str = ps_single_quote(&win_args.join(" "));
    let icacls_exe = ps_single_quote(&icacls_exe_path().to_string_lossy());
    format!(
        "$p = Start-Process -FilePath {icacls_exe} -ArgumentList {arg_str} -WindowStyle Hidden -Verb RunAs -Wait -PassThru; exit $p.ExitCode"
    )
}

#[cfg(target_os = "windows")]
fn create_exclusive_staging_dir(action: &str) -> Result<StagingDirGuard, String> {
    let local_app_data = std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| {
            "LOCALAPPDATA is unavailable; refusing to stage hosts in shared temp".to_string()
        })?;
    let base_dir = PathBuf::from(local_app_data).join("Baozi").join("uac");
    fs::create_dir_all(&base_dir).map_err(|e| {
        format!(
            "Failed to create UAC staging root {}: {e}",
            base_dir.display()
        )
    })?;

    let rng = SystemRandom::new();
    let pid = std::process::id();
    for _ in 0..8 {
        let mut rand_bytes = [0u8; 16];
        rng.fill(&mut rand_bytes)
            .map_err(|_| "Failed to generate random staging directory suffix".to_string())?;
        let token: String = rand_bytes.iter().map(|b| format!("{b:02x}")).collect();
        let dir = base_dir.join(format!("baozi-uac-{action}-{pid}-{token}"));
        match fs::create_dir(&dir) {
            Ok(()) => {
                if let Err(err) = restrict_path_owner_system_admins_only(&dir, true) {
                    let _ = fs::remove_dir_all(&dir);
                    return Err(err);
                }
                return Ok(StagingDirGuard(dir));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "Failed to create exclusive staging dir {}: {err}",
                    dir.display()
                ));
            }
        }
    }
    Err("Exhausted attempts creating unique UAC staging directory".to_string())
}

#[cfg(any(target_os = "windows", test))]
fn write_staged_hosts_file(dir: &Path, content: &[u8]) -> Result<(PathBuf, String), String> {
    let path = dir.join("hosts.staged");
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file = opts
        .open(&path)
        .map_err(|e| format!("Failed to create staged hosts file {}: {e}", path.display()))?;
    if let Err(err) = file.write_all(content).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(format!(
            "Failed to write staged hosts file {}: {err}",
            path.display()
        ));
    }
    Ok((path, sha256_upper_hex(content)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevated_commands_use_system_tools_inline_encoded_command_and_harden_quotes() {
        let staged = Path::new(r"C:\Users\John O'Brien\AppData\Local\Baozi\uac\hosts.staged");
        let hosts = Path::new(r"C:\Windows\System32\drivers\etc\hosts");

        let sid = parse_whoami_user_sid("\"DESKTOP-PC\\Alice\",\"S-1-5-21-12345-67890-1001\"\r\n");
        assert_eq!(sid.as_deref(), Some("S-1-5-21-12345-67890-1001"));
        assert_eq!(parse_whoami_user_sid("invalid"), None);

        // PowerShell 5.1 curly single-quote delimiters must not appear literally in output.
        let curly = ps_single_quote("a'b\u{2018}c\u{2019}d\u{201A}e\u{201B}f");
        assert_eq!(
            curly,
            "$('a''b' + [string][char]0x2018 + 'c' + [string][char]0x2019 + 'd' + [string][char]0x201a + 'e' + [string][char]0x201b + 'f')"
        );
        let digest_hex = sha256_upper_hex(b"hello");
        let curly_script = build_hosts_copy_script(
            Path::new("C:\\Users\\A\u{2019}B\\hosts.staged"),
            hosts,
            Some(&digest_hex),
            None,
        );
        assert!(curly_script.contains(&digest_hex));
        assert!(!curly_script.contains('\u{2019}'));
        assert!(curly_script.contains("[string][char]0x2019"));

        let ps_body = build_hosts_copy_script(staged, hosts, Some(&digest_hex), None);
        assert!(
            ps_body.contains("John O''Brien"),
            "must escape apostrophes: {ps_body}"
        );
        assert!(ps_body.contains(&digest_hex));
        assert!(ps_body.contains("-cne"));
        assert!(ps_body.contains("[System.IO.File]::Replace($tmp, $dst, $bak, $true)"));
        assert!(ps_body.contains("SetAttributes($bak, [System.IO.FileAttributes]::Normal)"));
        assert!(ps_body.contains("hosts.baozi.tmp"));
        assert!(ps_body.contains("hosts.baozi.bak"));
        assert!(
            !ps_body.contains("/grant"),
            "must not grant permanent hosts Modify ACL by default: {ps_body}"
        );

        let launch_cmd = build_elevated_inline_powershell_command(&ps_body);
        assert!(
            launch_cmd.contains(r"WindowsPowerShell\v1.0\powershell.exe'"),
            "must launch absolute powershell.exe path instead of current_exe: {launch_cmd}"
        );
        assert!(launch_cmd.contains("-WindowStyle Hidden"));
        assert!(launch_cmd.contains("-EncodedCommand"));
        assert!(!launch_cmd.contains("\"-File\""));

        let encoded = encode_ps_utf16le_base64(&ps_body);
        let decoded_bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        let decoded_u16: Vec<u16> = decoded_bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(String::from_utf16(&decoded_u16).unwrap(), ps_body);

        let cert_cmd = build_elevated_certutil_command(&[
            "-addstore",
            "Root",
            r"C:\Users\John O'Brien\AppData\Local\Baozi\certs\baozi-root-ca.crt",
        ]);
        assert!(cert_cmd.contains(r"System32\certutil.exe'"));
        assert!(cert_cmd.contains("-WindowStyle Hidden"));
        assert!(cert_cmd.contains("John O''Brien"));

        let reset_cmd =
            build_elevated_icacls_command(&[r"C:\Windows\System32\drivers\etc\hosts", "/reset"]);
        assert!(reset_cmd.contains(r"System32\icacls.exe'"));
        assert!(reset_cmd.contains("/reset"));
    }
}
