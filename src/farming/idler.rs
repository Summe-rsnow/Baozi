//! Native local Steam game-idling worker pool (`steamclient64.dll` IPC).
//!
//! Spawns one tiny, windowless worker process per idled `AppID` so Steam
//! registers the game as playing without downloading it, without ASF, and
//! without launching duplicate Baozi GUI windows.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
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

/// Embedded minimal 64-bit C# `steamclient64.dll` IPC worker compiled once via
/// Windows' built-in `csc.exe` when running in dev mode (`nsh run`) where the
/// Rust `baozi-idler.exe` sibling binary is not placed next to the runner exe.
#[cfg(target_os = "windows")]
const FALLBACK_CS_IDLER_SOURCE: &str = r#"
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;

internal static class BaoziIdler
{
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool SetDllDirectory(string lpPathName);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr LoadLibrary(string lpFileName);

    [DllImport("kernel32.dll", CharSet = CharSet.Ansi, SetLastError = true)]
    private static extern IntPtr GetProcAddress(IntPtr hModule, string procName);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool FreeLibrary(IntPtr hModule);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate IntPtr CreateInterfaceFn([MarshalAs(UnmanagedType.LPStr)] string name, out int rc);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int CreateSteamPipeFn(IntPtr client);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    [return: MarshalAs(UnmanagedType.I1)]
    private delegate bool BReleaseSteamPipeFn(IntPtr client, int pipe);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int ConnectToGlobalUserFn(IntPtr client, int pipe);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate void ReleaseUserFn(IntPtr client, int pipe, int user);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    [return: MarshalAs(UnmanagedType.I1)]
    private delegate bool BGetCallbackFn(int pipe, IntPtr callbackMsg);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void FreeLastCallbackFn(int pipe);

    private static volatile bool _stopPump;

