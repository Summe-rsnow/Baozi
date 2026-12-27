//! Managed `# Baozi-Start` ... `# Baozi-End` hosts file editor and crash-recovery cleanup.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::elevate;

pub const BAOZI_HOSTS_START: &str = "# Baozi-Start";
pub const BAOZI_HOSTS_END: &str = "# Baozi-End";

/// Returns the operating system's hosts file path.
pub fn system_hosts_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        PathBuf::from(root)
            .join("System32")
            .join("drivers")
            .join("etc")
            .join("hosts")
    }
    #[cfg(not(target_os = "windows"))]
    {
        PathBuf::from("/etc/hosts")
    }
}

/// Returns `true` if `content` contains a managed `# Baozi-Start` hosts block.
pub fn has_baozi_hosts_block(content: &str) -> bool {
    content.lines().any(|line| line.trim() == BAOZI_HOSTS_START)
}

/// Pure function that idempotently inserts or replaces the managed `# Baozi-Start`..`# Baozi-End` block.
pub fn apply_hosts_block(original: &str, domains: &[String]) -> String {
    let line_ending = detect_line_ending(original);
    let cleaned = remove_hosts_block(original);

    let mut seen = HashSet::new();
    let mut valid_domains = Vec::new();
    for raw in domains {
        let d = raw.trim().to_ascii_lowercase();
        if d.is_empty() || d.contains('*') || d.contains('#') || d.chars().any(char::is_whitespace)
        {
            continue;
        }
        if seen.insert(d.clone()) {
            valid_domains.push(d);
        }
    }

    if valid_domains.is_empty() {
        return cleaned;
    }

    let mut out = cleaned;
    if !out.is_empty() {
        if !out.ends_with('\n') {
            out.push_str(line_ending);
        }
        if !out.ends_with(&format!("{line_ending}{line_ending}")) {
            out.push_str(line_ending);
        }
    }

    out.push_str(BAOZI_HOSTS_START);
    out.push_str(line_ending);
    for domain in valid_domains {
        out.push_str("127.0.0.1 ");
        out.push_str(&domain);
        out.push_str(line_ending);
    }
    out.push_str(BAOZI_HOSTS_END);
    out.push_str(line_ending);
    out
}

/// Pure function that removes any `# Baozi-Start`..`# Baozi-End` block(s) from `original`.
pub fn remove_hosts_block(original: &str) -> String {
    let line_ending = detect_line_ending(original);
    let mut kept: Vec<&str> = Vec::new();
    let mut inside_block = false;

    for raw_line in original.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();

        if trimmed == BAOZI_HOSTS_START {
            inside_block = true;
            continue;
        }
        if inside_block {
            if trimmed == BAOZI_HOSTS_END {
                inside_block = false;
            }
            continue;
        }
        kept.push(line);
    }

    // Trim trailing empty lines that were inserted right before the Baozi block.
    while kept.last().is_some_and(|l| l.is_empty()) {
        kept.pop();
    }

    if kept.is_empty() {
        String::new()
    } else {
        let mut result = kept.join(line_ending);
        result.push_str(line_ending);
        result
    }
}

/// Reads the hosts file, treating only `ErrorKind::NotFound` as empty so
/// transient locks, permission errors, or invalid UTF-8 never wipe the file.
pub(crate) fn read_hosts_file(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(content),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(format!(
            "Failed to read hosts file {}: {err}",
            path.display()
        )),
    }
}

