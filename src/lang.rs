//! The language of what Shifu says to people and to agents, and the one place its precedence is written down.
//!
//! **The setting.** One stored choice, "Follow the Mac", English or 中文: `language` in the desktop app's home
//! (`~/.shifu/app/settings.json`), `"en"` or `"zh"`; no key (or `"system"`) follows the Mac. The app's menu
//! (Shifu → Language) and its Appearance panel write it (`save_choice`). The app also records the Mac's language in
//! `<home>/system-language` at every launch, so the CLI and the hooks run inside agents know it without asking.
//!
//! **The CLI** (`english`: its messages, `status` / `tell` / `ask` / `reply` / `read`, and the guidance new
//! conversations get) takes the first of these that is set:
//! 1. `language` in its own home's settings.json (`SHIFU_HOME`, else `~/.shifu`), a choice made for that home alone;
//! 2. `language` in the app's home, when the CLI is not already running in it and its home is the person's own
//!    (`SHIFU_HOME` unset, or `~/.shifu`): the terminal workbench follows the choice made in the app's menu;
//! 3. the Mac's language the app recorded (`system-language`), in its own home, then in the app's;
//! 4. for the person's own homes only (`~/.shifu`, `~/.shifu/app`), the Mac's language read directly (`mac_language`):
//!    a newcomer's first `shifu` commands, before the app has ever run, speak the Mac's language;
//! 5. Chinese. Nothing set in any other home (every test home, a home set up on purpose elsewhere) stays Chinese,
//!    so a locale exported in a test's shell does not change what the tests expect; unit tests are always Chinese.
//!
//! Agents started by the app run with `SHIFU_HOME=~/.shifu/app`, so their hooks read the app's choice at step 1.
//! The language is decided once per process: a new conversation gets the guidance in the language chosen when it
//! starts, and a running remote gateway (remote/, which uses `english`) keeps its language until it restarts.
//!
//! **The app window, its menu bar and its notifications** (`ui_chinese` in app/src-tauri/src/main.rs) take the
//! choice in the app's home, else the Mac's preferred language; decided at launch, so a change applies when the app
//! restarts (it offers to). Only what people read changes: JSON and protocol output stays the same in any language.

use serde_json::Value;
use std::path::Path;

/// The file the app records the Mac's language in: its own, so settings.json is never rewritten for it.
pub const SYSTEM_LANGUAGE_FILE: &str = "system-language";

/// English for a language tag like `en-US`, Chinese for `zh…`; `None` for an empty or missing one.
fn english_tag(tag: &str) -> Option<bool> {
    let tag = tag.trim();
    (!tag.is_empty()).then(|| !tag.to_lowercase().starts_with("zh"))
}

/// The person's own choice in a settings.json text; `None` when it names none (or says to follow the Mac).
pub fn english_in(settings: &str) -> Option<bool> {
    let v: Value = serde_json::from_str(settings).ok()?;
    v["language"].as_str().filter(|tag| !matches!(tag.trim(), "system" | "mac" | "auto")).and_then(english_tag)
}

/// The stored language choice: follow the Mac, or a fixed language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Mac,
    English,
    Chinese,
}

impl Choice {
    /// `"system"`, `"en"` or `"zh"`: how the app's page and menu name it.
    pub fn as_str(self) -> &'static str {
        match self {
            Choice::Mac => "system",
            Choice::English => "en",
            Choice::Chinese => "zh",
        }
    }

    pub fn parse(text: &str) -> Option<Choice> {
        match text {
            "system" => Some(Choice::Mac),
            "en" => Some(Choice::English),
            "zh" => Some(Choice::Chinese),
            _ => None,
        }
    }

    /// English, Chinese, or `None` to follow the Mac.
    pub fn english(self) -> Option<bool> {
        match self {
            Choice::Mac => None,
            Choice::English => Some(true),
            Choice::Chinese => Some(false),
        }
    }
}

/// The choice saved in `home`'s settings.json; a missing or unreadable file follows the Mac.
pub fn choice_in(home: &Path) -> Choice {
    match chosen(home) {
        Some(true) => Choice::English,
        Some(false) => Choice::Chinese,
        None => Choice::Mac,
    }
}

/// Saves the choice in `home`'s settings.json, keeping its other keys; following the Mac takes the key out.
pub fn save_choice(home: &Path, choice: Choice) -> Result<(), String> {
    let path = home.join("settings.json");
    match choice {
        Choice::Mac => crate::launch::remove_setting_in(&path, "language"),
        Choice::English | Choice::Chinese => crate::launch::save_setting_in(&path, "language", Value::from(choice.as_str())),
    }
}