    private static int Main(string[] args)
    {
        if (args.Length < 1)
        {
            Console.Error.WriteLine("ERR 缺少 AppID 参数");
            return 2;
        }
        uint appId;
        if (!uint.TryParse(args[0], out appId) || appId == 0)
        {
            Console.Error.WriteLine("ERR 无效的 AppID");
            return 2;
        }

        Environment.SetEnvironmentVariable("SteamAppId", appId.ToString());
        Environment.SetEnvironmentVariable("SteamGameId", appId.ToString());

        string steamDir = args.Length >= 2 ? args[1] : "";
        string dllPath = FindSteamClient64(steamDir, out steamDir);
        if (string.IsNullOrEmpty(dllPath))
        {
            Console.Error.WriteLine("ERR 未找到 Steam 安装目录下的 steamclient64.dll");
            return 1;
        }

        SetDllDirectory(steamDir);
        IntPtr mod = LoadLibrary(dllPath);
        if (mod == IntPtr.Zero)
        {
            Console.Error.WriteLine("ERR 无法加载 steamclient64.dll");
            return 1;
        }

        IntPtr proc = GetProcAddress(mod, "CreateInterface");
        if (proc == IntPtr.Zero)
        {
            FreeLibrary(mod);
            Console.Error.WriteLine("ERR steamclient64.dll 缺少 CreateInterface");
            return 1;
        }

        var createInterface = (CreateInterfaceFn)Marshal.GetDelegateForFunctionPointer(proc, typeof(CreateInterfaceFn));
        string[] versions = { "SteamClient021", "SteamClient020", "SteamClient019", "SteamClient018", "SteamClient017", "SteamClient016", "SteamClient015" };
        IntPtr client = IntPtr.Zero;
        foreach (string v in versions)
        {
            int rc;
            client = createInterface(v, out rc);
            if (client != IntPtr.Zero) break;
        }
        if (client == IntPtr.Zero)
        {
            FreeLibrary(mod);
            Console.Error.WriteLine("ERR 无法创建 ISteamClient 接口");
            return 1;
        }

        IntPtr vtable = Marshal.ReadIntPtr(client);
        int ptrSize = IntPtr.Size;
        var createPipe = (CreateSteamPipeFn)Marshal.GetDelegateForFunctionPointer(Marshal.ReadIntPtr(vtable, 0 * ptrSize), typeof(CreateSteamPipeFn));
        var releasePipe = (BReleaseSteamPipeFn)Marshal.GetDelegateForFunctionPointer(Marshal.ReadIntPtr(vtable, 1 * ptrSize), typeof(BReleaseSteamPipeFn));
        var connectUser = (ConnectToGlobalUserFn)Marshal.GetDelegateForFunctionPointer(Marshal.ReadIntPtr(vtable, 2 * ptrSize), typeof(ConnectToGlobalUserFn));
        var releaseUser = (ReleaseUserFn)Marshal.GetDelegateForFunctionPointer(Marshal.ReadIntPtr(vtable, 4 * ptrSize), typeof(ReleaseUserFn));

        int pipe = createPipe(client);
        if (pipe == 0)
        {
            FreeLibrary(mod);
            Console.Error.WriteLine("ERR CreateSteamPipe 失败，请确认本地 Steam 客户端正在运行");
            return 1;
        }

        int user = connectUser(client, pipe);
        if (user == 0)
        {
            releasePipe(client, pipe);
            FreeLibrary(mod);
            Console.Error.WriteLine("ERR 连接本地 Steam 会话失败，请确认 Steam 已启动且已登录账号");
            return 1;
        }

        Console.Out.WriteLine("READY " + appId);
        Console.Out.Flush();

        _stopPump = false;
        Thread pumpThread = null;
        IntPtr getCbProc = GetProcAddress(mod, "Steam_BGetCallback");
        IntPtr freeCbProc = GetProcAddress(mod, "Steam_FreeLastCallback");
        if (getCbProc != IntPtr.Zero && freeCbProc != IntPtr.Zero)
        {
            var getCb = (BGetCallbackFn)Marshal.GetDelegateForFunctionPointer(getCbProc, typeof(BGetCallbackFn));
            var freeCb = (FreeLastCallbackFn)Marshal.GetDelegateForFunctionPointer(freeCbProc, typeof(FreeLastCallbackFn));
            pumpThread = new Thread(() =>
            {
                IntPtr msgBuf = Marshal.AllocHGlobal(64);
                try
                {
                    while (!_stopPump)
                    {
                        try
                        {
                            int drained = 0;
                            while (!_stopPump && drained < 32 && getCb(pipe, msgBuf))
                            {
                                freeCb(pipe);
                                drained++;
                            }
                        }
                        catch { break; }
                        for (int i = 0; i < 5 && !_stopPump; i++)
                        {
                            Thread.Sleep(100);
                        }
                    }
                }
                finally
                {
                    Marshal.FreeHGlobal(msgBuf);
                }
            });
            pumpThread.IsBackground = true;
            pumpThread.Start();
        }

        try
        {
            string line;
            while ((line = Console.In.ReadLine()) != null)
            {
                if (line.Trim().Equals("quit", StringComparison.OrdinalIgnoreCase)) break;
            }
        }
        catch { }
        finally
        {
            _stopPump = true;
            if (pumpThread != null)
            {
                try { pumpThread.Join(1000); } catch { }
            }
            try { releaseUser(client, pipe, user); } catch { }
            try { releasePipe(client, pipe); } catch { }
            try { FreeLibrary(mod); } catch { }
        }
        return 0;
    }

    private static string FindSteamClient64(string overrideDir, out string resolvedDir)
    {
        string[] candidates = {
            overrideDir,
            @"C:\Program Files (x86)\Steam",
            @"C:\Program Files\Steam",
            @"D:\Steam",
            @"D:\Program Files (x86)\Steam",
            @"E:\Steam"
        };
        foreach (string dir in candidates)
        {
            if (string.IsNullOrWhiteSpace(dir)) continue;
            string d = File.Exists(dir) ? Path.GetDirectoryName(dir) : dir;
            if (string.IsNullOrWhiteSpace(d)) continue;
            string dll = Path.Combine(d, "steamclient64.dll");
            if (File.Exists(dll))
            {
                resolvedDir = d;
                return dll;
            }
        }
        resolvedDir = "";
        return "";
    }
}
"#;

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
            if !keep
                && let Some(mut w) = self.workers.remove(&app_id)
            {
                w.stop();
                report.stopped.push(app_id);
            }
        }

        if desired_app_ids.is_empty() || stop_flag.load(Ordering::Relaxed) {
            return Ok(report);
        }

        // 2. Locate or compile the worker executable once
        let worker_exe = resolve_or_build_worker_exe()?;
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

