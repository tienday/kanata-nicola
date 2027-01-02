//! Generator tests: the romaji table covers every symbol in the layout, kanata can load every
//! generated form, the virtual key that releases all keys covers them, the prebuilt files in `kbd/` are up to date,
//! the docs name only those files, the settings of the environment file, the versions and options of the build, the
//! symbols that `--unicode-symbols` sends as characters and the thumb keys that `--thumb-tap` sends, `--version` prints
//! the version of the package and `-h` the same as `--help`, and the examples of editing them by hand and of an extra
//! kanata file load.

mod common;
mod repository;

use std::fs;

use nicola_kbdgen::encoder::{romaji, sent_as_unicode, UNSENDABLE};
use nicola_kbdgen::{generate, generate_parts, kanata_key, Encoder, Options, ENV_FILE, RELEASE_ALL};
use nicola_layout::{keycodes, LayoutDef, NICOLA_J};
use repository::{documents, repo};

fn symbols() -> Vec<String> {
    let layout = LayoutDef::parse(NICOLA_J).unwrap();
    let mut v: Vec<String> =
        layout.keys.iter().flat_map(|k| [&k.faces.solo, &k.faces.lthumb, &k.faces.rthumb]).flatten().cloned().collect();
    v.sort();
    v.dedup();
    v
}

#[test]
fn every_layout_symbol_has_an_encoding() {
    for s in symbols() {
        // Some cannot be sent in romaji (OQ-10).
        if !UNSENDABLE.contains(&s.as_str()) {
            assert!(romaji(&s).is_some(), "romaji: no keys for {s}");
        }
    }
}

fn parses(cfg: &str, what: &str) {
    if let Err(e) = common::load(cfg) {
        panic!("{what}: kanata rejected config: {e}\n{cfg}");
    }
}

#[test]
fn generated_configs_parse_in_kanata() {
    let mut overlaid = common::lag_tolerant_layout();
    overlaid.apply_overlay(common::SYMBOLS_OVERLAY).unwrap();
    let layouts = [LayoutDef::parse(NICOLA_J).unwrap(), overlaid];
    for layout in &layouts {
        for encoder in [Encoder::Romaji, Encoder::RomajiUnicodeSymbols, Encoder::Unicode] {
            for start_enabled in [false, true] {
                let opt = Options { encoder, start_enabled, ..Options::default() };
                parses(&generate(layout, &opt).unwrap(), &format!("{encoder:?}"));
            }
        }
        let opts = [
            // IME sync: no toggle keys.
            Options { toggle_key: None, ..Options::default() },
            // CapsLock treated as Ctrl.
            Options { keys_as_ctrl: vec!["KEY_CAPSLOCK".into()], ..Options::default() },
            // A thumb key pressed alone sent.
            Options { thumb_tap: true, ..Options::default() },
        ];
        for opt in &opts {
            parses(&generate(layout, opt).unwrap(), &format!("{opt:?}"));
        }
    }
}

/// In every combination, the virtual key that nicola-imesync taps on Windows when the input is back on its desktop
/// releases each key of `defsrc` and each layer that a thumb key holds, marks the press of each thumb key as used
/// (the mark that a thumb key clears when pressed, so that its release sends no solo tap), and does nothing else.
/// What it does to kanata's state: `release_all_leaves_nothing_of_a_key_held` (sim_vectors.rs).
#[test]
fn release_all_releases_every_key_and_thumb_key() {
    let words = |s: &str, prefix: &str| -> Vec<String> {
        let mut v: Vec<String> = s.split(prefix).skip(1).map(|w| w.split(')').next().unwrap().to_string()).collect();
        v.sort();
        v
    };
    for (what, cfg) in common::combinations() {
        let mut keys = common::defsrc_keys(&cfg);
        keys.sort();
        let vk = cfg.split(&format!("\n  {RELEASE_ALL} (multi\n")).nth(1).expect("the virtual key");
        let vk = vk.split("\n)").next().unwrap();
        let layers = words(&cfg, "(layer-while-held ");
        let marks = words(&cfg, "(on-press release-vkey ");
        assert_eq!(words(vk, "(release-key "), keys, "{what}");
        assert_eq!(words(vk, "(release-layer "), layers, "{what}");
        assert_eq!(words(vk, "(on-press press-vkey "), marks, "{what}");
        assert_eq!(vk.matches('(').count(), keys.len() + layers.len() + marks.len(), "only these: {vk}");
    }
}