fn chosen(home: &Path) -> Option<bool> {
    std::fs::read_to_string(home.join("settings.json")).ok().and_then(|text| english_in(&text))
}

/// Steps 1 to 5 of the module's precedence: the choice in `home`, then the choice in `app_home` (when given), then
/// the Mac's language as recorded in either, then `mac`. The terminal workbench's home (`~/.shifu`) has neither a
/// choice nor a recorded language of its own unless the person put one there, and the language is decided before a
/// command may switch to the app's home (`bridge::default_to_app`), so without `app_home` it would ignore both.
/// `mac` is the Mac's own language, asked only when nothing is chosen or recorded (it may start `defaults`).
fn decide(home: &Path, app_home: Option<&Path>, mac: impl FnOnce() -> Option<bool>) -> bool {
    let recorded = |dir: &Path| std::fs::read_to_string(dir.join(SYSTEM_LANGUAGE_FILE)).ok().and_then(|tag| english_tag(&tag));
    chosen(home)
        .or_else(|| app_home.and_then(chosen))
        .or_else(|| recorded(home))
        .or_else(|| app_home.and_then(recorded))
        .or_else(mac)
        .unwrap_or(false)
}

/// Whether `home` is one of the person's own Shifu homes (`$HOME/.shifu`, `$HOME/.shifu/app`), the only ones whose
/// language falls back to the Mac's: any other home (a test's, one set up on purpose) answers for itself.
fn own_home(home: &Path, user_home: &Path) -> bool {
    !user_home.as_os_str().is_empty() && (home == user_home.join(".shifu") || home == user_home.join(".shifu/app"))
}

/// A locale variable's language: `en_US.UTF-8` is English, `zh_CN.UTF-8` Chinese; the neutral `C` / `POSIX` (and
/// `C.UTF-8`) say nothing about the person, so they count as unset.
fn locale_tag(value: &str) -> Option<bool> {
    let base = value.trim().split(['.', '@']).next().unwrap_or("");
    if base.is_empty() || base == "C" || base == "POSIX" {
        return None;
    }
    english_tag(base)
}

/// The first language in `defaults read -g AppleLanguages` output (`(\n    "en-US",\n    "zh-Hans-US"\n)`).
fn first_apple_language(output: &str) -> Option<bool> {
    output.lines().map(|l| l.trim().trim_matches(['(', ')', ',', '"', ' '])).find(|l| !l.is_empty()).and_then(english_tag)
}

/// The Mac's own language, from what is at hand: the locale variables a terminal sets (`LC_ALL`, `LC_MESSAGES`,
/// `LANG`, first that names a language), else the first of the person's preferred languages (`AppleLanguages`, as
/// the app's menu reads them). `var` and `apple_languages` are injected so tests never read the real system.
fn mac_language(var: impl Fn(&str) -> Option<String>, apple_languages: impl FnOnce() -> Option<String>) -> Option<bool> {
    ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| var(name).as_deref().and_then(locale_tag))
        .or_else(|| apple_languages().as_deref().and_then(first_apple_language))
}

