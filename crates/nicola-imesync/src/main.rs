//! `nicola-imesync` — makes the NICOLA layer follow the actual IME state (docs/design.md, IME sync; OQ-05).
//!
//! Runs in the user session, reads the IME state, and sends layer changes to the kanata TCP port. How it reads the
//! state depends on the system (docs/design.md, the implementation of IME sync for each OS): fcitx5 over D-Bus on
//! Linux (`linux.rs`), the IME of the focused window on Windows (`windows.rs`).
//!
//! Options: see [`usage`] (`--help`).
//!
//! # Structure
//!
//! This file is the entry point: it reads the options common to every OS, and leaves the rest to the module of the
//! OS. The OS is chosen at build time: `cfg` takes in the module of one OS, which this file calls `os` (a strategy
//! chosen at build time, as the standard library chooses its code for each system).
//!
//! | File                | Part                                                          | Built for               |
//! |---------------------|---------------------------------------------------------------|-------------------------|
//! | `main.rs`           | the entry point: the common options, the help, the log macros | every OS                |
//! | `linux.rs`          | the loop of Linux: reads fcitx5, sends to kanata              | Linux                   |
//! | `windows.rs`        | the loop of Windows: reads the IME, sends to kanata           | Windows                 |
//! | `kanata.rs`         | the connection to kanata and its log, for both loops          | every OS                |
//! | `imm.rs`            | the decisions on the IME state of Windows; calls no Win32     | every OS, for its tests |
//! | the stub `os` below | other systems (a null object): its `run` returns an error     | the other OSes          |
//!
//! ## The module of each OS
//!
//! Each has four items, with the same signatures (the stub is the smallest form). Only a build for that OS checks
//! them, so a change to one of them is made in all the modules.
//!
//! - `Opts`: the options of that OS, with `Default` (the field `os` of [`Opts`]).
//! - `usage`: the lines of those options in the help ([`usage`]).
//! - `parse_option`: takes an argument if it is an option of that OS. [`parse_args`] gives it each argument that is
//!   not a common option; one that it does not take is an error.
//! - `run`: the rest of the work, once the options are read.
//!
//! ## Why it is divided so
//!
//! 1. **Each OS has its own loop**, not a common one that calls the OS. The loops differ in what makes them read
//!    (the signals of fcitx5, and a slow timer just in case; a timer, and events of windows and desktops) and in
//!    what they send:
//!    - On Linux, kanata switches its layer only when told to ([`Kanata::sync`](kanata::Kanata::sync)).
//!    - On Windows, the NICOLA toggle key stays: kanata is sent the layer when the IME state changes, and is
//!      corrected when the IME does not follow the key ([`imm::Follow`]).
//! 2. **The decisions on the IME state are kept apart from the calls to the OS** (a functional core and an
//!    imperative shell), so that they can be tested apart:
//!    - On Windows, `windows.rs` reads the IME state with Win32, and [`imm`] decides what to send for it. `imm.rs`
//!      calls no Win32, so its tests run on every OS. Whether the input is back on this desktop (`DesktopReturn`)
//!      is not on the IME state: it is decided in `windows.rs`, and its test runs on Windows only.
//!    - On Linux, the decisions are functions in `linux.rs`, tested there: some of them take the types of the D-Bus
//!      library.
//! 3. **No trait for the module of an OS.** It would not check the module of another OS sooner, as that module is
//!    not built either way, and it would add code.
//!
//! ## Other differences between the OSes
//!
//! Each is under `cfg` where it is:
//!
//! - this file: the console of Windows and the time in the log (`windows_subsystem`, `attach_console`, `log_time`)
//! - `kanata.rs`, and `imm` in this file: what only one OS uses is marked `allow(dead_code)` for the other
//! - Cargo.toml: the dependencies of each OS
//! - tests/docs.rs: the OS whose options are compared with docs/implementation.md

// No console window of its own when started from a task or Explorer (see windows::attach_console).
#![cfg_attr(windows, windows_subsystem = "windows")]

/// Writes a line to the log (stdout). On Windows, it starts with the local time: there is no journal to add it.
macro_rules! log {
    ($($arg:tt)*) => {
        println!("{}{}", $crate::log_time(), format_args!($($arg)*))
    };
}

/// Writes a line about an error to the log (stderr), as [`log!`] does.
macro_rules! log_err {
    ($($arg:tt)*) => {
        eprintln!("{}{}", $crate::log_time(), format_args!($($arg)*))
    };
}