/// Romaji ( and ) are named （ and ） in the `.kbd`, like the characters of the number row. They send the same
/// keys (Shift and 8 or 9), so each name is defined once, and kanata takes the configuration (it rejects a name
/// defined twice).
#[test]
fn romaji_parentheses_share_the_definitions_of_the_full_width_ones() {
    let mut layout = LayoutDef::parse(NICOLA_J).unwrap();
    layout.apply_overlay("[keys.KEY_Q]\nrthumb = \"(\"\n[keys.KEY_P]\nrthumb = \")\"").unwrap();
    let cfg = generate(&layout, &Options::default()).unwrap();
    parses(&cfg, "romaji ( and ) with the number row's （ and ）");
    for (cell, definition) in
        [("q (t! shifted q （)", "(t! keys2 （ lsft 8)"), ("p (t! shifted p ）)", "(t! keys2 ） lsft 9)")]
    {
        assert!(cfg.contains(cell), "no {cell}");
        assert_eq!(cfg.matches(definition).count(), 1, "{definition}");
    }
}

/// `--unicode-symbols` changes how the symbols are sent (section 6) and the comments on it, and nothing else: the
/// layers and the characters sent with keys are the same. A symbol missing from the romaji table (※) can then be
/// written in an overlay, and a face written as romaji is still typed. The header says that the file is for Windows:
/// kanata on Linux loads it too, but types the character codes.
#[test]
fn unicode_symbols_change_only_the_sending_of_symbols() {
    let mut layout = LayoutDef::parse(NICOLA_J).unwrap();
    layout.apply_overlay("[keys.KEY_LEFTBRACE]\nsolo = \"→\"\nlthumb = \"zh\"\n").unwrap();
    let mixed = Options { encoder: Encoder::RomajiUnicodeSymbols, ..Options::default() };
    let lines = |opt: &Options| -> Vec<String> {
        let cfg = generate(&layout, opt).unwrap();
        cfg.lines().filter(|l| !l.starts_with(";;")).map(String::from).collect()
    };
    let (keys, unicode) = (lines(&Options::default()), lines(&mixed));
    let only = |a: &[String], b: &[String]| -> Vec<String> { a.iter().filter(|l| !b.contains(l)).cloned().collect() };
    assert_eq!(
        only(&unicode, &keys),
        [
            "(defalias 〜 (unicode 〜))",
            "(defalias 『 (unicode 『))",
            "(defalias 』 (unicode 』))",
            "(defvirtualkeys (t! keys2 zh z h))",
            "(defalias       → (unicode →)  (t! send2 zh z h))",
        ]
    );
    assert!(only(&keys, &unicode).iter().all(|l| l.starts_with("(def")), "{:?}", only(&keys, &unicode));

    layout.apply_overlay("[keys.KEY_APOSTROPHE]\nrthumb = \"※\"\n").unwrap();
    assert!(generate(&layout, &Options::default()).unwrap_err().to_string().contains("not in the romaji table"));
    let cfg = generate(&layout, &mixed).unwrap();
    parses(&cfg, "※ with --unicode-symbols");
    assert!(cfg.contains("\n(defalias ※ (unicode ※))\n"), "{cfg}");
    let sending = cfg.lines().find(|l| l.starts_with(";; 送出:")).expect("the header says how it sends");
    assert!(sending.contains("Windows 用"), "{sending}");
}

/// The docs that list the symbols with z + key romaji, which `--unicode-symbols` sends as characters, list all of
/// them and no other.
#[test]
fn docs_list_the_z_symbols() {
    // In the order of the character codes, as sorted.
    let symbols: Vec<String> = ('\0'..='\u{FFFF}')
        .map(String::from)
        .filter(|c| romaji(c).is_some() && sent_as_unicode(Encoder::RomajiUnicodeSymbols, c))
        .collect();
    for (doc, before, after) in [
        ("docs/design.md", "\n| z＋キーのローマ字で送出する記号 |", "|"),
        ("docs/windows.md", "\nMozc 系の IME で z＋キーのローマ字で入力する記号（", "）"),
    ] {
        let text = fs::read_to_string(repo().join(doc)).unwrap().replace("\r\n", "\n");
        let list = text.split(before).nth(1).unwrap_or_else(|| panic!("{doc}: no {before:?}"));
        let list = list.split(after).next().unwrap();
        let mut listed: Vec<&str> = list.split('`').skip(1).step_by(2).collect();
        listed.sort_unstable();
        assert_eq!(listed, symbols, "{doc}: {list}");
    }
}

