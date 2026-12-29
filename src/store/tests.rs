use crate::accelerator::AcceleratorConfig;
use crate::scripts::built_in_steam_scripts;

use super::prefs::{merge_scripts_with_builtins, migrate_builtin_accel_rules, unprotect_secret};

#[test]
fn merge_scripts_keeps_builtin_readonly_and_preserves_toggles_and_custom_scripts() {
    let mut edited = built_in_steam_scripts();
    edited[0].enabled = false;
    edited[0].source.push_str("\n// user-edited-line");

    // Retired legacy built-in script must be cleaned up automatically
    let retired_builtin = crate::scripts::parse_userscript(
        "// ==UserScript==\n// @name Legacy Builtin\n// @match *://store.steampowered.com/*\n// ==/UserScript==\nconsole.log(0);",
        Some("builtin-steamdb-links".to_owned()),
        true,
    )
    .expect("parse retired builtin");
    edited.push(retired_builtin);

    let custom = crate::scripts::parse_userscript(
        "// ==UserScript==\n// @name Custom Test\n// @match *://steamcommunity.com/*\n// ==/UserScript==\nconsole.log(1);",
        Some("custom-test-1".to_owned()),
        false,
    )
    .expect("parse custom");
    edited.push(custom);

    let merged = merge_scripts_with_builtins(edited);
    assert_eq!(merged.len(), 4);
    assert!(!merged[0].enabled);
    assert!(merged[0].built_in);
    assert!(
        !merged[0].source.contains("// user-edited-line"),
        "built-in script source must stay read-only and synced to canonical preset"
    );
    assert!(!merged.iter().any(|s| s.id == "builtin-steamdb-links"));
    assert!(
        merged
            .iter()
            .any(|s| s.id == "custom-test-1" && !s.built_in)
    );
}

#[test]
fn merge_scripts_auto_upgrades_outdated_builtin_versions_preserving_toggle() {
    let mut outdated = built_in_steam_scripts();
    let queue = outdated
        .iter_mut()
        .find(|s| s.id == "builtin-auto-discovery-queue")
        .expect("queue preset");
    queue.version = "0.2".to_string();
    queue.enabled = false;
    queue.source = "// legacy-v0.2-code".to_string();

    let merged = merge_scripts_with_builtins(outdated);
    let upgraded = merged
        .iter()
        .find(|s| s.id == "builtin-auto-discovery-queue")
        .expect("upgraded queue preset");
    assert_eq!(upgraded.version, "1.0.0");
    assert!(
        !upgraded.enabled,
        "user disabled toggle must be preserved across upgrades"
    );
    assert!(!upgraded.source.contains("legacy-v0.2-code"));
    assert!(upgraded.source.contains("Promise.all"));
}

#[test]
fn migrate_builtin_accel_rules_enables_tls_verification_and_preserves_toggles() {
    let mut cfg = AcceleratorConfig::default_steam_preset();
    cfg.rules[0].enabled = false;
    cfg.rules[0].forward_domain = None;
    cfg.rules[0].sni_override = Some(String::new());
    cfg.rules[0].ignore_ssl_cert_verification = true;
    cfg.rules[1].forward_domain = None;
    cfg.rules[1].sni_override = None;
    cfg.rules[1].ignore_ssl_cert_verification = true;

    migrate_builtin_accel_rules(&mut cfg);

    assert!(!cfg.rules[0].enabled);
    assert!(!cfg.rules[0].ignore_ssl_cert_verification);
    assert!(!cfg.rules[1].ignore_ssl_cert_verification);
    assert_eq!(cfg.rules[0].forward_domain, None);
    assert_eq!(cfg.rules[1].forward_domain, None);
    assert_eq!(cfg.rules[0].sni_override, None);
    assert_eq!(cfg.rules[1].sni_override, None);
}

#[test]
fn unprotect_secret_flags_legacy_plaintext_and_rejects_corrupt_dpapi() {
    let (plain, migrated) = unprotect_secret("legacy-cookie-val");
    assert_eq!(plain, "legacy-cookie-val");
    assert!(migrated);

    let (corrupt, migrated_corrupt) = unprotect_secret("dpapi:v1:!!!not-base64!!!");
    assert!(corrupt.is_empty());
    assert!(!migrated_corrupt);

    let (empty, migrated_empty) = unprotect_secret("");
    assert!(empty.is_empty());
    assert!(!migrated_empty);
}

