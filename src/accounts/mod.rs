//! Steam local account detection, fast account switching, and persona state management.

pub mod steam;
pub mod vdf;

pub use steam::{
    AccountMetaOverride, PersonaState, STEAM_ID64_BASE, SteamAccount, SteamEnvironment,
    account_id32_to_steam_id64, detect_steam_env, is_steam_running, load_accounts,
    login_new_account, open_steam_community_url, parse_launch_args, remove_account_from_vdf,
    steam_id64_to_account_id32, switch_account, update_localconfig_persona_state,
    update_loginusers_vdf,
};
pub use vdf::{
    VdfValue, backup_path_for, ensure_section_ci, get_ci, get_mut_ci, get_str_ci, parse_vdf,
    remove_ci, serialize_vdf, set_ci, write_file_with_backup,
};