/// Of all the keys that can be a thumb key, the ones that send nothing when pressed alone (unless `--thumb-tap`) are
/// those that `--help` and the docs list; any other (Space, Enter and the like) sends itself.
#[test]
fn docs_list_the_thumb_keys_not_sent_alone() {
    let layout = LayoutDef::parse(NICOLA_J).unwrap();
    let (mut sent, mut not_sent) = (vec![], vec![]);
    for name in (0..=u16::from(u8::MAX)).filter_map(keycodes::name_of) {
        let thumbs = Options { thumb_left: name.into(), thumb_right: "KEY_PAUSE".into(), ..Options::default() };
        // A key that cannot be a thumb key (a modifier, a character key) is refused.
        let Ok(cfg) = generate(&layout, &Options { toggle_key: None, ..thumbs }) else { continue };
        let tap = cfg.lines().find(|l| l.starts_with("  lthumb-tap ")).unwrap();
        if tap.ends_with(" () XX break)") {
            not_sent.push(name);
        } else {
            assert!(tap.ends_with(&format!(" () {} break)", kanata_key(name).unwrap())), "{name}: {tap}");
            sent.push(name);
        }
    }
    // In the order of the key codes.
    assert_eq!(not_sent, ["KEY_HENKAN", "KEY_KATAKANAHIRAGANA", "KEY_MUHENKAN"]);
    assert!(["KEY_SPACE", "KEY_ENTER", "KEY_CAPSLOCK"].iter().all(|k| sent.contains(k)), "{sent:?}");

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_nicola-kbdgen")).arg("--help").output().unwrap();
    let help = String::from_utf8(out.stdout).unwrap();
    let option = help.split("\n  --thumb-tap ").nth(1).expect("--help has --thumb-tap");
    assert!(option.lines().next().unwrap().contains("Muhenkan, Henkan or Katakana/Hiragana"), "{option}");
    for (doc, named) in [
        ("docs/design.md", "`NICOLA_THUMB_TAP`"),
        ("docs/implementation.md", "`--thumb-tap`"),
        ("docs/kanata-kbd.md", "`--thumb-tap`"),
        ("docs/settings.md", "| `NICOLA_THUMB_TAP` |"),
    ] {
        let text = fs::read_to_string(repo().join(doc)).unwrap();
        let row = text.lines().find(|l| l.starts_with('|') && l.contains(named)).unwrap_or_else(|| panic!("{doc}"));
        assert!(row.contains("無変換・変換・カタカナ/ひらがな"), "{doc}: {row}");
    }
}

/// A key that an overlay adds without its position is shown by its name alone, in the file and in messages.
#[test]
fn keys_added_without_a_position_are_named_alone() {
    let gen = |overlay: &str| {
        let mut layout = LayoutDef::parse(NICOLA_J).unwrap();
        layout.apply_overlay(overlay).unwrap();
        generate(&layout, &Options::default()).map_err(|e| e.to_string())
    };
    let cfg = gen("[keys.KEY_APOSTROPHE]\nsolo = \"→\"").unwrap();
    parses(&cfg, "a key without a position");
    assert!(cfg.contains("\n;; ': → / 未定義 / 未定義\n"), "{cfg}");
    let err = gen("[keys.KEY_APOSTROPHE]\nsolo = \"［\"").unwrap_err();
    assert!(err.starts_with("KEY_APOSTROPHE solo = \"［\": "), "{err}");
}

/// Input that kanata would reject, or that would break the `.kbd`, is an error of the generator itself.
#[test]
fn generator_rejects_faces_on_special_keys_and_bad_names() {
    let gen = |overlay: &str, opt: &Options| {
        let mut layout = LayoutDef::parse(NICOLA_J).unwrap();
        layout.apply_overlay(overlay).unwrap();
        generate(&layout, opt).map_err(|e| e.to_string())
    };
    let default = Options::default();
    let err = gen("[keys.KEY_HENKAN]\nsolo = \"あ\"", &default).unwrap_err();
    assert!(err.contains("KEY_HENKAN is a thumb key"), "{err}");
    assert!(gen("[keys.KEY_GRAVE]\nsolo = \"あ\"", &default).unwrap_err().contains("toggle key"));
    assert!(gen("[keys.KEY_LEFTSHIFT]\nsolo = \"あ\"", &default).unwrap_err().contains("modifier key"));
    let caps_ctrl = Options { keys_as_ctrl: vec!["KEY_CAPSLOCK".into()], ..Options::default() };
    // A key given as an option: the message names the option, as the mistake may be there.
    let err = gen("[keys.KEY_CAPSLOCK]\nsolo = \"あ\"", &caps_ctrl).unwrap_err();
    assert!(err.contains("treated as Ctrl") && err.contains("--key-as-ctrl"), "{err}");

    // A face that cannot be sent as written: the message names the key and the face.
    let err = gen("[keys.KEY_LEFTBRACE]\nrthumb = \"［\"", &default).unwrap_err();
    assert!(
        err.starts_with("KEY_LEFTBRACE (D11) rthumb = \"［\": \"［\" (U+FF3B) is not in the romaji table"),
        "{err}"
    );
    let err = gen("[keys.KEY_Q]\nsolo = \"*z\"", &default).unwrap_err();
    assert!(err.starts_with("KEY_Q (D01) solo = \"*z\": ") && err.contains("must come last"), "{err}");

    let quoted = Options { include_device_names: vec!["My \"Board\"".into()], ..Options::default() };
    assert!(gen("", &quoted).unwrap_err().contains("double quote"));
    assert!(gen("[meta]\nname = \"a\\nb\"", &default).unwrap_err().contains("control character"));
}

