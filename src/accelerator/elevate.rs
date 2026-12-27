//! On-demand UAC elevation helper for privileged Hosts and Machine Root CA operations.
//!
//! IMPORTANT: Elevated operations execute via hidden system binaries (`powershell.exe` for
//! byte-exact hosts replacement and `certutil.exe` for machine Root CA store updates) rather
//! than re-launching `std::env::current_exe()`. This ensures `nsh run` and packaged NSH runners
//! never spawn a duplicate Baozi GUI window when UAC elevation is triggered.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use super::{cert, hosts};

const ELEVATED_FLAG: &str = "--baozi-elevated";

#[derive(Debug, Serialize, Deserialize)]
struct WriteHostsPayload {
    domains: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct InstallCertPayload {
    cert_path: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct UninstallCertPayload {
    thumbprint: String,
}

/// Intercepts legacy `--baozi-elevated` helper CLI invocations in `src/main.rs` if invoked
/// directly: `--baozi-elevated write-hosts|clear-hosts|install-cert|uninstall-cert <payload_path>`.
pub fn run_elevated_helper(args: &[String]) -> Option<i32> {
    let flag_pos = args.iter().position(|a| a == ELEVATED_FLAG)?;
    let action = args.get(flag_pos + 1).map(String::as_str).unwrap_or("");
    let payload_path = args.get(flag_pos + 2).map(PathBuf::from);

    let result = match action {
        "write-hosts" => (|| {
            let path = payload_path
                .as_ref()
                .ok_or_else(|| "Missing payload path for write-hosts".to_string())?;
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("Failed to read write-hosts payload: {e}"))?;
            let payload: WriteHostsPayload = serde_json::from_str(&raw)
                .map_err(|e| format!("Invalid write-hosts payload JSON: {e}"))?;
            hosts::write_system_hosts_direct(&payload.domains)
        })(),
        "clear-hosts" => hosts::clear_system_hosts_direct(),
        "install-cert" => (|| {
            let path = payload_path
                .as_ref()
                .ok_or_else(|| "Missing payload path for install-cert".to_string())?;
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("Failed to read install-cert payload: {e}"))?;
            let payload: InstallCertPayload = serde_json::from_str(&raw)
                .map_err(|e| format!("Invalid install-cert payload JSON: {e}"))?;
            cert::install_ca_machine_direct(Path::new(&payload.cert_path))
        })(),
        "uninstall-cert" => (|| {
            let path = payload_path
                .as_ref()
                .ok_or_else(|| "Missing payload path for uninstall-cert".to_string())?;
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("Failed to read uninstall-cert payload: {e}"))?;
            let payload: UninstallCertPayload = serde_json::from_str(&raw)
                .map_err(|e| format!("Invalid uninstall-cert payload JSON: {e}"))?;
            cert::uninstall_ca_machine_direct(&payload.thumbprint)
        })(),
        other => Err(format!("Unknown elevated helper action: {other}")),
    };

    if let Some(ref p) = payload_path {
        let _ = fs::remove_file(p);
    }

    match result {
        Ok(()) => Some(0),
        Err(err) => {
            log::error!("Elevated helper action `{action}` failed: {err}");
            Some(1)
        }
    }
}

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
fn elevated_replace_hosts_file(
    action: &str,
    hosts_path: &Path,
    content: &str,
) -> Result<(), String> {
    let staged_hosts = create_exclusive_temp_file(action, "hosts", content.as_bytes())
        .map_err(|e| format!("Failed to stage updated hosts content: {e}"))?;

    // Do not grant permanent Modify ACL on system hosts to non-elevated users.
    let script_body = build_hosts_copy_script(&staged_hosts, hosts_path, None);
    let helper_script = match create_exclusive_temp_file(action, "ps1", script_body.as_bytes()) {
        Ok(p) => p,
        Err(e) => {
            let _ = fs::remove_file(&staged_hosts);
            return Err(format!("Failed to write elevated hosts helper script: {e}"));
        }
    };

    let ps_cmd = build_elevated_powershell_script_command(&helper_script);
    let result = run_hidden_powershell_uac(action, &ps_cmd);

    let _ = fs::remove_file(&helper_script);
    let _ = fs::remove_file(&staged_hosts);
    result
}