/// Locates the pure-Rust `baozi-idler.exe` beside `current_exe()`, or builds
/// the cached lightweight native C# worker via Windows' built-in `csc.exe`.
fn resolve_or_build_worker_exe() -> Result<PathBuf, String> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(if cfg!(windows) {
            "baozi-idler.exe"
        } else {
            "baozi-idler"
        });
        if sibling.exists() {
            return Ok(sibling);
        }
    }

    #[cfg(target_os = "windows")]
    {
        let cache_dir = worker_cache_dir();
        fs::create_dir_all(&cache_dir)
            .map_err(|e| format!("无法创建挂卡工作目录 ({}): {e}", cache_dir.display()))?;
        let cached_exe = cache_dir.join("baozi-idler-v3.exe");
        if cached_exe.exists() {
            return Ok(cached_exe);
        }
        let _ = fs::remove_file(cache_dir.join("baozi-idler-v1.exe"));
        let _ = fs::remove_file(cache_dir.join("baozi-idler-v2.exe"));

        let csc_candidates = [
            PathBuf::from(r"C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe"),
            PathBuf::from(r"C:\Windows\Microsoft.NET\Framework64\v4.0\csc.exe"),
        ];
        let Some(csc) = csc_candidates.into_iter().find(|p| p.exists()) else {
            return Err(
                "未找到 baozi-idler.exe，且系统缺少 64 位 csc.exe，请使用 cargo build 构建 baozi-idler"
                    .to_string(),
            );
        };

        let cs_path = cache_dir.join("baozi-idler-v3.cs");
        fs::write(&cs_path, FALLBACK_CS_IDLER_SOURCE)
            .map_err(|e| format!("写入挂卡辅助源码失败：{e}"))?;

        let output = Command::new(&csc)
            .args([
                "/nologo",
                "/target:winexe",
                "/platform:x64",
                "/optimize+",
                &format!("/out:{}", cached_exe.display()),
                &cs_path.to_string_lossy(),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("编译本地挂卡进程失败：{e}"))?;

        let _ = fs::remove_file(&cs_path);

        if !output.status.success() || !cached_exe.exists() {
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let detail = if !stdout.is_empty() { stdout } else { stderr };
            return Err(format!("构建本地挂卡辅助程序失败：{detail}"));
        }
        Ok(cached_exe)
    }

    #[cfg(not(target_os = "windows"))]
    {
        Err("原生 Steam 客户端挂卡目前仅支持 Windows 平台".to_string())
    }
}

#[cfg(target_os = "windows")]
fn worker_cache_dir() -> PathBuf {
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
        && !local_app_data.trim().is_empty()
    {
        return PathBuf::from(local_app_data).join("Baozi").join("idler");
    }
    std::env::temp_dir().join("baozi-idler")
}

fn spawn_idler_worker(
    worker_exe: &Path,
    app_id: u32,
    steam_dir: Option<&Path>,
    stop_flag: &AtomicBool,
) -> Result<RunningIdler, String> {
    let work_dir = std::env::temp_dir().join(format!(
        "baozi-idle-{}-{}",
        std::process::id(),
        app_id
    ));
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

    // Drain stdout and stderr until EOF so steamclient64.dll diagnostic writes never
    // stall on a full pipe or encounter broken-pipe errors during long sessions.
    if let Some(out) = stdout {
        let tx_out = tx.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(out);
            let mut line = String::new();
            let mut signaled = false;
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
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
            let mut line = String::new();
            let mut signaled = false;
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if !signaled {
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

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn fallback_cs_idler_compiles_with_windows_csc() {
        let csc_candidates = [
            PathBuf::from(r"C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe"),
            PathBuf::from(r"C:\Windows\Microsoft.NET\Framework64\v4.0\csc.exe"),
        ];
        let Some(csc) = csc_candidates.into_iter().find(|p| p.exists()) else {
            return;
        };

        let temp_dir = std::env::temp_dir().join(format!(
            "baozi-idler-csc-test-{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&temp_dir);
        let cs_path = temp_dir.join("baozi-idler-test.cs");
        let exe_path = temp_dir.join("baozi-idler-test.exe");
        fs::write(&cs_path, FALLBACK_CS_IDLER_SOURCE).expect("write fallback cs source");

        let output = Command::new(&csc)
            .args([
                "/nologo",
                "/target:winexe",
                "/platform:x64",
                "/optimize+",
                &format!("/out:{}", exe_path.display()),
                &cs_path.to_string_lossy(),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .expect("invoke csc.exe");

        let _ = fs::remove_dir_all(&temp_dir);
        assert!(
            output.status.success(),
            "csc.exe failed to compile FALLBACK_CS_IDLER_SOURCE:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