/// A key has one role among the thumb keys, the toggle key and the keys treated as Ctrl. kanata rejects the
/// first overlaps; a thumb or the toggle key treated as Ctrl would let the character keys through, and so would a
/// modifier as a thumb key.
#[test]
fn special_keys_have_one_role() {
    let layout = LayoutDef::parse(NICOLA_J).unwrap();
    let d = Options::default;
    let keys = |k: &[&str]| k.iter().map(|k| k.to_string()).collect::<Vec<_>>();
    let rejected = [
        (
            Options { thumb_right: "KEY_GRAVE".into(), ..d() },
            "KEY_GRAVE is the right thumb key (--thumbs) and the toggle key (--toggle)",
        ),
        (
            Options { thumb_right: "KEY_MUHENKAN".into(), ..d() },
            "KEY_MUHENKAN is the left thumb key (--thumbs) and the right thumb key",
        ),
        (
            Options { toggle_key: Some("KEY_HENKAN".into()), ..d() },
            "KEY_HENKAN is the right thumb key (--thumbs) and the toggle key",
        ),
        (
            Options { keys_as_ctrl: keys(&["KEY_CAPSLOCK", "KEY_MUHENKAN"]), ..d() },
            "KEY_MUHENKAN is the left thumb key (--thumbs) and treated as Ctrl (--key-as-ctrl)",
        ),
        (
            Options { keys_as_ctrl: keys(&["KEY_GRAVE"]), ..d() },
            "KEY_GRAVE is the toggle key (--toggle) and treated as Ctrl",
        ),
        // While a modifier is held, the character keys pass through: a modifier thumb would give no faces.
        (
            Options { thumb_left: "KEY_LEFTSHIFT".into(), ..d() },
            "KEY_LEFTSHIFT is a modifier key, so it cannot be the left thumb key (--thumbs)",
        ),
        (
            Options { thumb_right: "KEY_RIGHTALT".into(), ..d() },
            "KEY_RIGHTALT is a modifier key, so it cannot be the right thumb key (--thumbs)",
        ),
    ];
    for (opt, want) in &rejected {
        let err = generate(&layout, opt).unwrap_err().to_string();
        assert!(err.starts_with(want), "{err}");
    }
    // Allowed, and read by kanata: a key given twice as Ctrl, Ctrl itself as Ctrl, Space as a thumb key, and the
    // Hankaku/Zenkaku key as Ctrl when there is no toggle key (IME sync).
    let allowed = [
        Options { keys_as_ctrl: keys(&["KEY_CAPSLOCK", "KEY_CAPSLOCK", "KEY_LEFTCTRL"]), ..d() },
        Options { thumb_left: "KEY_SPACE".into(), ..d() },
        Options { toggle_key: None, keys_as_ctrl: keys(&["KEY_GRAVE"]), ..d() },
    ];
    for opt in &allowed {
        parses(&generate(&layout, opt).unwrap(), &format!("{opt:?}"));
    }
}

/// The user's own kanata file is read with include at the end (section 7, also in the list of the header);
/// the path is quoted (it may have spaces), and one that would break the string is an error.
#[test]
fn extra_kbd_is_included_at_the_end() {
    let layout = LayoutDef::parse(NICOLA_J).unwrap();
    let include = "(include \"/home/me/my keys.kbd\")";
    let opt = Options { extra_kbd: Some("/home/me/my keys.kbd".into()), ..Options::default() };
    let cfg = generate(&layout, &opt).unwrap();
    assert!(
        cfg.contains(";;   7. 追加の kanata の設定ファイル")
            && cfg.contains(";; ==== 7. 追加の kanata の設定ファイル ===="),
        "{cfg}"
    );
    assert!(cfg.trim_end().ends_with(include), "{cfg}");
    let plain = generate(&layout, &Options::default()).unwrap();
    assert!(!plain.contains("7. 追加の kanata の設定ファイル") && !plain.contains("(include"));
    let quoted = Options { extra_kbd: Some("/a\"b.kbd".into()), ..Options::default() };
    assert!(generate(&layout, &quoted).unwrap_err().to_string().contains("double quote"));
}

