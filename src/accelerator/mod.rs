//! Steam-only dual-mode local proxy (`Hosts443` TLS reverse proxy & `SystemProxy` MITM proxy)
//! forwarding traffic through a user-configured HTTP/SOCKS5 upstream proxy.

pub mod cert;
pub mod config;
pub mod elevate;
mod engine;
pub mod hosts;
pub mod proxy;
mod stats;
pub mod sysproxy;
#[cfg(test)]
mod tests;
pub mod upstream;

pub use cert::{
    CertStatus, CertificateAuthority, DynamicCertResolver, ROOT_CA_CERT_FILENAME,
    ROOT_CA_COMMON_NAME, ROOT_CA_KEY_FILENAME, cert_dir, ensure_ca_files, inspect_ca_status,
    install_ca_windows, uninstall_ca_windows,
};
pub use config::{AccelerateRule, AcceleratorConfig, ProxyMode, ProxyType, SteamGroupId};
pub use elevate::run_elevated_helper;
pub use engine::AcceleratorEngine;
pub use hosts::{
    BAOZI_HOSTS_END, BAOZI_HOSTS_START, apply_hosts_block, cleanup_stale_hosts_on_startup,
    clear_system_hosts, has_baozi_hosts_block, remove_hosts_block,
    restore_system_hosts_permissions, system_hosts_path, write_system_hosts,
};
pub use stats::{ProxyLogEntry, ProxyStats};
pub use sysproxy::{
    SystemProxySnapshot, cleanup_stale_sysproxy_on_startup, enable_system_proxy,
    restore_system_proxy, snapshot_system_proxy, sysproxy_snapshot_path,
};
pub use upstream::{UpstreamProxy, UpstreamProxyScheme, connect_via_upstream};