#[cfg(target_os = "windows")]
#[test]
fn dpapi_protects_and_unprotects_steam_session_cookies() {
    use super::prefs::{protect_steam_session, unprotect_steam_session};
    use crate::farming::SteamWebSession;

    let session = SteamWebSession {
        steam_login_secure: "76561198000000020%7C%7Csecret-jwt-token".to_string(),
        session_id: "sid-xyz-123".to_string(),
    };
    let protected = protect_steam_session(&session);
    assert!(protected.steam_login_secure.starts_with("dpapi:v1:"));
    assert!(protected.session_id.starts_with("dpapi:v1:"));
    assert!(!protected.steam_login_secure.contains("secret-jwt-token"));
    assert!(!protected.session_id.contains("sid-xyz-123"));

    let (restored, migrated) = unprotect_steam_session(&protected);
    assert!(!migrated);
    assert_eq!(restored, session);

    use super::prefs::{protect_upstream_proxy, unprotect_upstream_proxy};
    let cred_proxy = "socks5://alice:s3cr3t@127.0.0.1:1080";
    let protected_proxy = protect_upstream_proxy(cred_proxy);
    assert!(protected_proxy.starts_with("dpapi:v1:"));
    assert!(!protected_proxy.contains("s3cr3t"));
    let (restored_proxy, mig_proxy) = unprotect_upstream_proxy(&protected_proxy);
    assert!(!mig_proxy);
    assert_eq!(restored_proxy, cred_proxy);
    assert_eq!(
        protect_upstream_proxy("http://127.0.0.1:7890"),
        "http://127.0.0.1:7890"
    );
}

#[test]
fn corrupt_prefs_triggers_fail_closed_recovery_and_steam_session_debug_redacts() {
    use super::prefs::{decode_prefs_with_recovery, unprotect_upstream_proxy};
    use crate::farming::SteamWebSession;

    let (prefs, corrupt, backup) = decode_prefs_with_recovery(Some("{not-valid-json".into()));
    assert!(corrupt);
    assert_eq!(backup.as_deref(), Some("{not-valid-json"));
    assert!(prefs.accelerator_config.upstream_proxy.is_empty());

    let (plain_proxy, mig_plain) = unprotect_upstream_proxy("http://127.0.0.1:7890");
    assert_eq!(plain_proxy, "http://127.0.0.1:7890");
    assert!(!mig_plain);

    let (cred_proxy, mig_cred) = unprotect_upstream_proxy("http://alice:s3cr3t@127.0.0.1:7890");
    assert_eq!(cred_proxy, "http://alice:s3cr3t@127.0.0.1:7890");
    assert!(mig_cred);

    let session = SteamWebSession {
        steam_login_secure: "76561198000000020%7C%7Csuper-secret-jwt".to_string(),
        session_id: "secret-sid-42".to_string(),
    };
    let dbg = format!("{session:?}");
    assert!(
        !dbg.contains("super-secret-jwt"),
        "debug leaked token: {dbg}"
    );
    assert!(
        !dbg.contains("secret-sid-42"),
        "debug leaked sessionid: {dbg}"
    );
    assert!(dbg.contains("configured: true"));
}