#[cfg(not(target_os = "windows"))]
fn elevated_replace_hosts_file(
    action: &str,
    _hosts_path: &Path,
    _content: &str,
) -> Result<(), String> {
    let _ = create_exclusive_temp_file;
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

#[cfg(any(target_os = "windows", test))]
fn system32_binary(relative_path: &str) -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    PathBuf::from(root).join("System32").join(relative_path)
}

#[cfg(any(target_os = "windows", test))]
fn powershell_exe_path() -> PathBuf {
    system32_binary(r"WindowsPowerShell\v1.0\powershell.exe")
}

#[cfg(any(target_os = "windows", test))]
fn certutil_exe_path() -> PathBuf {
    system32_binary("certutil.exe")
}

#[cfg(any(target_os = "windows", test))]
fn icacls_exe_path() -> PathBuf {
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

    let mut child = std::process::Command::new(powershell_exe_path())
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
fn ps_single_quote(raw: &str) -> String {
    raw.replace('\'', "''")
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

/// Builds a tiny, self-contained PowerShell script that stages the updated hosts bytes
/// in a sibling temporary file and atomically replaces the system hosts file (keeping a
/// `.baozi.bak` backup when replacing an existing file), and optionally grants Modify (`M`)
/// permission to the calling Windows user SID.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn build_hosts_copy_script(
    staged_hosts: &Path,
    hosts_path: &Path,
    grant_user_sid: Option<&str>,
) -> String {
    let src = ps_single_quote(&staged_hosts.to_string_lossy());
    let dst = ps_single_quote(&hosts_path.to_string_lossy());
    let mut script = format!(
        "$ErrorActionPreference = 'Stop'\r\n\
         $dst = '{dst}'\r\n\
         $dir = [System.IO.Path]::GetDirectoryName($dst)\r\n\
         $tmp = [System.IO.Path]::Combine($dir, 'hosts.baozi.tmp')\r\n\
         $bak = [System.IO.Path]::Combine($dir, 'hosts.baozi.bak')\r\n\
         try {{\r\n\
           [System.IO.File]::Copy('{src}', $tmp, $true)\r\n\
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
    );
    if let Some(sid) = grant_user_sid {
        let sid_escaped = ps_single_quote(sid);
        let icacls = ps_single_quote(&icacls_exe_path().to_string_lossy());
        script.push_str(&format!(
            "try {{ & '{icacls}' '{dst}' /grant '*{sid_escaped}:(M)' | Out-Null }} catch {{}}\r\n"
        ));
    }
    script
}

/// Builds the `Start-Process powershell.exe -Verb RunAs` launcher for a temporary `.ps1` script.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn build_elevated_powershell_script_command(script_path: &Path) -> String {
    let win_args = [
        quote_windows_arg("-NoProfile"),
        quote_windows_arg("-NonInteractive"),
        quote_windows_arg("-WindowStyle"),
        quote_windows_arg("Hidden"),
        quote_windows_arg("-ExecutionPolicy"),
        quote_windows_arg("Bypass"),
        quote_windows_arg("-File"),
        quote_windows_arg(&script_path.to_string_lossy()),
    ];
    let arg_str = ps_single_quote(&win_args.join(" "));
    let ps_exe = ps_single_quote(&powershell_exe_path().to_string_lossy());
    format!(
        "$p = Start-Process -FilePath '{ps_exe}' -ArgumentList '{arg_str}' -WindowStyle Hidden -Verb RunAs -Wait -PassThru; exit $p.ExitCode"
    )
}

/// Builds the `Start-Process certutil.exe -Verb RunAs` launcher for machine Root CA operations.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn build_elevated_certutil_command(certutil_args: &[&str]) -> String {
    let win_args: Vec<String> = certutil_args.iter().map(|a| quote_windows_arg(a)).collect();
    let arg_str = ps_single_quote(&win_args.join(" "));
    let certutil_exe = ps_single_quote(&certutil_exe_path().to_string_lossy());
    format!(
        "$p = Start-Process -FilePath '{certutil_exe}' -ArgumentList '{arg_str}' -WindowStyle Hidden -Verb RunAs -Wait -PassThru; exit $p.ExitCode"
    )
}

