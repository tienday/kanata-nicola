//! `nicola-e2e` — E2E test over the real device path (docs/implementation.md, tests): see `linux.rs`.
//!
//! Linux only: it drives kanata with a virtual keyboard (uinput) and reads kanata's output device (evdev). On other
//! systems it builds (so that the whole workspace builds and its tests run) and only says so.

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("nicola-e2e: runs on Linux only (uinput and evdev)");
    std::process::ExitCode::FAILURE
}