#[test]
fn poll_proxy_snapshot_does_not_retrigger_tray_effect_when_running_unchanged() -> Result<(), String>
{
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nsh_base::button as base_button;
    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::actions::poll_proxy_snapshot;
    use super::getters::is_accel_running;
    use super::state::{AccelRunningState, ProxyStatsState, accel_running_sig, proxy_stats_sig};
    use crate::accelerator::ProxyStats;

    static TRAY_EFFECT_RUNS: AtomicUsize = AtomicUsize::new(0);
    TRAY_EFFECT_RUNS.store(0, Ordering::SeqCst);

    #[component]
    fn PollProbeApp() -> impl IntoElement {
        effect(move || {
            let _running = is_accel_running();
            TRAY_EFFECT_RUNS.fetch_add(1, Ordering::SeqCst);
        });

        view()
            .child(
                base_button()
                    .accessibility_label("poll-once")
                    .on_press(poll_proxy_snapshot)
                    .child(text("poll-once")),
            )
            .child(
                base_button()
                    .accessibility_label("bump-counters")
                    .on_press(|| {
                        let stats = ProxyStats {
                            requests_total: 42,
                            running: false,
                            ..Default::default()
                        };
                        proxy_stats_sig().set(ProxyStatsState(stats));
                        poll_proxy_snapshot();
                    })
                    .child(text("bump-counters")),
            )
            .child(
                base_button()
                    .accessibility_label("flip-running")
                    .on_press(|| {
                        accel_running_sig().set(AccelRunningState(true));
                    })
                    .child(text("flip-running")),
            )
    }

    let mut app = Headless::start(EngineConfig::new(Root::of::<PollProbeApp>()))
        .map_err(|e| e.to_string())?;
    app.wait_for("poll-once")?;
    assert_eq!(TRAY_EFFECT_RUNS.load(Ordering::SeqCst), 1);

    for _ in 0..5 {
        app.press("poll-once")?;
    }
    app.press("bump-counters")?;
    assert_eq!(
        TRAY_EFFECT_RUNS.load(Ordering::SeqCst),
        1,
        "polling proxy metrics while running state is unchanged must not rebuild the tray menu"
    );

    app.press("flip-running")?;
    assert_eq!(TRAY_EFFECT_RUNS.load(Ordering::SeqCst), 2);
    Ok(())
}

#[test]
fn baozi_keymap_registry_defaults_reject_f11_detect_conflicts_and_roundtrip_json() {
    use bento::keymap::{
        KeymapRebindError, PersistedKeymap, ShortcutValidationError, actions as keymap_actions,
    };
    use nsh_core::platform::Os;

    use super::keymap::build_baozi_keymap_registry;

    let mut reg = build_baozi_keymap_registry();
    assert_eq!(
        reg.effective_shortcut(keymap_actions::APP_SETTINGS),
        Some("mod+,")
    );
    assert_eq!(
        reg.effective_shortcut(keymap_actions::APP_REFRESH),
        Some("mod+r")
    );
    assert_eq!(
        reg.effective_shortcut(keymap_actions::NAVIGATION_BACK),
        Some("alt+left")
    );
    assert_eq!(
        reg.effective_shortcut(keymap_actions::WINDOW_FULLSCREEN),
        Some("alt+enter")
    );

    let os = Os::Windows;
    for action in reg.actions() {
        let raw = reg.effective_shortcut(&action.id).unwrap();
        assert!(
            bento::keymap::validate_desktop_shortcut(raw, os).is_ok(),
            "default action {} shortcut {raw} must be valid",
            action.id
        );
    }

    // F11 must be safely rejected as OS-reserved.
    assert!(matches!(
        reg.rebind(keymap_actions::WINDOW_FULLSCREEN, "F11", os),
        Err(KeymapRebindError::Validation(
            ShortcutValidationError::Reserved { .. }
        ))
    ));

    // Overlapping Global conflict must be detected cleanly.
    assert!(matches!(
        reg.rebind(keymap_actions::APP_REFRESH, "ctrl+,", os),
        Err(KeymapRebindError::Conflict {
            ref existing_action_id,
            ..
        }) if existing_action_id == keymap_actions::APP_SETTINGS
    ));

    // Rebind, persist to JSON, restore, and reset.
    reg.rebind(keymap_actions::APP_REFRESH, "ctrl+shift+r", os)
        .unwrap();
    let json = reg.to_persisted().to_json_string().unwrap();
    let parsed = PersistedKeymap::from_json_str(&json).unwrap();

    let mut restored = build_baozi_keymap_registry();
    restored.apply_persisted(&parsed, os);
    assert_eq!(
        restored.effective_shortcut(keymap_actions::APP_REFRESH),
        Some("ctrl+shift+r")
    );

    restored.reset_all();
    assert_eq!(
        restored.effective_shortcut(keymap_actions::APP_REFRESH),
        Some("mod+r")
    );
}
