use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::accounts::vdf::{backup_path_for, get_ci, parse_vdf};

use super::*;

fn make_temp_steam_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("baozi_steam_test_{}_{}", tag, nanos));
    fs::create_dir_all(dir.join("config")).unwrap();
    dir
}

const SAMPLE_LOGINUSERS: &str = r#"
"users"
{
	"76561198000000010"
	{
		"AccountName"		"charlie"
		"PersonaName"		"Charlie"
		"RememberPassword"		"1"
		"WantsOfflineMode"		"0"
		"SkipOfflineModeWarning"		"0"
		"AllowAutoLogin"		"1"
		"MostRecent"		"0"
		"Timestamp"		"1710000100"
	}
	"76561198000000020"
	{
		"AccountName"		"alice"
		"PersonaName"		"Alice"
		"RememberPassword"		"1"
		"WantsOfflineMode"		"1"
		"SkipOfflineModeWarning"		"1"
		"AllowAutoLogin"		"1"
		"MostRecent"		"1"
		"Timestamp"		"1710000050"
	}
	"76561198000000030"
	{
		"AccountName"		"bob"
		"PersonaName"		"Bob"
		"RememberPassword"		"0"
		"WantsOfflineMode"		"0"
		"MostRecent"		"0"
		"Timestamp"		"1710000200"
	}
}
"#;

#[test]
fn steam_id_conversions_and_persona_state() {
    let id64 = "76561198000000020";
    let id32 = steam_id64_to_account_id32(id64).unwrap();
    assert_eq!(id32, 39_734_292);
    assert_eq!(account_id32_to_steam_id64(id32), id64);
    assert_eq!(steam_id64_to_account_id32("12345"), None);
    assert_eq!(steam_id64_to_account_id32("not-a-number"), None);

    assert_eq!(PersonaState::from_code(0), PersonaState::Offline);
    assert_eq!(PersonaState::from_code(7), PersonaState::Invisible);
    assert_eq!(PersonaState::from_code(99), PersonaState::Online);
    assert_eq!(PersonaState::Invisible.label_zh(), "隐身");
    assert_eq!(PersonaState::all().len(), 5);
}