/// The example of the user's own kanata file in docs/settings.md §3.2, read with include at the end, gives a config
/// kanata accepts.
#[test]
fn docs_extra_kbd_example_loads() {
    let doc = fs::read_to_string(repo().join("docs/settings.md")).unwrap();
    let section = doc.split("\n### 3.2 ").nth(1).expect("docs/settings.md has §3.2");
    let example = section
        .split("```lisp\n")
        .nth(1)
        .and_then(|b| b.split("```").next())
        .expect("a ```lisp block in docs/settings.md §3.2");
    let layout = LayoutDef::parse(NICOLA_J).unwrap();
    let include = "(include \"/home/me/user-extra.kbd\")";
    let opt = Options { extra_kbd: Some("/home/me/user-extra.kbd".into()), ..Options::default() };
    let cfg = generate(&layout, &opt).unwrap();
    assert!(cfg.contains(include), "{cfg}");
    // With the file in place of the include (kanata's library does not read include from a string).
    parses(&cfg.replace(include, example), "with the extra file of docs/settings.md §3.2");
}

/// The split form is the single form with the environment section moved to its own file.
#[test]
fn split_form_is_the_single_form() {
    let layout = LayoutDef::parse(NICOLA_J).unwrap();
    let parts = generate_parts(&layout, &Options::default()).unwrap();
    let main = parts.main_file();
    let include = format!("(include {ENV_FILE})");
    assert!(main.contains(&include));
    assert!(parts.env_file().contains("(defcfg"));
    assert!(!main.contains("(defcfg"));
    // Inlining that file in place of the include gives a config kanata accepts.
    parses(&main.replace(&include, &parts.env_file()), "inlined split form");
}

/// `kbd/` holds the generated configuration for people who use kanata-nicola without Rust.
/// Regenerate with (--force also rewrites the environment file, `ENV_FILE`):
///   cargo run --release -p nicola-kbdgen -- --split --force -o kbd/nicola.kbd
///   cargo run --release -p nicola-kbdgen -- --overlay layouts/overlays/practical.toml --overlay layouts/overlays/lag-tolerant.toml --split --force -o kbd/nicola-lag-tolerant.kbd
#[test]
fn prebuilt_files_are_up_to_date() {
    let standard = LayoutDef::parse(NICOLA_J).unwrap();
    let lag_tolerant = common::lag_tolerant_layout();
    let opt = Options::default();
    let a = generate_parts(&standard, &opt).unwrap();
    let b = generate_parts(&lag_tolerant, &opt).unwrap();
    let hint = "kbd/ is out of date; regenerate it (see the comment of this test)";
    assert_eq!(a.main_file(), include_str!("../../../kbd/nicola.kbd"), "{hint}");
    assert_eq!(b.main_file(), include_str!("../../../kbd/nicola-lag-tolerant.kbd"), "{hint}");
    let env_file = fs::read_to_string(repo().join("kbd").join(ENV_FILE)).unwrap();
    assert_eq!(a.env_file(), env_file, "{hint}");
    assert_eq!(b.env_file(), a.env_file());
    // Nothing for one OS (kanata's options for one OS start with its name): Windows uses kbd/ as it is
    // (docs/windows.md). The one exception, windows-sync-keystates, kanata reads on Linux too (the simulation
    // tests load it); it is in the environment file, once.
    let sync = "windows-sync-keystates none";
    for (file, syncs) in [(a.main_file(), 0), (b.main_file(), 0), (a.env_file(), 1)] {
        let settings: Vec<&str> = file.lines().map(str::trim).filter(|l| !l.starts_with(";;")).collect();
        assert_eq!(settings.iter().filter(|l| **l == sync).count(), syncs, "{sync}: {file}");
        for os in ["linux-", "windows-", "macos-"] {
            assert!(!settings.iter().any(|l| *l != sync && l.contains(os)), "{os}: {file}");
        }
    }
}

