//! Userscript toggle, creation, edit, and deletion store actions.

use crate::scripts::{apply_custom_name_to_source, parse_userscript};

use super::super::getters::notices;
use super::super::prefs::persist_prefs;
use super::super::state::{accel_config_sig, ensure_engine, scripts_sig};

fn sync_running_scripts() {
    let enabled = accel_config_sig().with_untracked(|c| c.0.enable_script_injection);
    let scripts = scripts_sig().get_untracked().0;
    ensure_engine().update_scripts(enabled, scripts);
}

pub fn set_global_script_injection(enabled: bool) {
    accel_config_sig().update(|c| c.0.enable_script_injection = enabled);
    sync_running_scripts();
    persist_prefs();
    notices().notify_info(if enabled {
        "已开启全局脚本注入（刷新 Steam 页面即可生效）"
    } else {
        "已关闭全局脚本注入"
    });
}

pub fn toggle_script(id: &str, enabled: bool) {
    let target = id.to_owned();
    scripts_sig().update(|list| {
        if let Some(script) = list.0.iter_mut().find(|s| s.id == target) {
            script.enabled = enabled;
        }
    });
    sync_running_scripts();
    persist_prefs();
}

pub fn save_script_from_source_with_name(
    source: &str,
    custom_name: Option<&str>,
    existing_id: Option<String>,
    built_in: bool,
) -> Result<(), String> {
    let targets_builtin = built_in
        || existing_id.as_deref().is_some_and(|id| {
            scripts_sig()
                .with_untracked(|list| list.0.iter().any(|s| s.id == id && s.built_in))
        });
    if targets_builtin {
        return Err("内置预设脚本仅支持只读预览；如需自定义修改，请复制源码后新建脚本".to_owned());
    }

    let effective_source = match custom_name {
        Some(name) if !name.trim().is_empty() => apply_custom_name_to_source(source, name),
        _ => source.to_string(),
    };
    let mut parsed = parse_userscript(&effective_source, existing_id.clone(), false)?;
    let mut updated = false;
    scripts_sig().update(|list| {
        if let Some(id) = existing_id.as_deref()
            && let Some(slot) = list.0.iter_mut().find(|s| s.id == id)
        {
            parsed.enabled = slot.enabled;
            *slot = parsed.clone();
            updated = true;
            return;
        }
        if let Some(slot) = list.0.iter_mut().find(|s| s.id == parsed.id) {
            parsed.enabled = slot.enabled;
            *slot = parsed.clone();
            updated = true;
        } else {
            list.0.push(parsed.clone());
        }
    });
    sync_running_scripts();
    persist_prefs();
    notices().notify_ok(if updated {
        format!("已更新脚本：{}", parsed.name)
    } else {
        format!("已添加脚本：{}", parsed.name)
    });
    Ok(())
}

pub fn delete_script(id: &str) {
    let target = id.to_owned();
    scripts_sig().update(|list| {
        list.0.retain(|s| !(s.id == target && !s.built_in));
    });
    sync_running_scripts();
    persist_prefs();
    notices().notify_info("已删除自定义脚本");
}
