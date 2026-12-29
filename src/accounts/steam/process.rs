//! Steam process inspection, graceful shutdown, argument parsing, and account switching.

use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use super::env::steam_exe_name;
use super::vdf_ops::{
    update_localconfig_persona_state, update_loginusers_vdf, write_steam_autologin_registry,
};
use super::{PersonaState, SteamAccount, SteamEnvironment};

/// Checks whether `steam.exe` (or `steam` on Unix) is currently running.
pub fn is_steam_running() -> bool {
    #[cfg(target_os = "windows")]
    {
        let output = Command::new(crate::accelerator::elevate::system32_binary("tasklist.exe"))
            .args(["/FI", "IMAGENAME eq steam.exe", "/FO", "CSV", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match output {
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout);
                text.lines().any(|line| {
                    line.trim().split(',').next().is_some_and(|img| {
                        img.trim()
                            .trim_matches('"')
                            .eq_ignore_ascii_case("steam.exe")
                    })
                })
            }
            Err(_) => false,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        Command::new("pgrep")
            .args(["-x", "steam"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}

/// Gracefully shuts down running Steam (`steam.exe -shutdown`), waiting briefly before
/// falling back to force termination if needed.
fn stop_steam_process(steam_exe: &Path) -> Result<(), String> {
    if !is_steam_running() {
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        if steam_exe.exists() {
            let _ = Command::new(steam_exe)
                .arg("-shutdown")
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }

        // Wait up to 5 seconds for graceful shutdown
        for _ in 0..25 {
            thread::sleep(Duration::from_millis(200));
            if !is_steam_running() {
                return Ok(());
            }
        }

        // Fallback to taskkill
        let taskkill = crate::accelerator::elevate::system32_binary("taskkill.exe");
        let status = Command::new(&taskkill)
            .args(["/F", "/IM", "steam.exe"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("结束 Steam 进程失败: {}", e))?;

        let _ = Command::new(&taskkill)
            .args(["/F", "/IM", "steamwebhelper.exe"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        // Brief settle wait so file handles are released
        for _ in 0..10 {
            thread::sleep(Duration::from_millis(150));
            if !is_steam_running() {
                return Ok(());
            }
        }

        if !status.status.success() && is_steam_running() {
            return Err("无法结束正在运行的 Steam 进程，请手动退出 Steam 后重试".to_string());
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if steam_exe.exists() {
            let _ = Command::new(steam_exe).arg("-shutdown").spawn();
        }
        for _ in 0..25 {
            thread::sleep(Duration::from_millis(200));
            if !is_steam_running() {
                return Ok(());
            }
        }
        let _ = Command::new("pkill").args(["-9", "steam"]).output();
    }

    Ok(())
}

/// Splits a shell-style launch arguments string into individual arguments, supporting
/// double-quoted segments.
pub fn parse_launch_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
            }
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            '\\' if in_quotes && chars.peek() == Some(&'"') => {
                chars.next();
                current.push('"');
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

/// Switches the active Steam account to `account` with the desired [`PersonaState`] and
/// extra launch arguments.
///
/// Flow:
/// 1. Gracefully stops running Steam (preventing it from overwriting VDF files on exit).
/// 2. Backs up and updates `config/loginusers.vdf`.
/// 3. Backs up and updates `userdata/<account_id32>/config/localconfig.vdf` (if present).
/// 4. Updates Windows Registry `HKCU\Software\Valve\Steam` (`AutoLoginUser`, `RememberPassword`).
/// 5. Launches `steam.exe` with combined `account.custom_launch_args` + `extra_args`.
pub fn switch_account(
    env: &SteamEnvironment,
    account: &SteamAccount,
    state: PersonaState,
    extra_args: &str,
) -> Result<(), String> {
    let steam_path = env
        .steam_path
        .as_ref()
        .ok_or_else(|| "未检测到 Steam 安装目录，请先在设置中指定路径".to_string())?;
    let steam_exe = env
        .steam_exe
        .clone()
        .unwrap_or_else(|| steam_path.join(steam_exe_name()));

    if !steam_exe.exists() {
        return Err(format!("未找到 Steam 可执行文件: {}", steam_exe.display()));
    }

    // Stop Steam before modifying VDFs so Steam does not overwrite our edits on exit.
    stop_steam_process(&steam_exe)?;

    update_loginusers_vdf(steam_path, &account.steam_id64, state)?;

    if account.account_id32 > 0 {
        let _ = update_localconfig_persona_state(steam_path, account.account_id32, state)?;
    }

    write_steam_autologin_registry(&account.account_name)?;

    let mut args = parse_launch_args(&account.custom_launch_args);
    args.extend(parse_launch_args(extra_args));

    Command::new(&steam_exe)
        .args(&args)
        .spawn()
        .map_err(|e| format!("启动 Steam 失败 ({}): {}", steam_exe.display(), e))?;

    Ok(())
}

/// Clears `AutoLoginUser`, restarts Steam if running, and launches Steam so the user can sign
/// into a new account.
pub fn login_new_account(env: &SteamEnvironment) -> Result<(), String> {
    let steam_path = env
        .steam_path
        .as_ref()
        .ok_or_else(|| "未检测到 Steam 安装目录，请先在设置中指定路径".to_string())?;
    let steam_exe = env
        .steam_exe
        .clone()
        .unwrap_or_else(|| steam_path.join(steam_exe_name()));

    if !steam_exe.exists() {
        return Err(format!("未找到 Steam 可执行文件: {}", steam_exe.display()));
    }

    stop_steam_process(&steam_exe)?;
    write_steam_autologin_registry("")?;

    Command::new(&steam_exe)
        .spawn()
        .map_err(|e| format!("启动 Steam 失败 ({}): {}", steam_exe.display(), e))?;

    Ok(())
}

/// Opens a Steam Community URL inside the locally running Steam desktop client's
/// built-in authenticated browser via `steam://openurl/<url>` so Baozi's local proxy
/// can immediately capture a fresh `steamLoginSecure` session cookie.
pub fn open_steam_community_url(env: &SteamEnvironment, url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("URL 不能为空".to_string());
    }
    let steam_uri = format!("steam://openurl/{trimmed}");

    let steam_exe = env.steam_exe.clone().or_else(|| {
        env.steam_path
            .as_ref()
            .map(|p| p.join(steam_exe_name()))
            .filter(|p| p.exists())
    });

    if let Some(exe) = steam_exe
        && exe.exists()
    {
        let mut cmd = Command::new(&exe);
        cmd.arg(&steam_uri);
        #[cfg(target_os = "windows")]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|e| format!("通过 Steam 打开页面失败 ({}): {e}", exe.display()))?;
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        Command::new(crate::accelerator::elevate::system32_binary("rundll32.exe"))
            .args(["url.dll,FileProtocolHandler", &steam_uri])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("唤起 Steam 协议链接失败：{e}"))?;
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        Command::new("xdg-open")
            .arg(&steam_uri)
            .spawn()
            .map_err(|e| format!("唤起 Steam 协议链接失败：{e}"))?;
        Ok(())
    }
}
