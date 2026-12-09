//! Steam network accelerator, Root CA, and Hosts/SystemProxy store actions.

use bento::shell::open_directory;
use nsh_core::prelude::*;

use crate::accelerator::{
    ProxyMode, SteamGroupId, cert_dir, cleanup_stale_hosts_on_startup,
    restore_system_hosts_permissions,
};

use super::super::getters::notices;
use super::super::prefs::persist_prefs;
use super::super::state::{
    AccelBusyState, CertStatusState, accel_busy_sig, accel_config_sig, cert_status_sig,
    ensure_engine, proxy_stats_sig, scripts_sig, test_mode_sig,
};
use super::poll_proxy_snapshot;

pub fn toggle_accelerator() {
    if proxy_stats_sig().get_untracked().0.running {
        stop_accelerator();
    } else {
        start_accelerator();
    }
}

pub fn start_accelerator() {
    if accel_busy_sig().get_untracked().0 {
        return;
    }
    let cfg = accel_config_sig().get_untracked().0;
    let scripts = if cfg.enable_script_injection {
        scripts_sig().get_untracked().0
    } else {
        Vec::new()
    };
    let engine = ensure_engine();

    accel_busy_sig().set(AccelBusyState(true));
    spawn(async move {
        let res = blocking(move || engine.start(cfg, scripts))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        accel_busy_sig().set(AccelBusyState(false));
        poll_proxy_snapshot();
        match res {
            Ok(()) => notices().notify_ok("Steam 加速已启动"),
            Err(err) => notices().notify_bad(format!("启动加速失败：{err}")),
        }
    });
}

pub fn stop_accelerator() {
    if accel_busy_sig().get_untracked().0 {
        return;
    }
    let engine = ensure_engine();
    accel_busy_sig().set(AccelBusyState(true));
    spawn(async move {
        let res = blocking(move || engine.stop())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        accel_busy_sig().set(AccelBusyState(false));
        poll_proxy_snapshot();
        match res {
            Ok(()) => notices().notify_info("Steam 加速已停止，网络配置已恢复"),
            Err(err) => notices().notify_bad(format!("停止加速时出现异常：{err}")),
        }
    });
}

pub fn set_proxy_mode(mode: ProxyMode) {
    let was_running = proxy_stats_sig().get_untracked().0.running;
    accel_config_sig().update(|c| c.0.mode = mode);
    persist_prefs();
    let label = match mode {
        ProxyMode::Hosts443 => "Hosts 代理模式",
        ProxyMode::SystemProxy => "系统代理模式",
    };
    if was_running {
        notices().notify_info(format!("已切换至{label}，重启加速后生效"));
    } else {
        notices().notify_info(format!("已切换至{label}"));
    }
}

pub fn toggle_steam_group(group: SteamGroupId, enabled: bool) {
    accel_config_sig().update(|c| c.0.set_group_enabled(group, enabled));
    persist_prefs();
}

pub fn set_all_steam_groups_enabled(enabled: bool) {
    accel_config_sig().update(|c| {
        for rule in &mut c.0.rules {
            rule.enabled = enabled;
        }
    });
    persist_prefs();
}

pub fn refresh_cert_status() {
    if test_mode_sig().get_untracked().0 {
        return;
    }
    let engine = ensure_engine();
    spawn(async move {
        let status = blocking(move || engine.cert_status()).await;
        if let Ok(st) = status {
            cert_status_sig().set(CertStatusState(st));
        }
    });
}

pub fn install_root_ca() {
    if accel_busy_sig().get_untracked().0 {
        return;
    }
    let engine = ensure_engine();
    accel_busy_sig().set(AccelBusyState(true));
    spawn(async move {
        let res = blocking(move || engine.ensure_and_install_ca())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        accel_busy_sig().set(AccelBusyState(false));
        match res {
            Ok(status) => {
                cert_status_sig().set(CertStatusState(status));
                notices().notify_ok("Baozi 根证书已生成并安装到系统受信任根证书库");
            }
            Err(err) => notices().notify_bad(format!("安装根证书失败：{err}")),
        }
    });
}

pub fn uninstall_root_ca() {
    if accel_busy_sig().get_untracked().0 {
        return;
    }
    let engine = ensure_engine();
    accel_busy_sig().set(AccelBusyState(true));
    spawn(async move {
        let engine_for_status = engine.clone();
        let res = blocking(move || engine.uninstall_ca())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        let status = blocking(move || engine_for_status.cert_status()).await.ok();
        accel_busy_sig().set(AccelBusyState(false));
        if let Some(st) = status {
            cert_status_sig().set(CertStatusState(st));
        }
        match res {
            Ok(()) => notices().notify_info("已从系统受信任根证书库卸载 Baozi 根证书"),
            Err(err) => notices().notify_bad(format!("卸载根证书失败：{err}")),
        }
    });
}

pub fn open_cert_directory() {
    let dir = cert_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Err(err) = open_directory(&dir) {
        notices().notify_bad(format!("打开证书目录失败：{err}"));
    }
}

pub fn cleanup_stale_hosts_manual() {
    spawn(async move {
        let res = blocking(cleanup_stale_hosts_on_startup)
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        match res {
            Ok(true) => notices().notify_ok("已清理系统 Hosts 中的 Baozi 残留条目"),
            Ok(false) => notices().notify_info("系统 Hosts 干净，未发现 Baozi 残留条目"),
            Err(err) => notices().notify_bad(format!("清理 Hosts 失败：{err}")),
        }
    });
}

pub fn restore_hosts_permissions_manual() {
    spawn(async move {
        let res = blocking(restore_system_hosts_permissions)
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        match res {
            Ok(()) => notices().notify_ok("已恢复系统 Hosts 文件默认权限"),
            Err(err) => notices().notify_bad(format!("恢复 Hosts 权限失败：{err}")),
        }
    });
}

pub fn update_accel_advanced_settings(
    port: u16,
    doh_url: String,
    enable_http80_redirect: bool,
    auto_start_on_launch: bool,
) -> Result<(), String> {
    if port == 0 {
        return Err("系统代理端口必须位于 1 - 65535 之间".to_owned());
    }
    let trimmed_doh = doh_url.trim().to_owned();
    if trimmed_doh.is_empty() {
        return Err("DoH 解析地址不能为空".to_owned());
    }
    accel_config_sig().update(|c| {
        c.0.system_proxy_port = port;
        c.0.doh_url = trimmed_doh;
        c.0.enable_http80_redirect = enable_http80_redirect;
        c.0.auto_start_on_launch = auto_start_on_launch;
    });
    persist_prefs();
    notices().notify_ok("已保存 Steam 代理高级设置");
    Ok(())
}
