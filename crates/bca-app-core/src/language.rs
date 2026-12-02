//! The language setting in the app: BC Agents → Language in the menu bar and the Appearance panel choose Follow the Mac,
//! English or 中文, stored once in the app's home (`bca::lang`, whose module comment holds the whole precedence).
//! The window, its menu bar and its notifications are decided at launch (`crate::ui_chinese`), so a change applies
//! when BC Agents restarts, which the UI offers; the CLI and new conversations follow it at once.

use crate::config::Config;
use bca::lang::Choice;

/// The menu items, in menu order, with the choice each stands for.
pub const ITEMS: [(&str, Choice); 3] = [("language-system", Choice::Mac), ("language-en", Choice::English), ("language-zh", Choice::Chinese)];

/// The window's language for a stored choice: the choice itself, else the Mac's preferred language.
pub fn chinese_for(choice: Choice, preferred: Option<&str>) -> bool {
    choice.english().map_or_else(|| crate::menu_in_chinese(preferred), |english| !english)
}

/// Which menu item carries the checkmark for `choice`: exactly one, the current choice.
pub fn checks(choice: Choice) -> [(&'static str, bool); 3] {
    ITEMS.map(|(id, c)| (id, c == choice))
}

/// The choice the menu shows after a save: the saved one, else (the save failed) the one it showed before.
pub fn shown_after(shown: Choice, saved: Option<Choice>) -> Choice {
    saved.unwrap_or(shown)
}

/// The label of each item. A language's own name stays the same in either language, as macOS writes them.
pub fn label(choice: Choice, chinese: bool) -> &'static str {
    match choice {
        Choice::Mac if chinese => "跟随 Mac",
        Choice::Mac => "Follow the Mac",
        Choice::English => "English",
        Choice::Chinese => "中文",
    }
}

/// The stored choice: `"system"`, `"en"` or `"zh"`.
pub fn language_get(cfg: &Config) -> &'static str {
    bca::lang::choice_in(&cfg.home).as_str()
}

/// Stores the choice and answers whether the window will be Chinese after a restart. The UI moves its menu's
/// checkmark with [`shown_after`]: on a failed save the previous choice stays ticked.
pub fn language_set(cfg: &Config, choice: &str) -> Result<bool, String> {
    let choice = Choice::parse(choice).ok_or_else(|| format!("unknown language {choice:?}"))?;
    bca::lang::save_choice(&cfg.home, choice)?;
    Ok(chinese_for(choice, crate::preferred_language().as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checkmark_sits_on_the_stored_choice_only() {
        assert_eq!(checks(Choice::Mac), [("language-system", true), ("language-en", false), ("language-zh", false)]);
        assert_eq!(checks(Choice::English), [("language-system", false), ("language-en", true), ("language-zh", false)]);
        assert_eq!(checks(Choice::Chinese), [("language-system", false), ("language-en", false), ("language-zh", true)]);
        for (id, choice) in ITEMS {
            assert_eq!(Some(choice), Choice::parse(id.trim_start_matches("language-")), "the page sends the item's id without its prefix");
        }
    }

    #[test]
    fn a_failed_save_keeps_the_checkmark_where_it_was() {
        assert_eq!(checks(shown_after(Choice::English, None)), checks(Choice::English));
        assert_eq!(checks(shown_after(Choice::English, Some(Choice::Chinese))), checks(Choice::Chinese));
    }

    #[test]
    fn an_explicit_choice_beats_the_mac_and_following_it_reads_the_mac() {
        assert!(!chinese_for(Choice::English, Some("zh-Hans-CN")));
        assert!(chinese_for(Choice::Chinese, Some("en-US")));
        assert!(chinese_for(Choice::Mac, Some("zh-Hant-TW")));
        assert!(!chinese_for(Choice::Mac, Some("en-US")));
        assert!(!chinese_for(Choice::Mac, None));
    }

    #[test]
    fn the_menu_follows_the_choice_and_the_language_names_stay_their_own() {
        assert_eq!(label(Choice::Mac, true), "跟随 Mac");
        assert_eq!(label(Choice::Mac, false), "Follow the Mac");
        for chinese in [true, false] {
            assert_eq!(label(Choice::English, chinese), "English");
            assert_eq!(label(Choice::Chinese, chinese), "中文");
        }
    }

    #[test]
    fn the_app_s_choice_is_read_from_its_home() {
        let home = std::env::temp_dir().join(format!("bca-app-language-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(bca::lang::choice_in(&home), Choice::Mac);
        bca::lang::save_choice(&home, Choice::English).unwrap();
        assert!(!chinese_for(bca::lang::choice_in(&home), Some("zh-Hans-CN")));
        bca::lang::save_choice(&home, Choice::Mac).unwrap();
        assert!(chinese_for(bca::lang::choice_in(&home), Some("zh-Hans-CN")));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
