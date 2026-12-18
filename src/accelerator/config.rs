//! Steam-only accelerator configuration, presets, rule matching, and JSON import/export.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// Local interception architecture mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ProxyMode {
    /// Mode A: Managed `# Baozi-Start`..`# Baozi-End` Hosts entries + local 127.0.0.1:443 TLS reverse proxy.
    #[default]
    #[serde(alias = "Hosts")]
    Hosts443,
    /// Mode B: Zero-admin Windows HKCU System Proxy + local HTTP/HTTPS CONNECT MITM proxy (Steam-only).
    SystemProxy,
}

/// Forwarding strategy for a matched Steam domain rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ProxyType {
    /// Terminate TLS locally and reverse-proxy to DoH / pinned IP upstream.
    #[default]
    ReverseProxy,
    /// Forward request to upstream using `forward_domain` / `forward_ip`.
    Forward,
    /// Respond with HTTP 302 redirect to `forward_domain`.
    Redirect,
    /// Pass traffic directly without interception or modification.
    Direct,
}

/// Built-in Steam domain sub-groups (matching Watt Toolkit / SteamTools organization).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SteamGroupId {
    Community,
    Store,
    Login,
    ImageCdn,
    Chat,
    UpdateWorkshop,
}

impl SteamGroupId {
    /// Human-readable Chinese label for UI presentation.
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::Community => "Steam 社区",
            Self::Store => "Steam 商店",
            Self::Login => "Steam 登录/鉴权",
            Self::ImageCdn => "Steam 图片/CDN",
            Self::Chat => "Steam 好友/聊天",
            Self::UpdateWorkshop => "Steam 更新/创意工坊",
        }
    }

    /// Returns all 6 Steam acceleration sub-groups in canonical display order.
    pub fn all() -> &'static [SteamGroupId] {
        &[
            Self::Community,
            Self::Store,
            Self::Login,
            Self::ImageCdn,
            Self::Chat,
            Self::UpdateWorkshop,
        ]
    }
}

/// A single domain-matching acceleration rule belonging to a Steam sub-group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccelerateRule {
    pub id: String,
    pub group: SteamGroupId,
    pub name: String,
    pub enabled: bool,
    pub match_domains: Vec<String>,
    pub forward_domain: Option<String>,
    pub forward_ip: Option<String>,
    pub proxy_type: ProxyType,
    pub sni_override: Option<String>,
    pub ignore_ssl_cert_verification: bool,
}

impl AccelerateRule {
    /// Returns `true` if `host` (with optional `:port`) matches any domain pattern in this rule.
    pub fn matches_host(&self, host: &str) -> bool {
        let normalized = normalize_host(host);
        if normalized.is_empty() {
            return false;
        }
        self.match_domains
            .iter()
            .any(|pattern| domain_pattern_matches(pattern, &normalized))
    }
}

/// Top-level persisted configuration for the Steam-only accelerator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceleratorConfig {
    pub mode: ProxyMode,
    pub system_proxy_port: u16,
    pub doh_url: String,
    pub enable_http80_redirect: bool,
    pub enable_script_injection: bool,
    pub auto_start_on_launch: bool,
    pub rules: Vec<AccelerateRule>,
}

impl Default for AcceleratorConfig {
    fn default() -> Self {
        Self::default_steam_preset()
    }
}

/// Built-in Akamai Steam edge fronting host used by default Steam rules (matching Watt Toolkit),
/// plus secondary fallback edge hosts tried automatically for load balancing and 429 rotation.
pub const DEFAULT_STEAM_FRONT_DOMAIN: &str = "steamstore-a.akamaihd.net";
pub const FALLBACK_STEAM_FRONT_DOMAIN: &str = "steambroadcast.akamaized.net";
pub const STEAM_FRONT_DOMAINS: &[&str] = &[
    DEFAULT_STEAM_FRONT_DOMAIN,
    "steamcdn-a.akamaihd.net",
    FALLBACK_STEAM_FRONT_DOMAIN,
    "steamuserimages-a.akamaihd.net",
];