/// The items of docs/kanata-kbd.md §2.1 written with their value (`process-unmapped-keys yes` and so on) are the
/// settings of the `defcfg` that the generator writes by default, in order.
#[test]
fn docs_list_the_settings_of_the_environment_file() {
    let doc = fs::read_to_string(repo().join("docs/kanata-kbd.md")).unwrap();
    let section = doc.split("\n### 2.1 ").nth(1).expect("docs/kanata-kbd.md has §2.1");
    let section = section.split("\n### ").next().unwrap();
    // "| `process-unmapped-keys yes` | …"; the items without a value are not in the default defcfg
    // (linux-dev-names-… come from options or by hand, keys-as-ctrl is a defvar).
    let in_doc: Vec<&str> = section
        .lines()
        .filter_map(|l| l.strip_prefix("| `"))
        .map(|l| l.split('`').next().unwrap())
        .filter(|item| item.contains(' '))
        .collect();
    let env_file = generate_parts(&LayoutDef::parse(NICOLA_J).unwrap(), &Options::default()).unwrap().env_file();
    let defcfg = env_file.split("(defcfg\n").nth(1).unwrap().split("\n)").next().unwrap();
    let generated: Vec<&str> = defcfg.lines().map(str::trim).filter(|l| !l.starts_with(";;")).collect();
    assert_eq!(in_doc, generated, "the items of docs/kanata-kbd.md §2.1");
}

/// The list of sections in the header names the section headings of the file, in order.
#[test]
fn header_lists_the_sections() {
    let layout = LayoutDef::parse(NICOLA_J).unwrap();
    for opt in [Options::default(), Options { extra_kbd: Some("/x.kbd".into()), ..Options::default() }] {
        let cfg = generate(&layout, &opt).unwrap();
        // ";;   1. 環境固有設定      対象にするキーボード…": the name ends at two spaces.
        let listed: Vec<&str> = cfg
            .lines()
            .filter_map(|l| l.strip_prefix(";;   "))
            .filter(|l| l.starts_with(|c: char| c.is_ascii_digit()))
            .map(|l| l.split("  ").next().unwrap())
            .collect();
        let headings: Vec<&str> =
            cfg.lines().filter_map(|l| l.strip_prefix(";; ==== ")?.strip_suffix(" ====")).collect();
        assert_eq!(listed, headings, "{opt:?}");
        assert_eq!(headings.len(), if opt.extra_kbd.is_some() { 7 } else { 6 });
    }
}

/// The patched kanata (platform/linux/kanata/build.sh) is the version that the simulation tests run (the kanata
/// dev-dependency), so that the tests check the kanata that the services run.
#[test]
fn patched_kanata_is_the_tested_version() {
    let build = fs::read_to_string(repo().join("platform/linux/kanata/build.sh")).unwrap();
    let built = build.lines().find_map(|l| l.strip_prefix("version=")).expect("version= in build.sh");
    let cargo = fs::read_to_string(repo().join("crates/nicola-kbdgen/Cargo.toml")).unwrap();
    let tested = cargo
        .lines()
        .find_map(|l| l.strip_prefix("kanata = { version = \"=")?.split('"').next())
        .expect("the kanata dev-dependency in crates/nicola-kbdgen/Cargo.toml");
    assert_eq!(built, tested);
}

/// The documents name the versions of the build: the kanata that build.sh patches (docs/design.md §10.1,
/// platform/linux/kanata/README.md) and the Rust of Cargo.toml (README.md, docs/usage.md §1).
#[test]
fn docs_name_the_kanata_and_rust_versions() {
    let read = |file: &str| fs::read_to_string(repo().join(file)).unwrap();
    let build = read("platform/linux/kanata/build.sh");
    let kanata = build.lines().find_map(|l| l.strip_prefix("version=")).expect("version= in build.sh");
    let cargo = read("Cargo.toml");
    let rust = cargo
        .lines()
        .find_map(|l| l.strip_prefix("rust-version = \"")?.strip_suffix('"'))
        .expect("rust-version in Cargo.toml");
    for (doc, text) in [
        ("docs/design.md", format!("| {kanata}（kanata-nicola が使うバージョン） |")),
        ("docs/design.md", format!("kanata {kanata} には")),
        ("platform/linux/kanata/README.md", format!("| 基にするバージョン | kanata {kanata}（")),
        ("README.md", format!("Rust（{rust} 以降）")),
        ("docs/usage.md", format!("Rust {rust} 以降")),
    ] {
        assert!(read(doc).contains(&text), "{doc} does not have {text:?}");
    }
}

