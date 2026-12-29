//! Lightweight native Steam game-idling worker for Baozi.
//!
//! Connects directly to the locally running Steam desktop client through the
//! user's own already-installed `steamclient64.dll` (`ISteamClient` IPC pipe)
//! with `SteamAppId` / `SteamGameId` set — no game download, no ASF, no .NET,
//! and no bundled proprietary Valve binaries.
//!
//! Protocol:
//! - Args: `baozi-idler <app_id> [steam_dir]`
//! - Prints `READY <app_id>` to stdout once connected to Steam's global user pipe.
//! - Prints `ERR <reason>` to stderr and exits non-zero if Steam is not running
//!   or not logged in.
//! - Keeps the pipe alive until stdin closes (EOF) or receives `quit`, then
//!   cleanly releases the Steam user & pipe before exiting.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::io::{self, BufRead, Write};

#[cfg(target_os = "windows")]
mod win_steam {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetDefaultDllDirectories(directory_flags: u32) -> i32;
        fn LoadLibraryExW(
            lp_lib_file_name: *const u16,
            h_file: *mut c_void,
            dw_flags: u32,
        ) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
    }

    type CreateInterfaceFn = unsafe extern "C" fn(*const u8, *mut i32) -> *mut c_void;
    type CreateSteamPipeFn = unsafe extern "system" fn(*mut c_void) -> i32;
    type BReleaseSteamPipeFn = unsafe extern "system" fn(*mut c_void, i32) -> u8;
    type ConnectToGlobalUserFn = unsafe extern "system" fn(*mut c_void, i32) -> i32;
    type ReleaseUserFn = unsafe extern "system" fn(*mut c_void, i32, i32);
    type BGetCallbackFn = unsafe extern "C" fn(i32, *mut RawCallbackMsg) -> u8;
    type FreeLastCallbackFn = unsafe extern "C" fn(i32);

    /// Oversized 8-byte aligned buffer for Steam's `CallbackMsg_t` (24 bytes on Win64).
    #[repr(C, align(8))]
    struct RawCallbackMsg([u8; 64]);

    fn to_wide_null(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub struct SteamClientSession {
        module: *mut c_void,
        client: *mut c_void,
        vtable: *const *const c_void,
        pipe: i32,
        user: i32,
        pump_stop: Arc<AtomicBool>,
        pump_handle: Option<thread::JoinHandle<()>>,
    }

    impl SteamClientSession {
        pub fn connect(steam_dir: Option<&Path>) -> Result<Self, String> {
            let (_dir, dll_path) = locate_steamclient64(steam_dir)?;

            unsafe {
                // Lock default DLL search directories to System32 (never CWD/temp work dir) and
                // load `steamclient64.dll` with sibling dependencies scoped strictly to its own folder.
                let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);

                let dll_wide = to_wide_null(&dll_path);
                let module = LoadLibraryExW(
                    dll_wide.as_ptr(),
                    std::ptr::null_mut(),
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                );
                if module.is_null() {
                    return Err(format!(
                        "无法加载 steamclient64.dll ({})",
                        dll_path.display()
                    ));
                }

                let proc_ptr = GetProcAddress(module, c"CreateInterface".as_ptr().cast::<u8>());
                if proc_ptr.is_null() {
                    let _ = FreeLibrary(module);
                    return Err("steamclient64.dll 缺少 CreateInterface 导出".to_string());
                }
                let create_interface: CreateInterfaceFn = std::mem::transmute(proc_ptr);

                // Verified ISteamClient versions where vtable slots 0/1/2/4 match:
                // 0: CreateSteamPipe, 1: BReleaseSteamPipe, 2: ConnectToGlobalUser, 4: ReleaseUser.
                let versions: &[&[u8]] = &[
                    b"SteamClient021\0",
                    b"SteamClient020\0",
                    b"SteamClient019\0",
                    b"SteamClient018\0",
                    b"SteamClient017\0",
                ];

                let mut client = std::ptr::null_mut();
                for ver in versions {
                    let mut rc = 0i32;
                    let ptr = create_interface(ver.as_ptr(), &mut rc);
                    if !ptr.is_null() {
                        client = ptr;
                        break;
                    }
                }
                if client.is_null() {
                    let _ = FreeLibrary(module);
                    return Err(
                        "未找到兼容的 ISteamClient 接口版本（需 SteamClient017–021），请确认 Steam 客户端版本"
                            .to_string(),
                    );
                }

                let vtable = *(client as *const *const *const c_void);
                if vtable.is_null() {
                    let _ = FreeLibrary(module);
                    return Err("ISteamClient vtable 为空".to_string());
                }

                let create_pipe: CreateSteamPipeFn = std::mem::transmute(*vtable.add(0));
                let release_pipe: BReleaseSteamPipeFn = std::mem::transmute(*vtable.add(1));
                let connect_user: ConnectToGlobalUserFn = std::mem::transmute(*vtable.add(2));

                let pipe = create_pipe(client);
                if pipe == 0 {
                    let _ = FreeLibrary(module);
                    return Err("CreateSteamPipe 失败，请确认本地 Steam 客户端正在运行".to_string());
                }

                let user = connect_user(client, pipe);
                if user == 0 {
                    let _ = release_pipe(client, pipe);
                    let _ = FreeLibrary(module);
                    return Err(
                        "连接本地 Steam 会话失败，请确认 Steam 已启动且已登录账号".to_string()
                    );
                }

                // Periodically drain Steam IPC callbacks so the pipe stays healthy during
                // long multi-game idling sessions.
                let pump_stop = Arc::new(AtomicBool::new(false));
                let get_cb_ptr =
                    GetProcAddress(module, c"Steam_BGetCallback".as_ptr().cast::<u8>());
                let free_cb_ptr =
                    GetProcAddress(module, c"Steam_FreeLastCallback".as_ptr().cast::<u8>());
                let pump_handle = if !get_cb_ptr.is_null() && !free_cb_ptr.is_null() {
                    let get_cb: BGetCallbackFn = std::mem::transmute(get_cb_ptr);
                    let free_cb: FreeLastCallbackFn = std::mem::transmute(free_cb_ptr);
                    let stop_bg = Arc::clone(&pump_stop);
                    thread::Builder::new()
                        .name("baozi-steam-cb".to_string())
                        .spawn(move || {
                            while !stop_bg.load(Ordering::Relaxed) {
                                let mut msg = RawCallbackMsg([0u8; 64]);
                                let mut drained = 0usize;
                                while !stop_bg.load(Ordering::Relaxed) && drained < 32 {
                                    if get_cb(pipe, &mut msg) == 0 {
                                        break;
                                    }
                                    free_cb(pipe);
                                    drained += 1;
                                }
                                for _ in 0..5 {
                                    if stop_bg.load(Ordering::Relaxed) {
                                        break;
                                    }
                                    thread::sleep(Duration::from_millis(100));
                                }
                            }
                        })
                        .ok()
                } else {
                    None
                };

                Ok(Self {
                    module,
                    client,
                    vtable,
                    pipe,
                    user,
                    pump_stop,
                    pump_handle,
                })
            }
        }
    }

    impl Drop for SteamClientSession {
        fn drop(&mut self) {
            self.pump_stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.pump_handle.take() {
                let _ = handle.join();
            }
            unsafe {
                if !self.vtable.is_null() && !self.client.is_null() {
                    let release_pipe: BReleaseSteamPipeFn =
                        std::mem::transmute(*self.vtable.add(1));
                    let release_user: ReleaseUserFn = std::mem::transmute(*self.vtable.add(4));
                    if self.user != 0 {
                        release_user(self.client, self.pipe, self.user);
                    }
                    if self.pipe != 0 {
                        let _ = release_pipe(self.client, self.pipe);
                    }
                }
                if !self.module.is_null() {
                    let _ = FreeLibrary(self.module);
                }
            }
        }
    }

    fn locate_steamclient64(override_dir: Option<&Path>) -> Result<(PathBuf, PathBuf), String> {
        if let Some(raw_dir) = override_dir
            && !raw_dir.as_os_str().is_empty()
        {
            let resolved_dir = if raw_dir.is_file() {
                raw_dir.parent().map(Path::to_path_buf)
            } else {
                Some(raw_dir.to_path_buf())
            };
            let Some(dir) = resolved_dir else {
                return Err(format!("指定的 Steam 路径无效：{}", raw_dir.display()));
            };
            let dll = dir.join("steamclient64.dll");
            if dll.is_file() {
                return Ok((dir, dll));
            }
            return Err(format!(
                "指定的 Steam 路径下未找到 steamclient64.dll：{}",
                dir.display()
            ));
        }

        let candidates = [
            PathBuf::from(r"C:\Program Files (x86)\Steam"),
            PathBuf::from(r"C:\Program Files\Steam"),
            PathBuf::from(r"D:\Steam"),
            PathBuf::from(r"D:\Program Files (x86)\Steam"),
            PathBuf::from(r"E:\Steam"),
        ];

        for dir in candidates {
            let dll = dir.join("steamclient64.dll");
            if dll.is_file() {
                return Ok((dir, dll));
            }
        }
        Err("未找到 Steam 安装目录下的 steamclient64.dll，请在设置中指定 Steam 路径".to_string())
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(app_id) = args
        .get(1)
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&id| id > 0)
    else {
        eprintln!("ERR 缺少有效的 AppID 参数");
        std::process::exit(2);
    };

    // Ensure SteamAppId / SteamGameId are set before loading steamclient64.dll.
    unsafe {
        std::env::set_var("SteamAppId", app_id.to_string());
        std::env::set_var("SteamGameId", app_id.to_string());
    }

    #[cfg(target_os = "windows")]
    {
        let steam_dir = args.get(2).map(std::path::PathBuf::from);
        let _session = match win_steam::SteamClientSession::connect(steam_dir.as_deref()) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("ERR {err}");
                std::process::exit(1);
            }
        };

        println!("READY {app_id}");
        let _ = io::stdout().flush();

        // Block cleanly until parent writes `quit` or closes stdin (including parent crash).
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(text) => {
                    if text.trim().eq_ignore_ascii_case("quit") {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        eprintln!("ERR 原生 Steam 客户端挂卡目前仅支持 Windows 平台");
        std::process::exit(1);
    }
}