/// Atomically replaces `path` via a unique sibling temp file and OS atomic rename/replace.
/// Falls back to direct `fs::write` only when rename fails with a non-permission error
/// (for instance, when AV software holds a read/write-shared handle without delete sharing).
pub(crate) fn write_hosts_file_atomic(path: &Path, content: &str) -> io::Result<()> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("hosts");
    let pid = std::process::id();

    let mut tmp_path = None;
    let mut tmp_file = None;
    for _ in 0..16 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{file_name}.baozi.{pid}.{seq}.tmp"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                tmp_path = Some(candidate);
                tmp_file = Some(f);
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }

    let (Some(tmp_path), Some(mut file)) = (tmp_path, tmp_file) else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Failed to allocate unique temporary hosts file",
        ));
    };

    if let Err(err) = file
        .write_all(content.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(file);

    match replace_file_atomic(&tmp_path, path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            if err.kind() == io::ErrorKind::PermissionDenied {
                return Err(err);
            }
            fs::write(path, content)
        }
    }
}

#[cfg(target_os = "windows")]
fn replace_file_atomic(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }

    let src_wide: Vec<u16> = src
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst_wide: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let ok = unsafe {
        MoveFileExW(
            src_wide.as_ptr(),
            dst_wide.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "windows"))]
fn replace_file_atomic(src: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(src, dst)
}

/// Writes the managed Baozi hosts block for `domains` into the system hosts file,
/// triggering on-demand UAC elevation if direct write fails with permission denied.
pub fn write_system_hosts(domains: &[String]) -> Result<(), String> {
    let path = system_hosts_path();
    let original = read_hosts_file(&path)?;
    let updated = apply_hosts_block(&original, domains);
    if updated == original {
        return Ok(());
    }

    match write_hosts_file_atomic(&path, &updated) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            elevate::request_write_hosts(domains)
        }
        Err(err) => Err(format!(
            "Failed to write hosts file {}: {err}",
            path.display()
        )),
    }
}

/// Removes the managed Baozi hosts block from the system hosts file if present.
/// Returns `Ok(true)` if a block existed and was removed, or `Ok(false)` if already clean.
pub fn clear_system_hosts() -> Result<bool, String> {
    let path = system_hosts_path();
    let original = read_hosts_file(&path)?;

    if !has_baozi_hosts_block(&original) {
        return Ok(false);
    }

    let cleaned = remove_hosts_block(&original);
    match write_hosts_file_atomic(&path, &cleaned) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            elevate::request_clear_hosts()?;
            Ok(true)
        }
        Err(err) => Err(format!(
            "Failed to clean hosts file {}: {err}",
            path.display()
        )),
    }
}

/// Crash-safe startup check: removes any stale `# Baozi-Start`..`# Baozi-End` block left behind
/// by an unclean previous exit. Does NOT prompt for UAC if hosts is already clean.
pub fn cleanup_stale_hosts_on_startup() -> Result<bool, String> {
    clear_system_hosts()
}

/// Restores default inherited Windows ACL permissions on the system hosts file (`icacls /reset`).
pub fn restore_system_hosts_permissions() -> Result<(), String> {
    elevate::request_restore_hosts_permissions()
}

/// Direct (already-elevated) write used by `elevate::run_elevated_helper`.
pub(crate) fn write_system_hosts_direct(domains: &[String]) -> Result<(), String> {
    let path = system_hosts_path();
    let original = read_hosts_file(&path)?;
    let updated = apply_hosts_block(&original, domains);
    write_hosts_file_atomic(&path, &updated)
        .map_err(|e| format!("Elevated write to {} failed: {e}", path.display()))
}

/// Direct (already-elevated) clear used by `elevate::run_elevated_helper`.
pub(crate) fn clear_system_hosts_direct() -> Result<(), String> {
    let path = system_hosts_path();
    let original = read_hosts_file(&path)?;
    if !has_baozi_hosts_block(&original) {
        return Ok(());
    }
    let cleaned = remove_hosts_block(&original);
    write_hosts_file_atomic(&path, &cleaned)
        .map_err(|e| format!("Elevated cleanup of {} failed: {e}", path.display()))
}

fn detect_line_ending(content: &str) -> &'static str {
    if content.contains("\r\n") {
        "\r\n"
    } else if content.contains('\n') {
        "\n"
    } else if cfg!(target_os = "windows") {
        "\r\n"
    } else {
        "\n"
    }
}