// Used on Windows; built on every OS so that its tests run on every OS.
#[cfg_attr(not(windows), allow(dead_code))]
mod imm;
mod kanata;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as os;
#[cfg(windows)]
use windows as os;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

// Defaults of the options (the help shows them from here). Those of one OS are in its module.
const DEFAULT_PORT: u16 = 23800;
const DEFAULT_ON_LAYER: &str = "nicola";
const DEFAULT_OFF_LAYER: &str = "base";

/// `nicola-imesync <version>`: printed by `--version` and logged at the start.
const VERSION_LINE: &str = concat!("nicola-imesync ", env!("CARGO_PKG_VERSION"));

/// The help. Each OS gives the lines of its options with their indent: no line continuation (`\` at the end of a
/// line) before the first one, which would drop it.
fn usage() -> String {
    format!(
        "\
usage: nicola-imesync [options]
  Start kanata beforehand with `kanata -c <config> -p 127.0.0.1:<port>`.

options:
  --port <n>          kanata TCP port (default {DEFAULT_PORT})
{os}  --on-layer <name>   layer when ON (default {DEFAULT_ON_LAYER})
  --off-layer <name>  layer when OFF (default {DEFAULT_OFF_LAYER})
  --dry-run           do not send to kanata; only print state changes
  -h, --help          show this help
  -V, --version       show the version
",
        os = os::usage()
    )
}

struct Opts {
    port: u16,
    on_layer: String,
    off_layer: String,
    dry_run: bool,
    /// The options of this OS.
    os: os::Opts,
}

fn parse_args() -> Res<Opts> {
    let mut o = Opts {
        port: DEFAULT_PORT,
        on_layer: DEFAULT_ON_LAYER.into(),
        off_layer: DEFAULT_OFF_LAYER.into(),
        dry_run: false,
        os: os::Opts::default(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--port" => o.port = val()?.parse().map_err(|e| format!("--port: {e}"))?,
            "--on-layer" => o.on_layer = layer_name(&a, val()?)?,
            "--off-layer" => o.off_layer = layer_name(&a, val()?)?,
            "--dry-run" => o.dry_run = true,
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("{VERSION_LINE}");
                std::process::exit(0);
            }
            _ => {
                if !os::parse_option(&mut o.os, &a, &mut val)? {
                    return Err(format!("unknown argument {a}").into());
                }
            }
        }
    }
    Ok(o)
}

/// A layer name given with `flag`. It goes into a JSON string to kanata as it is, so it cannot have what would
/// need escaping there (nor can a kanata layer name).
fn layer_name(flag: &str, name: String) -> Res<String> {
    if name.is_empty() || name.chars().any(|c| c == '"' || c == '\\' || c.is_control()) {
        return Err(format!("{flag}: not a layer name: {name:?}").into());
    }
    Ok(name)
}

/// What a line of the log starts with ([`log!`]): the local time on Windows, nothing elsewhere (the journal adds it).
#[cfg(windows)]
use windows::local_time as log_time;
#[cfg(not(windows))]
fn log_time() -> &'static str {
    ""
}

fn main() {
    #[cfg(windows)]
    windows::attach_console();
    if let Err(e) = run() {
        log_err!("nicola-imesync: {e}");
        std::process::exit(1);
    }
}

fn run() -> Res<()> {
    let o = parse_args()?;
    // Which version runs, for the log (journalctl, systemctl status on Linux).
    log!("{VERSION_LINE}");
    os::run(&o)
}

/// Other systems: there is no way to read the IME state here yet.
#[cfg(not(any(target_os = "linux", windows)))]
mod os {
    #[derive(Default)]
    pub struct Opts;

    pub fn usage() -> String {
        String::new()
    }

    pub fn parse_option(_: &mut Opts, _: &str, _: &mut dyn FnMut() -> Result<String, String>) -> crate::Res<bool> {
        Ok(false)
    }

    pub fn run(_: &crate::Opts) -> crate::Res<()> {
        Err("reads the IME state on Linux (fcitx5) and Windows only".into())
    }
}

#[cfg(test)]
mod tests {
    use super::layer_name;

    #[test]
    fn layer_names_go_into_json_as_they_are() {
        assert_eq!(layer_name("--on-layer", "nicola".into()).unwrap(), "nicola");
        for bad in ["", "a\"b", "a\\b", "a\nb"] {
            assert!(layer_name("--on-layer", bad.into()).is_err(), "{bad:?}");
        }
    }
}
