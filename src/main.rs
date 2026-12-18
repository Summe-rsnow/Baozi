//! Runs Baozi directly on the machine's native desktop backend.
//!
//! When invoked with `--baozi-elevated ...` (on-demand Windows UAC elevation helper
//! for Hosts file updates or Root CA trust-store installation), executes headlessly
//! and exits with the helper's status code without launching a UI window.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(target_os = "windows")]
fn main() -> impl std::process::Termination {
    let args: Vec<String> = std::env::args().collect();
    if let Some(code) = nsh_app_baozi::accelerator::run_elevated_helper(&args) {
        std::process::exit(code);
    }

    env_logger::init();
    platform::run_app(
        platform::AppSource::Rust(platform::Root::of::<nsh_app_baozi::App>()),
        platform::AppOptions {
            title: "Baozi".to_owned(),
            app_id: "com.xcmm.baozi".to_owned(),
            single_instance: true,
            size: (1040, 680),
            ..Default::default()
        },
    )
}

#[cfg(not(target_os = "windows"))]
compile_error!("Baozi desktop binary targets Windows.");
