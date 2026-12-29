//! Native local Steam game-idling worker pool (`steamclient64.dll` IPC).
//!
//! Spawns one tiny, windowless worker process per idled `AppID` so Steam
//! registers the game as playing without downloading it, without ASF, and
//! without launching duplicate Baozi GUI windows.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct RunningIdler {
    child: Child,
    stdin: Option<ChildStdin>,
    work_dir: PathBuf,
}

impl RunningIdler {
    fn stop(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"quit\n");
            let _ = stdin.flush();
            drop(stdin);
        }
        for _ in 0..10 {
            if let Ok(Some(_)) = self.child.try_wait() {
                let _ = fs::remove_dir_all(&self.work_dir);
                return;
            }
            thread::sleep(Duration::from_millis(40));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.work_dir);
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

/// Outcome of reconciling desired AppIDs against live idler worker processes.
#[derive(Debug, Default)]
pub struct SyncAppsReport {
    pub started: Vec<u32>,
    pub stopped: Vec<u32>,
    pub failed: Vec<(u32, String)>,
}

/// Manages active lightweight Steam game-idling worker processes.
#[derive(Default)]
pub struct IdlerPool {
    workers: HashMap<u32, RunningIdler>,
}

impl IdlerPool {
    pub fn new() -> Self {
        Self {
            workers: HashMap::new(),
        }
    }

    /// Returns `(alive_ids, newly_exited_ids)` after pruning any dead worker processes.
    pub fn poll_running_app_ids(&mut self) -> (Vec<u32>, Vec<u32>) {
        let mut dead = Vec::new();
        for (&app_id, worker) in &mut self.workers {
            if !worker.is_alive() {
                dead.push(app_id);
            }
        }
        dead.sort_unstable();
        for &app_id in &dead {
            if let Some(mut w) = self.workers.remove(&app_id) {
                let _ = fs::remove_dir_all(&w.work_dir);
                let _ = w.child.wait();
            }
        }
        let mut ids: Vec<u32> = self.workers.keys().copied().collect();
        ids.sort_unstable();
        (ids, dead)
    }

    /// Returns the sorted list of AppIDs whose worker process is still alive.
    pub fn running_app_ids(&mut self) -> Vec<u32> {
        self.poll_running_app_ids().0
    }

    /// Reconciles active worker processes to match `desired_app_ids` without aborting
    /// the whole batch if one app fails transiently. Honors `stop_flag` promptly.
    pub fn sync_apps(
        &mut self,
        desired_app_ids: &[u32],
        steam_dir: Option<&Path>,
        stop_flag: &AtomicBool,
    ) -> Result<SyncAppsReport, String> {
        let desired_set: HashSet<u32> = desired_app_ids.iter().copied().collect();
        let mut report = SyncAppsReport::default();

        // 1. Stop workers no longer desired (or dead)
        let current_ids: Vec<u32> = self.workers.keys().copied().collect();
        for app_id in current_ids {
            let keep = desired_set.contains(&app_id)
                && self
                    .workers
                    .get_mut(&app_id)
                    .is_some_and(RunningIdler::is_alive);
            if !keep && let Some(mut w) = self.workers.remove(&app_id) {
                w.stop();
                report.stopped.push(app_id);
            }
        }

        if desired_app_ids.is_empty() || stop_flag.load(Ordering::Relaxed) {
            return Ok(report);
        }

        // 2. Locate the pure-Rust worker executable
        let worker_exe = resolve_worker_exe()?;
        let effective_steam_dir = detect_active_steam_client_dir(steam_dir);

        // 3. Start missing desired workers with a gentle stagger to keep Steam IPC stable
        let mut spawned_any = false;
        for &app_id in desired_app_ids {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            if self.workers.contains_key(&app_id) {
                continue;
            }
            if spawned_any {
                thread::sleep(Duration::from_millis(120));
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
            }
            spawned_any = true;
            match spawn_idler_worker(
                &worker_exe,
                app_id,
                effective_steam_dir.as_deref(),
                stop_flag,
            ) {
                Ok(worker) => {
                    self.workers.insert(app_id, worker);
                    report.started.push(app_id);
                }
                Err(err) => {
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    report.failed.push((app_id, err));
                }
            }
        }

        Ok(report)
    }

    /// Gracefully stops all active idler workers.
    pub fn stop_all(&mut self) -> Vec<u32> {
        let ids: Vec<u32> = self.workers.keys().copied().collect();
        for (_, mut w) in self.workers.drain() {
            w.stop();
        }
        ids
    }
}

impl Drop for IdlerPool {
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// Resolves the Steam directory containing `steamclient64.dll`, preferring
/// Steam's live `ActiveProcess\SteamClientDll64` registry value on Windows.
fn detect_active_steam_client_dir(fallback: Option<&Path>) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;
        if let Ok(key) =
            RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam\\ActiveProcess")
            && let Ok(dll_str) = key.get_value::<String, _>("SteamClientDll64")
        {
            let p = PathBuf::from(dll_str.trim().replace('/', "\\"));
            if p.exists()
                && let Some(parent) = p.parent()
            {
                return Some(parent.to_path_buf());
            }
        }
    }
    fallback.map(Path::to_path_buf)
}

fn packaged_worker_candidates(exe_dir: &Path, bin_name: &str) -> [PathBuf; 4] {
    [
        // NSH 0.11.0 `windows.assets` (`target/release/baozi-idler.exe`) stages under `<app>\nsh\assets\...`
        exe_dir
            .join("nsh")
            .join("assets")
            .join("target")
            .join("release")
            .join(bin_name),
        exe_dir.join(bin_name),
        exe_dir.join("nsh").join("assets").join(bin_name),
        exe_dir
            .join("assets")
            .join("target")
            .join("release")
            .join(bin_name),
    ]
}

