//! The options of nicola-imesync that docs/implementation.md §4 gives for this OS (the command line and the table,
//! with the defaults) are those of its `--help`; `--version` prints the version of the package, and `-h` the same as
//! `--help`. The options of the other OS are checked when the tests run there.

use std::collections::BTreeMap;
use std::process::Command;

const DOC: &str = include_str!("../../../docs/implementation.md");

/// This OS, as §4 names it: the comment above its command line ("# Linux"), and the start of the description of
/// the options of this OS only ("（Linux）…").
const OS: &str = if cfg!(windows) { "Windows" } else { "Linux" };

/// The OS that §4 names at the start of `description` (the row of an option of that OS only).
fn os_of(description: &str) -> Option<&'static str> {
    ["Linux", "Windows"].into_iter().find(|os| description.starts_with(&format!("（{os}）")))
}

/// The options of `--help`, each with its default if it has one ("--port": Some("23800")).
fn help_options() -> BTreeMap<String, Option<String>> {
    let out = Command::new(env!("CARGO_BIN_EXE_nicola-imesync")).arg("--help").output().unwrap();
    let help = String::from_utf8(out.stdout).unwrap();
    let mut options = BTreeMap::new();
    let mut current: Vec<&str> = vec![];
    for line in help.lines() {
        // An option starts a line after two spaces, and its names end at the next two ("  -h, --help   …"); its
        // description may go on in the next lines.
        if let Some(names) = line.strip_prefix("  ").filter(|l| l.starts_with('-')) {
            current = names.split("  ").next().unwrap().split(", ").map(|o| o.split(' ').next().unwrap()).collect();
            for option in &current {
                options.insert(option.to_string(), None);
            }
        }
        if let Some(default) = line.split("(default ").nth(1).map(|d| d.split([')', ';']).next().unwrap()) {
            for option in &current {
                options.insert(option.to_string(), Some(default.to_string()));
            }
        }
    }
    options
}

#[test]
#[cfg_attr(not(any(target_os = "linux", windows)), ignore = "no IME sync on this OS, and no options of it in §4")]
fn docs_list_the_imesync_options() {
    let section = DOC.split("\n## 4. ").nth(1).expect("docs/implementation.md has §4").split("\n## ").next().unwrap();
    let help = help_options();
    let names = |v: &BTreeMap<String, Option<String>>| v.keys().cloned().collect::<Vec<_>>();

    // The command lines, one for each OS under its name: "# Linux", "nicola-imesync [--port <n>] … [--dry-run]".
    let mut os = None;
    let mut line = None;
    for l in section.lines() {
        if let Some(name) = l.strip_prefix("# ") {
            os = Some(name);
        } else if l.starts_with("nicola-imesync [") && os == Some(OS) {
            line = Some(l);
        }
    }
    let line = line.unwrap_or_else(|| panic!("the command line of {OS} in §4"));
    let mut in_line: Vec<String> = line
        .split('[')
        .skip(1)
        .map(|o| o.trim_end_matches([']', ' ']).split(' ').next().unwrap().to_string())
        .collect();
    in_line.sort();
    // Without -h and -V, which only print: the table has them.
    let runs = |o: &String| !matches!(o.as_str(), "-h" | "--help" | "-V" | "--version");
    assert_eq!(in_line, names(&help).into_iter().filter(runs).collect::<Vec<_>>(), "the command line of §4");

    // The table: "| `--port` | … | 23800 |", "| `--on-layer` / `--off-layer` | … | `nicola` / `base` |". Only the
    // rows of options (§4 has other tables), and not those of the other OS.
    let mut table = BTreeMap::new();
    for row in section.lines().filter(|l| l.starts_with("| `-")) {
        let cells: Vec<&str> = row.trim_matches('|').split(" | ").map(str::trim).collect();
        if os_of(cells[1]).is_some_and(|os| os != OS) {
            continue;
        }
        let options: Vec<&str> = cells[0].split('`').skip(1).step_by(2).collect();
        let defaults: Vec<&str> = cells[2].split(" / ").map(|d| d.trim_matches('`')).collect();
        for (i, option) in options.into_iter().enumerate() {
            let default = defaults.get(i).filter(|d| **d != "—").map(|d| d.to_string());
            table.insert(option.to_string(), default);
        }
    }
    assert_eq!(table, help, "the table of §4 (option and default)");
}

#[test]
fn version_is_that_of_the_package() {
    for flag in ["--version", "-V"] {
        let out = Command::new(env!("CARGO_BIN_EXE_nicola-imesync")).arg(flag).output().unwrap();
        assert!(out.status.success(), "{flag}");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("nicola-imesync {}\n", env!("CARGO_PKG_VERSION")));
    }
}

#[test]
fn h_is_the_same_as_help() {
    let run = |flag: &str| Command::new(env!("CARGO_BIN_EXE_nicola-imesync")).arg(flag).output().unwrap();
    let (h, help) = (run("-h"), run("--help"));
    assert!(h.status.success() && help.status.success());
    assert_eq!(h.stdout, help.stdout);
}