/// The options of the generator in docs/implementation.md §2.1 are those of its --help, and the defaults that the
/// table gives for the thumb keys and the toggle key are the generator's.
#[test]
fn docs_list_the_generator_options() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_nicola-kbdgen")).arg("--help").output().unwrap();
    let help = String::from_utf8(out.stdout).unwrap();
    // An option starts a line after two spaces, and its names end at the next two ("  -h, --help   …").
    let mut in_help: Vec<String> = help
        .lines()
        .filter_map(|l| l.strip_prefix("  ").filter(|l| l.starts_with('-')))
        .flat_map(|l| l.split("  ").next().unwrap().split(", "))
        .map(|o| o.split(' ').next().unwrap().to_string())
        .collect();
    in_help.sort();

    let doc = fs::read_to_string(repo().join("docs/implementation.md")).unwrap();
    let section = doc.split("\n### 2.1 ").nth(1).expect("docs/implementation.md has §2.1");
    let section = section.split("\n### ").next().unwrap();
    // "| `--thumbs <L>:<R>` | … | `KEY_MUHENKAN:KEY_HENKAN` |"; "| `-h`、`--help` | …"
    let rows: Vec<Vec<&str>> =
        section.lines().filter(|l| l.starts_with("| `")).map(|l| l.trim_matches('|').split(" | ").collect()).collect();
    let options = |row: &[&str]| -> Vec<String> {
        row[0].split('`').skip(1).step_by(2).map(|o| o.split(' ').next().unwrap().to_string()).collect()
    };
    let mut in_doc: Vec<String> = rows.iter().flat_map(|r| options(r)).collect();
    in_doc.sort();
    assert_eq!(in_doc, in_help, "the options of docs/implementation.md §2.1");

    let default = |option: &str| rows.iter().find(|r| options(r)[0] == option).map(|r| r[2].trim()).unwrap();
    let d = Options::default();
    let thumbs = default("--thumbs");
    assert!(thumbs.contains(&format!("`{}:{}`", d.thumb_left, d.thumb_right)), "--thumbs: {thumbs}");
    let toggle = default("--toggle");
    assert!(toggle.contains(&format!("`{}`", d.toggle_key.as_deref().unwrap())), "--toggle: {toggle}");
}

#[test]
fn version_is_that_of_the_package() {
    for flag in ["--version", "-V"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_nicola-kbdgen")).arg(flag).output().unwrap();
        assert!(out.status.success(), "{flag}");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("nicola-kbdgen {}\n", env!("CARGO_PKG_VERSION")));
    }
}

#[test]
fn h_is_the_same_as_help() {
    let run = |flag: &str| std::process::Command::new(env!("CARGO_BIN_EXE_nicola-kbdgen")).arg(flag).output().unwrap();
    let (h, help) = (run("-h"), run("--help"));
    assert!(h.status.success() && help.status.success());
    assert_eq!(h.stdout, help.stdout);
}