fn system_apple_languages() -> Option<String> {
    if cfg!(windows) {
        // Same shape as `defaults read -g AppleLanguages`, so `first_apple_language` reads it.
        return crate::platform::user_locale().map(|tag| format!("(\n    \"{tag}\"\n)"));
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = std::process::Command::new("/usr/bin/defaults").args(["read", "-g", "AppleLanguages"])
        .stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The desktop app's home (`~/.shifu/app`), where the language is chosen and the Mac's recorded, for a CLI running in
/// `home`: consulted when SHIFU_HOME is unset or names the person's own `~/.shifu` (the terminal workbench), never
/// from the app's home itself. Any other home set on purpose (by a test, or elsewhere) answers for itself.
fn app_home_for(home: &Path, user_home: &Path, shifu_home_set: bool) -> Option<std::path::PathBuf> {
    if user_home.as_os_str().is_empty() {
        return None;
    }
    let app = user_home.join(".shifu/app");
    let same = |a: &Path, b: &Path| a.components().eq(b.components());
    (!same(home, &app) && (!shifu_home_set || same(home, &user_home.join(".shifu")))).then_some(app)
}

/// Whether to speak English. Decided once per process. Unit tests always get the Chinese default their
/// expectations are written in, whatever home the shell running them points at (a shell inside Shifu exports
/// `SHIFU_HOME=~/.shifu/app`, whose `system-language` is the Mac's), as the app's `ui_chinese` does.
pub fn english() -> bool {
    if cfg!(test) {
        return false;
    }
    static ENGLISH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENGLISH.get_or_init(|| {
        let home = crate::agent::shifu_home();
        let user_home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let mac = || own_home(&home, &user_home).then(|| mac_language(|name| std::env::var(name).ok(), system_apple_languages)).flatten();
        let shifu_home_set = std::env::var_os("SHIFU_HOME").is_some_and(|v| !v.is_empty());
        decide(&home, app_home_for(&home, &user_home, shifu_home_set).as_deref(), mac)
    })
}

/// Records the Mac's language (`en-US`, `zh-Hans-CN`, …) for the CLI and the agents' hooks; written whole, and only
/// when it changed.
pub fn save_system_language(home: &Path, tag: &str) -> Result<(), String> {
    let path = home.join(SYSTEM_LANGUAGE_FILE);
    if std::fs::read_to_string(&path).is_ok_and(|saved| saved.trim() == tag) {
        return Ok(());
    }
    crate::app_session::write_atomic(&path, tag)
}

/// A fixed text in the chosen language.
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

/// `format!` in the chosen language: `trf!("中文 {x}", "English {x}")`.
#[macro_export]
macro_rules! trf {
    ($zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::lang::english() { format!($en $(, $arg)*) } else { format!($zh $(, $arg)*) }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_person_s_choice_beats_the_mac_s_and_nothing_set_stays_chinese() {
        assert_eq!(english_in(r#"{"language":"zh"}"#), Some(false));
        assert_eq!(english_in(r#"{"language":"en"}"#), Some(true));
        assert_eq!(english_in(r#"{"language":""}"#), None);
        assert_eq!(english_in(r#"{"agent_permissions":"bypass"}"#), None);
        assert_eq!(english_in("not json"), None);
        let home = std::env::temp_dir().join(format!("shifu-lang-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert!(!decide(&home, None, || None));
        save_system_language(&home, "en-US").unwrap();
        assert!(decide(&home, None, || None));
        std::fs::write(home.join("settings.json"), r#"{"language":"zh"}"#).unwrap();
        assert!(!decide(&home, None, || None));
        std::fs::write(home.join("settings.json"), "{not json").unwrap();
        assert!(decide(&home, None, || None), "an unreadable settings.json falls back to the Mac's language");
        save_system_language(&home, "zh-Hans-CN").unwrap();
        assert!(!decide(&home, None, || None));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_home_without_a_recorded_language_follows_the_app_s_record() {
        let base = std::env::temp_dir().join(format!("shifu-lang-app-{}", std::process::id()));
        let (terminal, app) = (base.join("terminal"), base.join("app"));
        std::fs::create_dir_all(&terminal).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        assert!(!decide(&terminal, Some(&app), || None));
        save_system_language(&app, "en-US").unwrap();
        assert!(decide(&terminal, Some(&app), || None), "the terminal edition's home follows the Mac's recorded language");
        std::fs::write(terminal.join("settings.json"), r#"{"language":"zh"}"#).unwrap();
        assert!(!decide(&terminal, Some(&app), || None), "a choice in the home itself still wins");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_mac_s_language_comes_before_the_chinese_default() {
        let base = std::env::temp_dir().join(format!("shifu-lang-mac-{}", std::process::id()));
        let (terminal, app) = (base.join("terminal"), base.join("app"));
        std::fs::create_dir_all(&terminal).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        assert!(decide(&terminal, Some(&app), || Some(true)), "nothing recorded: the Mac's English");
        assert!(!decide(&terminal, Some(&app), || Some(false)));
        assert!(!decide(&terminal, Some(&app), || None), "nothing known at all stays Chinese");
        save_system_language(&app, "zh-Hans-CN").unwrap();
        assert!(!decide(&terminal, Some(&app), || panic!("the app's record answers first")));
        std::fs::write(terminal.join("settings.json"), r#"{"language":"en"}"#).unwrap();
        assert!(decide(&terminal, Some(&app), || panic!("the person's choice answers first")));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_mac_s_language_reads_the_locale_then_the_preferred_languages() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |name: &str| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string());
        let apple = |text: &'static str| move || Some(text.to_string());
        let chinese_first = "(\n    \"zh-Hans-CN\",\n    \"en-US\"\n)\n";
        let english_first = "(\n    \"en-US\",\n    \"zh-Hans-US\"\n)\n";
        assert_eq!(mac_language(env(&[("LANG", "en_US.UTF-8")]), apple(chinese_first)), Some(true));
        assert_eq!(mac_language(env(&[("LANG", "en_US.UTF-8"), ("LC_ALL", "zh_CN.UTF-8")]), apple(english_first)), Some(false));
        assert_eq!(mac_language(env(&[("LC_MESSAGES", "zh_TW.UTF-8"), ("LANG", "en_US.UTF-8")]), apple(english_first)), Some(false));
        assert_eq!(mac_language(env(&[("LANG", "C.UTF-8"), ("LC_ALL", "POSIX")]), apple(chinese_first)), Some(false), "a neutral locale defers to the Mac");
        assert_eq!(mac_language(env(&[]), apple(english_first)), Some(true));
        assert_eq!(mac_language(env(&[]), apple("(\n)\n")), None);
        assert_eq!(mac_language(env(&[]), || None), None);
    }

    #[test]
    fn the_app_s_choice_reaches_the_terminal_workbench_unless_it_chose_for_itself() {
        let base = std::env::temp_dir().join(format!("shifu-lang-cross-{}", std::process::id()));
        let (terminal, app) = (base.join("terminal"), base.join("app"));
        std::fs::create_dir_all(&terminal).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        save_system_language(&app, "zh-Hans-CN").unwrap();
        save_system_language(&terminal, "zh-Hans-CN").unwrap();
        save_choice(&app, Choice::English).unwrap();
        assert!(decide(&terminal, Some(&app), || panic!("a choice answers first")), "the app's choice beats any recorded Mac language");
        assert!(decide(&app, None, || None), "the app's home reads its own choice");
        save_choice(&terminal, Choice::Chinese).unwrap();
        assert!(!decide(&terminal, Some(&app), || None), "the workbench's own choice wins");
        save_choice(&terminal, Choice::Mac).unwrap();
        save_choice(&app, Choice::Mac).unwrap();
        assert!(!decide(&terminal, Some(&app), || Some(true)), "following the Mac: its recorded language");
        assert!(!decide(&terminal, None, || None), "a home without the app's home only reads its own");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_choice_is_saved_beside_the_other_settings_and_following_the_mac_removes_it() {
        let home = std::env::temp_dir().join(format!("shifu-lang-save-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(choice_in(&home), Choice::Mac);
        std::fs::write(home.join("settings.json"), r#"{"agent_permissions":"own"}"#).unwrap();
        for choice in [Choice::English, Choice::Chinese, Choice::Mac] {
            save_choice(&home, choice).unwrap();
            assert_eq!(choice_in(&home), choice);
            assert_eq!(Choice::parse(choice.as_str()), Some(choice));
            let v: Value = serde_json::from_str(&std::fs::read_to_string(home.join("settings.json")).unwrap()).unwrap();
            assert_eq!(v["agent_permissions"], "own", "other settings stay");
            assert_eq!(v.get("language").is_none(), choice == Choice::Mac);
        }
        assert_eq!(english_in(r#"{"language":"system"}"#), None, "\"system\" follows the Mac, it is not a language");
        assert_eq!(Choice::parse("fr"), None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_app_s_home_is_consulted_only_from_the_person_s_own_workbench() {
        let user = Path::new("/Users/someone");
        let app = Some(user.join(".shifu/app"));
        assert_eq!(app_home_for(&user.join(".shifu"), user, false), app, "SHIFU_HOME unset");
        assert_eq!(app_home_for(&user.join(".shifu"), user, true), app, "SHIFU_HOME=~/.shifu");
        assert_eq!(app_home_for(Path::new("/Users/someone/.shifu/"), user, true), app);
        assert_eq!(app_home_for(&user.join(".shifu/app"), user, true), None, "the app's home is itself");
        assert_eq!(app_home_for(Path::new("/tmp/shifu-test"), user, true), None, "a test home answers for itself");
        assert_eq!(app_home_for(&user.join(".shifu"), Path::new(""), false), None);
    }

    #[test]
    fn only_the_person_s_own_homes_ask_the_mac() {
        let user = Path::new("/Users/someone");
        assert!(own_home(Path::new("/Users/someone/.shifu"), user));
        assert!(own_home(Path::new("/Users/someone/.shifu/app/"), user));
        assert!(!own_home(Path::new("/tmp/shifu-test"), user));
        assert!(!own_home(Path::new("/.shifu"), Path::new("")));
    }
}
