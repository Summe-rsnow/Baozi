//! Live proxy runtime metrics and structured activity log entry types.

use serde::{Deserialize, Serialize};

use super::config::ProxyMode;

/// Snapshot of live proxy runtime metrics.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyStats {
    pub running: bool,
    pub mode: Option<ProxyMode>,
    pub listen_addr: Option<String>,
    pub active_connections: u64,
    pub requests_total: u64,
    pub requests_proxied: u64,
    pub scripts_injected: u64,
    pub bytes_transferred: u64,
    pub uptime_secs: u64,
}

/// Structured log entry emitted by the accelerator engine for live UI inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyLogEntry {
    pub timestamp: String,
    pub level: String,
    pub host: String,
    pub action: String,
    pub detail: String,
}