impl AcceleratorConfig {
    /// Returns the default Steam-only preset covering all 6 Steam sub-groups.
    pub fn default_steam_preset() -> Self {
        let front = Some(DEFAULT_STEAM_FRONT_DOMAIN.to_string());
        Self {
            mode: ProxyMode::Hosts443,
            system_proxy_port: 26501,
            doh_url: "https://dns.alidns.com/dns-query".to_string(),
            enable_http80_redirect: true,
            enable_script_injection: true,
            auto_start_on_launch: false,
            rules: vec![
                AccelerateRule {
                    id: "steam-community".to_string(),
                    group: SteamGroupId::Community,
                    name: SteamGroupId::Community.label_zh().to_string(),
                    enabled: true,
                    match_domains: vec![
                        "steamcommunity.com".into(),
                        "www.steamcommunity.com".into(),
                        "community.steamstatic.com".into(),
                        "community.akamai.steamstatic.com".into(),
                        "community.fastly.steamstatic.com".into(),
                    ],
                    forward_domain: front.clone(),
                    forward_ip: None,
                    proxy_type: ProxyType::ReverseProxy,
                    sni_override: front.clone(),
                    ignore_ssl_cert_verification: false,
                },
                AccelerateRule {
                    id: "steam-store".to_string(),
                    group: SteamGroupId::Store,
                    name: SteamGroupId::Store.label_zh().to_string(),
                    enabled: true,
                    match_domains: vec![
                        "store.steampowered.com".into(),
                        "store.akamai.steamstatic.com".into(),
                        "store.fastly.steamstatic.com".into(),
                        "shared.akamai.steamstatic.com".into(),
                        "shared.fastly.steamstatic.com".into(),
                        "checkout.steampowered.com".into(),
                        "help.steampowered.com".into(),
                        "api.steampowered.com".into(),
                    ],
                    forward_domain: front.clone(),
                    forward_ip: None,
                    proxy_type: ProxyType::ReverseProxy,
                    sni_override: front.clone(),
                    ignore_ssl_cert_verification: false,
                },
                AccelerateRule {
                    id: "steam-login".to_string(),
                    group: SteamGroupId::Login,
                    name: SteamGroupId::Login.label_zh().to_string(),
                    enabled: true,
                    match_domains: vec![
                        "login.steampowered.com".into(),
                        "api.steampowered.com".into(),
                    ],
                    forward_domain: front.clone(),
                    forward_ip: None,
                    proxy_type: ProxyType::ReverseProxy,
                    sni_override: front.clone(),
                    ignore_ssl_cert_verification: false,
                },
                AccelerateRule {
                    id: "steam-image-cdn".to_string(),
                    group: SteamGroupId::ImageCdn,
                    name: SteamGroupId::ImageCdn.label_zh().to_string(),
                    enabled: true,
                    match_domains: vec![
                        "steamcdn-a.akamaihd.net".into(),
                        "steamuserimages-a.akamaihd.net".into(),
                        "images.steamusercontent.com".into(),
                        "cdn.akamai.steamstatic.com".into(),
                        "cdn.fastly.steamstatic.com".into(),
                        "avatars.akamai.steamstatic.com".into(),
                        "avatars.fastly.steamstatic.com".into(),
                        "avatars.steamstatic.com".into(),
                        "clan.akamai.steamstatic.com".into(),
                        "clan.fastly.steamstatic.com".into(),
                        "steamusercontent.com".into(),
                    ],
                    forward_domain: front.clone(),
                    forward_ip: None,
                    proxy_type: ProxyType::ReverseProxy,
                    sni_override: front.clone(),
                    ignore_ssl_cert_verification: false,
                },
                AccelerateRule {
                    id: "steam-chat".to_string(),
                    group: SteamGroupId::Chat,
                    name: SteamGroupId::Chat.label_zh().to_string(),
                    enabled: true,
                    match_domains: vec!["steam-chat.com".into()],
                    forward_domain: front.clone(),
                    forward_ip: None,
                    proxy_type: ProxyType::ReverseProxy,
                    sni_override: front.clone(),
                    ignore_ssl_cert_verification: false,
                },
                AccelerateRule {
                    id: "steam-update-workshop".to_string(),
                    group: SteamGroupId::UpdateWorkshop,
                    name: SteamGroupId::UpdateWorkshop.label_zh().to_string(),
                    enabled: true,
                    match_domains: vec![
                        "media.steampowered.com".into(),
                        "client-update.akamai.steamstatic.com".into(),
                        "client-update.fastly.steamstatic.com".into(),
                        "steamusercontent.com".into(),
                    ],
                    forward_domain: front.clone(),
                    forward_ip: None,
                    proxy_type: ProxyType::ReverseProxy,
                    sni_override: front,
                    ignore_ssl_cert_verification: false,
                },
            ],
        }
    }

    /// Returns deduplicated, concrete (non-wildcard) domains from all enabled non-direct rules.
    pub fn enabled_domains(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for rule in &self.rules {
            if !rule.enabled || rule.proxy_type == ProxyType::Direct {
                continue;
            }
            for raw in &rule.match_domains {
                let d = normalize_host(raw);
                if d.is_empty() || d.contains('*') {
                    continue;
                }
                if seen.insert(d.clone()) {
                    out.push(d);
                }
            }
        }
        out
    }

    /// Finds the first enabled rule matching `host` (case-insensitive, port stripped).
    pub fn match_host(&self, host: &str) -> Option<&AccelerateRule> {
        self.rules
            .iter()
            .find(|rule| rule.enabled && rule.matches_host(host))
    }

    /// Enables or disables all rules belonging to a specific `SteamGroupId`.
    pub fn set_group_enabled(&mut self, group: SteamGroupId, enabled: bool) {
        for rule in &mut self.rules {
            if rule.group == group {
                rule.enabled = enabled;
            }
        }
    }

    /// Serializes this configuration to pretty-printed JSON.
    pub fn export_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize accelerator config: {e}"))
    }

    /// Parses and validates an `AcceleratorConfig` from JSON.
    pub fn import_json(raw: &str) -> Result<Self, String> {
        let cfg: Self = serde_json::from_str(raw)
            .map_err(|e| format!("Failed to parse accelerator config JSON: {e}"))?;
        if cfg.system_proxy_port == 0 {
            return Err("Invalid system_proxy_port: must be between 1 and 65535".to_string());
        }
        if cfg.doh_url.trim().is_empty() {
            return Err("Invalid doh_url: must not be empty".to_string());
        }
        Ok(cfg)
    }
}

pub(crate) fn normalize_host(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    let without_brackets = if trimmed.starts_with('[') {
        if let Some(end) = trimmed.find(']') {
            &trimmed[1..end]
        } else {
            trimmed.as_str()
        }
    } else {
        match trimmed.rsplit_once(':') {
            Some((h, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => h,
            _ => trimmed.as_str(),
        }
    };
    without_brackets.trim_end_matches('.').to_string()
}

fn domain_pattern_matches(pattern: &str, normalized_host: &str) -> bool {
    let pat = normalize_host(pattern);
    if pat.is_empty() {
        return false;
    }
    if let Some(suffix) = pat.strip_prefix("*.") {
        if normalized_host == suffix {
            return false;
        }
        return normalized_host
            .strip_suffix(suffix)
            .is_some_and(|prefix| prefix.ends_with('.'));
    }
    pat == normalized_host
}