/// The documents (every `.md` file) name only the files of `kbd/` as `.kbd` files, so that a renamed file of `kbd/`
/// (such as `ENV_FILE`) leaves no old name in them. The code takes the names from the generator.
#[test]
fn docs_name_the_kbd_files_that_exist() {
    let mut known: Vec<String> =
        fs::read_dir(repo().join("kbd")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    // The example name of the user's own file (NICOLA_EXTRA_KBD in platform/linux/config.env.example).
    known.push("user-extra.kbd".into());
    let mut unknown = vec![];
    for doc in documents() {
        for (i, line) in fs::read_to_string(repo().join(&doc)).unwrap().lines().enumerate() {
            // A name is the run of name characters before ".kbd" (the part after the last "/" of a path).
            for (at, _) in line.match_indices(".kbd") {
                let after = line[at + 4..].chars().next();
                let len =
                    line[..at].chars().rev().take_while(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).count();
                let start = at - len; // ASCII, one byte each
                let name = &line[start..at + 4];
                if name != ".kbd"
                    && !after.is_some_and(|c| c.is_ascii_alphanumeric())
                    && !known.iter().any(|k| k == name)
                {
                    unknown.push(format!("{doc}:{}: {name}", i + 1));
                }
            }
        }
    }
    assert!(unknown.is_empty(), "no such file in kbd/ (renamed?):\n{}", unknown.join("\n"));
}

/// The examples of editing by hand in docs/kanata-kbd.md §2.2 (another character in a cell, the definitions of a
/// new character and of a romaji face), applied to `kbd/nicola.kbd`, give a config kanata accepts, and the cell
/// gives the new character.
#[test]
fn docs_editing_examples_of_the_kbd_guide_load() {
    let doc = fs::read_to_string(repo().join("docs/kanata-kbd.md")).unwrap();
    let section = doc.split("\n### 2.2 ").nth(1).expect("docs/kanata-kbd.md has §2.2");
    let section = section.split("\n### ").next().unwrap();
    let mut cell = None;
    let mut definitions = vec![];
    let mut in_code = false;
    // The code blocks are in the steps, indented.
    for line in section.lines().map(str::trim_start) {
        if line.starts_with("```") {
            in_code = !in_code;
        } else if in_code {
            // The cell as "before → after", and the definitions of the new character.
            if let Some((before, after)) = line.split_once('→') {
                cell = Some((before.trim(), after.trim()));
            } else if line.starts_with("(def") {
                definitions.push(line.to_string());
            }
        } else {
            // The character with Shift is in the text, as the two templates to place.
            for span in line.split('`').skip(1).step_by(2) {
                if span.starts_with("(t! keys") {
                    definitions.push(format!("(defvirtualkeys {span})"));
                } else if span.starts_with("(t! send") {
                    definitions.push(format!("(defalias {span})"));
                }
            }
        }
    }
    let (before, after) = cell.expect("a cell as before → after");
    assert_eq!(definitions.len(), 4, "{definitions:?}");
    let main = include_str!("../../../kbd/nicola.kbd");
    assert_eq!(main.matches(before).count(), 1, "{before}");
    let env_file = fs::read_to_string(repo().join("kbd").join(ENV_FILE)).unwrap();
    // The include inlined (kanata's library does not read include from a string); the definitions at the end, in
    // section 6.
    let cfg = format!(
        "{}\n{}\n",
        main.replace(before, after).replace(&format!("(include {ENV_FILE})"), &env_file),
        definitions.join("\n")
    );
    parses(&cfg, "kbd/nicola.kbd with the edits of docs/kanata-kbd.md §2.2");
    assert_eq!(common::presses(&cfg, "layer:nicola@0 d:COMMA@10 u:COMMA@40"), ["X", "T", "U"], "{after}");
}

/// The example of docs/windows.md §5.1 (the definitions of a symbol, and the line that replaces them), applied to
/// `kbd/nicola.kbd`, gives the definition that `--unicode-symbols` writes.
#[test]
fn docs_unicode_example_of_the_windows_guide_is_what_the_option_writes() {
    let doc = fs::read_to_string(repo().join("docs/windows.md")).unwrap().replace("\r\n", "\n");
    let section = doc.split("\n### 5.1 ").nth(1).expect("docs/windows.md has §5.1");
    let section = section.split("\n### ").next().unwrap();
    let blocks: Vec<&str> =
        section.split("```lisp\n").skip(1).map(|block| block.split("```").next().unwrap()).collect();
    let [before, after] = blocks[..] else { panic!("the definitions before and after: {blocks:?}") };
    let main = include_str!("../../../kbd/nicola.kbd").replace("\r\n", "\n");
    assert_eq!(main.matches(before).count(), 1, "{before}");
    let opt = Options { encoder: Encoder::RomajiUnicodeSymbols, ..Options::default() };
    let with_option = generate(&LayoutDef::parse(NICOLA_J).unwrap(), &opt).unwrap();
    assert_eq!(with_option.matches(after).count(), 1, "{after}");
    let env_file = fs::read_to_string(repo().join("kbd").join(ENV_FILE)).unwrap();
    let cfg = main.replace(before, after).replace(&format!("(include {ENV_FILE})"), &env_file);
    parses(&cfg, "kbd/nicola.kbd with the edit of docs/windows.md §5.1");
}

/// The edit that docs/kanata-kbd.md §2 gives for a thumb key pressed alone (on the lines of `lthumb-tap` and
/// `rthumb-tap`), applied to `kbd/nicola.kbd`, gives the definitions that `--thumb-tap` writes.
#[test]
fn docs_edit_for_a_thumb_key_alone_is_what_the_option_writes() {
    let doc = fs::read_to_string(repo().join("docs/kanata-kbd.md")).unwrap();
    let row = doc.lines().find(|l| l.contains("`lthumb-tap`")).expect("docs/kanata-kbd.md names lthumb-tap");
    let codes: Vec<&str> = row.split('`').skip(1).step_by(2).collect();
    let [left, right, before, left_key, right_key] = codes[..] else { panic!("{codes:?}") };
    let edited: Vec<String> = include_str!("../../../kbd/nicola.kbd")
        .lines()
        .map(|l| match l.split_whitespace().next() {
            Some(name) if name == left => l.replace(before, left_key),
            Some(name) if name == right => l.replace(before, right_key),
            _ => l.to_string(),
        })
        .collect();
    let opt = Options { thumb_tap: true, ..Options::default() };
    let with_option = generate_parts(&LayoutDef::parse(NICOLA_J).unwrap(), &opt).unwrap().main_file();
    assert_eq!(edited, with_option.lines().collect::<Vec<_>>());
}