#[test]
fn load_accounts_merges_overrides_and_respects_custom_drag_order() {
    let dir = make_temp_steam_dir("load_sort");
    fs::write(dir.join("config").join("loginusers.vdf"), SAMPLE_LOGINUSERS).unwrap();

    let mut overrides = HashMap::new();
    overrides.insert(
        "76561198000000010".to_string(),
        AccountMetaOverride {
            remark: "大号".into(),
            custom_launch_args: "-silent".into(),
            preferred_state: PersonaState::Invisible,
        },
    );

    // Without custom order: MostRecent alice first, then bob (newer), then charlie
    let default_accounts = load_accounts(&dir, &overrides, &[]).unwrap();
    assert_eq!(default_accounts.len(), 3);
    assert_eq!(default_accounts[0].account_name, "alice");
    assert!(default_accounts[0].most_recent);

    // With user custom drag order: charlie -> bob -> alice
    let custom_order = vec![
        "76561198000000010".to_string(),
        "76561198000000030".to_string(),
        "76561198000000020".to_string(),
    ];
    let accounts = load_accounts(&dir, &overrides, &custom_order).unwrap();
    assert_eq!(accounts.len(), 3);
    assert_eq!(accounts[0].account_name, "charlie");
    assert_eq!(accounts[0].remark, "大号");
    assert_eq!(accounts[0].preferred_state, PersonaState::Invisible);
    assert_eq!(accounts[1].account_name, "bob");
    assert_eq!(accounts[2].account_name, "alice");
    assert!(accounts[2].most_recent);
    assert_eq!(accounts[2].preferred_state, PersonaState::Offline);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn update_loginusers_and_remove_account_write_backups() {
    let dir = make_temp_steam_dir("update_remove");
    let vdf_path = dir.join("config").join("loginusers.vdf");
    fs::write(&vdf_path, SAMPLE_LOGINUSERS).unwrap();

    update_loginusers_vdf(&dir, "76561198000000030", PersonaState::Offline).unwrap();
    assert!(backup_path_for(&vdf_path).exists());

    let accounts = load_accounts(&dir, &HashMap::new(), &[]).unwrap();
    let bob = accounts.iter().find(|a| a.account_name == "bob").unwrap();
    assert!(bob.most_recent);
    assert!(bob.remember_password);
    assert!(bob.wants_offline_mode);

    let alice = accounts.iter().find(|a| a.account_name == "alice").unwrap();
    assert!(!alice.most_recent);

    // Switch bob back to Online
    update_loginusers_vdf(&dir, "76561198000000030", PersonaState::Online).unwrap();
    let accounts = load_accounts(&dir, &HashMap::new(), &[]).unwrap();
    let bob = accounts.iter().find(|a| a.account_name == "bob").unwrap();
    assert!(!bob.wants_offline_mode);

    // Remove charlie
    remove_account_from_vdf(&dir, "76561198000000010").unwrap();
    let accounts = load_accounts(&dir, &HashMap::new(), &[]).unwrap();
    assert_eq!(accounts.len(), 2);
    assert!(accounts.iter().all(|a| a.account_name != "charlie"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn update_localconfig_updates_webstorage_json_and_legacy_friends() {
    let dir = make_temp_steam_dir("localconfig");
    let id32 = 39_734_292u64;
    let cfg_dir = dir.join("userdata").join(id32.to_string()).join("config");
    fs::create_dir_all(&cfg_dir).unwrap();
    let localconfig_path = cfg_dir.join("localconfig.vdf");

    let sample = format!(
        r#"
"UserLocalConfigStore"
{{
	"WebStorage"
	{{
		"user_state_{id32}"		"{{\"ePersonaState\":1,\"otherFlag\":true}}"
		"FriendStoreLocalPrefs_{id32}"		"{{\"ePersonaState\":1,\"bSignIntoFriends\":true}}"
	}}
	"friends"
	{{
		"PersonaStateDesired"		"1"
		"AutoSignIntoFriends"		"1"
	}}
}}
"#
    );
    fs::write(&localconfig_path, sample).unwrap();

    let updated = update_localconfig_persona_state(&dir, id32, PersonaState::Invisible).unwrap();
    assert!(updated);
    assert!(backup_path_for(&localconfig_path).exists());

    let reparsed = parse_vdf(&fs::read_to_string(&localconfig_path).unwrap()).unwrap();
    let store = get_ci(&reparsed, "UserLocalConfigStore").unwrap();
    let web = store.get_ci("WebStorage").unwrap();

    let user_state: serde_json::Value =
        serde_json::from_str(web.get_str_ci(&format!("user_state_{id32}")).unwrap()).unwrap();
    assert_eq!(user_state["ePersonaState"], 7);
    assert_eq!(user_state["otherFlag"], true);

    let friend_prefs: serde_json::Value = serde_json::from_str(
        web.get_str_ci(&format!("FriendStoreLocalPrefs_{id32}"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(friend_prefs["ePersonaState"], 7);
    assert_eq!(friend_prefs["bSignIntoFriends"], true);

    let friends = store.get_ci("friends").unwrap();
    assert_eq!(friends.get_str_ci("PersonaStateDesired"), Some("7"));
    assert_eq!(friends.get_str_ci("AutoSignIntoFriends"), Some("1"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parse_launch_args_handles_quotes() {
    let parsed = parse_launch_args(r#"-silent -console "+exec autoexec.cfg" -applaunch 730"#);
    assert_eq!(
        parsed,
        vec![
            "-silent",
            "-console",
            "+exec autoexec.cfg",
            "-applaunch",
            "730"
        ]
    );
}
