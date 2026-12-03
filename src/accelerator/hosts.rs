//! Managed `# Baozi-Start` ... `# Baozi-End` hosts file editor and crash-recovery cleanup.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::PathBuf;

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
    content
        .lines()
        .any(|line| line.trim() == BAOZI_HOSTS_START)
}

/// Pure function that idempotently inserts or replaces the managed `# Baozi-Start`..`# Baozi-End` block.
pub fn apply_hosts_block(original: &str, domains: &[String]) -> String {
    let line_ending = detect_line_ending(original);
    let cleaned = remove_hosts_block(original);

    let mut seen = HashSet::new();
    let mut valid_domains = Vec::new();
    for raw in domains {
        let d = raw.trim().to_ascii_lowercase();
        if d.is_empty()
            || d.contains('*')
            || d.contains('#')
            || d.chars().any(char::is_whitespace)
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

/// Writes the managed Baozi hosts block for `domains` into the system hosts file,
/// triggering on-demand UAC elevation if direct write fails with permission denied.
pub fn write_system_hosts(domains: &[String]) -> Result<(), String> {
    let path = system_hosts_path();
    let original = fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read hosts file {}: {e}", path.display()))?;
    let updated = apply_hosts_block(&original, domains);
    if updated == original {
        return Ok(());
    }

    match fs::write(&path, &updated) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            elevate::request_write_hosts(domains)
        }
        Err(err) => Err(format!("Failed to write hosts file {}: {err}", path.display())),
    }
}

/// Removes the managed Baozi hosts block from the system hosts file if present.
/// Returns `Ok(true)` if a block existed and was removed, or `Ok(false)` if already clean.
pub fn clear_system_hosts() -> Result<bool, String> {
    let path = system_hosts_path();
    let original = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(format!(
                "Failed to read hosts file {}: {err}",
                path.display()
            ))
        }
    };

    if !has_baozi_hosts_block(&original) {
        return Ok(false);
    }

    let cleaned = remove_hosts_block(&original);
    match fs::write(&path, &cleaned) {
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
    let original = fs::read_to_string(&path).unwrap_or_default();
    let updated = apply_hosts_block(&original, domains);
    fs::write(&path, updated)
        .map_err(|e| format!("Elevated write to {} failed: {e}", path.display()))
}

/// Direct (already-elevated) clear used by `elevate::run_elevated_helper`.
pub(crate) fn clear_system_hosts_direct() -> Result<(), String> {
    let path = system_hosts_path();
    let original = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("Elevated read of {} failed: {e}", path.display())),
    };
    if !has_baozi_hosts_block(&original) {
        return Ok(());
    }
    let cleaned = remove_hosts_block(&original);
    fs::write(&path, cleaned)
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