/// Builds the `Start-Process icacls.exe -Verb RunAs` launcher for resetting hosts file permissions.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn build_elevated_icacls_command(icacls_args: &[&str]) -> String {
    let win_args: Vec<String> = icacls_args.iter().map(|a| quote_windows_arg(a)).collect();
    let arg_str = ps_single_quote(&win_args.join(" "));
    let icacls_exe = ps_single_quote(&icacls_exe_path().to_string_lossy());
    format!(
        "$p = Start-Process -FilePath '{icacls_exe}' -ArgumentList '{arg_str}' -WindowStyle Hidden -Verb RunAs -Wait -PassThru; exit $p.ExitCode"
    )
}

fn create_exclusive_temp_file(action: &str, ext: &str, content: &[u8]) -> Result<PathBuf, String> {
    let rng = SystemRandom::new();
    let pid = std::process::id();
    let base_dir = std::env::temp_dir();

    for _ in 0..8 {
        let mut rand_bytes = [0u8; 16];
        rng.fill(&mut rand_bytes)
            .map_err(|_| "Failed to generate random temp file suffix".to_string())?;
        let token: String = rand_bytes.iter().map(|b| format!("{b:02x}")).collect();
        let path = base_dir.join(format!("baozi-uac-{action}-{pid}-{token}.{ext}"));

        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        match opts.open(&path) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(content).and_then(|()| file.flush()) {
                    let _ = fs::remove_file(&path);
                    return Err(format!(
                        "Failed to write temp file {}: {err}",
                        path.display()
                    ));
                }
                return Ok(path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "Failed to create exclusive temp file {}: {err}",
                    path.display()
                ));
            }
        }
    }

    Err("Exhausted attempts creating unique temp file".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevated_commands_use_system_tools_and_quote_paths_with_spaces_and_apostrophes() {
        let staged = Path::new(r"C:\Users\John O'Brien\AppData\Local\Temp\baozi hosts.tmp");
        let hosts = Path::new(r"C:\Windows\System32\drivers\etc\hosts");
        let script = Path::new(r"C:\Users\John O'Brien\AppData\Local\Temp\baozi helper.ps1");

        let sid = parse_whoami_user_sid("\"DESKTOP-PC\\Alice\",\"S-1-5-21-12345-67890-1001\"\r\n");
        assert_eq!(sid.as_deref(), Some("S-1-5-21-12345-67890-1001"));
        assert_eq!(parse_whoami_user_sid("invalid"), None);

        let ps_body = build_hosts_copy_script(staged, hosts, None);
        assert!(
            ps_body.contains("John O''Brien"),
            "must escape apostrophes: {ps_body}"
        );
        assert!(ps_body.contains("[System.IO.File]::Replace($tmp, $dst, $bak, $true)"));
        assert!(ps_body.contains("SetAttributes($bak, [System.IO.FileAttributes]::Normal)"));
        assert!(ps_body.contains("hosts.baozi.tmp"));
        assert!(ps_body.contains("hosts.baozi.bak"));
        assert!(
            !ps_body.contains("/grant"),
            "must not grant permanent hosts Modify ACL by default: {ps_body}"
        );

        let tmp = create_exclusive_temp_file("unit", "tmp", b"hello").expect("exclusive temp");
        assert!(tmp.exists());
        assert_eq!(fs::read(&tmp).unwrap(), b"hello");
        let _ = fs::remove_file(&tmp);

        let launch_cmd = build_elevated_powershell_script_command(script);
        assert!(
            launch_cmd.contains(r"WindowsPowerShell\v1.0\powershell.exe'"),
            "must launch absolute powershell.exe path instead of current_exe: {launch_cmd}"
        );
        assert!(launch_cmd.contains("-WindowStyle Hidden"));
        assert!(launch_cmd.contains("John O''Brien"));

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

    #[test]
    fn elevated_helper_reads_and_cleans_payload_path_containing_spaces() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("baozi space dir {}-{ts}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let payload_path = dir.join("write hosts payload.json");
        fs::write(&payload_path, "{invalid").unwrap();

        let args = vec![
            r"C:\Program Files\Baozi\baozi.exe".to_string(),
            "--baozi-elevated".to_string(),
            "write-hosts".to_string(),
            payload_path.to_string_lossy().to_string(),
        ];

        assert_eq!(run_elevated_helper(&args), Some(1));
        assert!(
            !payload_path.exists(),
            "helper must clean up payload file at spaced path after handling"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