/// Locates the pure-Rust `baozi-idler` binary beside `current_exe()`.
///
/// In debug builds (`nsh run`), also checks Cargo's target directory and builds
/// `baozi-idler` automatically once if needed.
fn resolve_worker_exe() -> Result<PathBuf, String> {
    let bin_name = if cfg!(windows) {
        "baozi-idler.exe"
    } else {
        "baozi-idler"
    };

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for candidate in packaged_worker_candidates(dir, bin_name) {
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }

    #[cfg(debug_assertions)]
    {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        for profile in ["debug", "release"] {
            let candidate = manifest_dir.join("target").join(profile).join(bin_name);
            if candidate.exists() {
                return Ok(candidate);
            }
        }
        let src_path = manifest_dir.join("src").join("bin").join("baozi-idler.rs");
        if src_path.exists() {
            let built = manifest_dir.join("target").join("debug").join(bin_name);
            if let Some(parent) = built.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let mut cmd = Command::new("rustc");
            cmd.args(["--edition", "2024", "-C", "opt-level=2"])
                .arg(&src_path)
                .arg("-o")
                .arg(&built);
            #[cfg(target_os = "windows")]
            cmd.creation_flags(CREATE_NO_WINDOW);
            if let Ok(output) = cmd.output()
                && output.status.success()
                && built.exists()
            {
                return Ok(built);
            }
        }
    }

    Err(format!(
        "未找到纯 Rust 挂卡组件 {bin_name}，请重新安装 Baozi 或确保程序目录文件完整"
    ))
}

fn spawn_idler_worker(
    worker_exe: &Path,
    app_id: u32,
    steam_dir: Option<&Path>,
    stop_flag: &AtomicBool,
) -> Result<RunningIdler, String> {
    let work_dir =
        std::env::temp_dir().join(format!("baozi-idle-{}-{}", std::process::id(), app_id));
    let _ = fs::create_dir_all(&work_dir);
    let _ = fs::write(work_dir.join("steam_appid.txt"), app_id.to_string());

    let mut cmd = Command::new(worker_exe);
    cmd.arg(app_id.to_string());
    if let Some(dir) = steam_dir {
        cmd.arg(dir);
    }
    cmd.current_dir(&work_dir)
        .env("SteamAppId", app_id.to_string())
        .env("SteamGameId", app_id.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动游戏 {app_id} 挂卡进程失败：{e}"))?;

    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let (tx, rx) = mpsc::channel::<Result<(), String>>();

    // Drain stdout and stderr until EOF with bounded line reads so steamclient64.dll writes
    // never stall on a full pipe or grow memory unboundedly.
    const MAX_IDLER_LINE_BYTES: u64 = 8 * 1024;
    if let Some(out) = stdout {
        let tx_out = tx.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(out);
            let mut buf = Vec::new();
            let mut signaled = false;
            loop {
                buf.clear();
                match reader
                    .by_ref()
                    .take(MAX_IDLER_LINE_BYTES)
                    .read_until(b'\n', &mut buf)
                {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf);
                        if !signaled && line.trim().starts_with("READY ") {
                            signaled = true;
                            let _ = tx_out.send(Ok(()));
                        }
                    }
                }
            }
        });
    }
    if let Some(err) = stderr {
        thread::spawn(move || {
            let mut reader = BufReader::new(err);
            let mut buf = Vec::new();
            let mut signaled = false;
            loop {
                buf.clear();
                match reader
                    .by_ref()
                    .take(MAX_IDLER_LINE_BYTES)
                    .read_until(b'\n', &mut buf)
                {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if !signaled {
                            let line = String::from_utf8_lossy(&buf);
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                signaled = true;
                                let msg =
                                    trimmed.strip_prefix("ERR ").unwrap_or(trimmed).to_string();
                                let _ = tx.send(Err(msg));
                            }
                        }
                    }
                }
            }
        });
    }

    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if stop_flag.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_dir_all(&work_dir);
            return Err("挂卡已停止".to_string());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            if let Ok(Some(status)) = child.try_wait() {
                let _ = fs::remove_dir_all(&work_dir);
                return Err(format!(
                    "挂卡进程意外退出（exit {status}），请确认本地 Steam 已登录"
                ));
            }
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_dir_all(&work_dir);
            return Err("连接本地 Steam 客户端超时，请确认 Steam 正在运行且已登录账号".to_string());
        }
        let step = remaining.min(Duration::from_millis(100));
        match rx.recv_timeout(step) {
            Ok(Ok(())) => {
                return Ok(RunningIdler {
                    child,
                    stdin,
                    work_dir,
                });
            }
            Ok(Err(err_msg)) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_dir_all(&work_dir);
                return Err(err_msg);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(status)) = child.try_wait() {
                    let _ = fs::remove_dir_all(&work_dir);
                    return Err(format!(
                        "挂卡进程意外退出（exit {status}），请确认本地 Steam 已登录"
                    ));
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_dir_all(&work_dir);
                return Err("挂卡进程提前关闭输出通道，请确认本地 Steam 已登录".to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_worker_candidates_prioritize_nsh_assets_layout() {
        let dir = Path::new("C:\\Program Files\\Baozi");
        let candidates = packaged_worker_candidates(dir, "baozi-idler.exe");
        assert_eq!(
            candidates[0],
            dir.join("nsh")
                .join("assets")
                .join("target")
                .join("release")
                .join("baozi-idler.exe")
        );
        assert_eq!(candidates[1], dir.join("baozi-idler.exe"));
    }
}
