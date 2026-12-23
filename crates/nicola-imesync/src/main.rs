//! `nicola-imesync` — makes the NICOLA layer follow the actual IME state (docs/design.md, IME sync; OQ-05).
//!
//! Runs in the user session, reads the IME state, and sends layer changes to the kanata TCP port. How it reads the
//! state depends on the system (docs/design.md, the implementation of IME sync for each OS): fcitx5 over D-Bus on
//! Linux (`linux.rs`), the IME of the focused window on Windows (`windows.rs`). The options, the connection to
//! kanata ([`kanata`]) and the log are common.
//!
//! Options: see [`usage`] (`--help`).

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
