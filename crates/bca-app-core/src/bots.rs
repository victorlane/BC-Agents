//! Personal bots keep their own folders and return to the same task on every open.
use bca::platform::Canonical;
use crate::config::{write_atomic, Config};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;

const JOINED: &str = ".joined";
const PROFILE: &str = ".bca-cat.json";
/// Set when the user removes a bot from My Bots; its folder and conversation stay for when it is added back.
const LEFT: &str = ".left";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Coat { Orange, Calico, Tuxedo, Silver, Cream, Black }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Ears { Pointed, Round, Folded }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tail { Short, Medium, Long }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Eyes { Amber, Green, Blue, Copper }

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Appearance {
    pub coat: Coat,
    pub ears: Ears,
    pub tail: Tail,
    pub eyes: Eyes,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Profile {
    pub name: String,
    pub purpose: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<Appearance>,
}

struct Template {
    id: &'static str,
    name: &'static str,
    purpose: &'static str,
    appearance: Option<Appearance>,
}

const ANIMAL_PURPOSE: &str = "Keeps you company on everyday tasks.";

const TEMPLATES: [Template; 7] = [
    Template { id: "tabby", name: "Kumquat", purpose: "Sorts your to-dos and breaks out the next step.", appearance: Some(Appearance { coat: Coat::Orange, ears: Ears::Pointed, tail: Tail::Long, eyes: Eyes::Green }) },
    Template { id: "calico", name: "Calico", purpose: "Looks things up and checks the sources.", appearance: Some(Appearance { coat: Coat::Calico, ears: Ears::Round, tail: Tail::Medium, eyes: Eyes::Amber }) },
    Template { id: "tuxedo", name: "Snowpaw", purpose: "Helps you draft and revise your writing.", appearance: Some(Appearance { coat: Coat::Tuxedo, ears: Ears::Pointed, tail: Tail::Short, eyes: Eyes::Amber }) },
    Template { id: "rabbit", name: "Crescent", purpose: ANIMAL_PURPOSE, appearance: None },
    Template { id: "puppy", name: "Cocoa", purpose: ANIMAL_PURPOSE, appearance: None },
    Template { id: "red-panda", name: "Maple", purpose: ANIMAL_PURPOSE, appearance: None },
    Template { id: "hedgehog", name: "Pinecone", purpose: ANIMAL_PURPOSE, appearance: None },
];

#[derive(Clone, Debug, Serialize)]
pub struct ResidentBot {
    pub id: String,
    pub name: String,
    pub purpose: String,
    pub appearance: Option<Appearance>,
    pub dir: String,
    pub joined: bool,
}

fn template(id: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|t| t.id == id)
}

fn validate_id(id: &str) -> Result<(), String> {
    if template(id).is_some() { return Ok(()); }
    let uuid = id.strip_prefix("cat-").ok_or("Bot not found")?;
    if uuid.len() != 36 || !uuid.bytes().enumerate().all(|(i, byte)| {
        if [8, 13, 18, 23].contains(&i) { byte == b'-' }
        else { byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) }
    }) {
        return Err("Invalid cat ID".into());
    }
    Ok(())
}

fn validate_profile(id: &str, mut profile: Profile) -> Result<Profile, String> {
    profile.name = profile.name.trim().to_string();
    profile.purpose = profile.purpose.trim().to_string();
    if profile.name.is_empty() || profile.name.chars().count() > 24 || profile.name.chars().any(char::is_control) {
        return Err("Name: 1–24 characters on one line".into());
    }
    if profile.purpose.is_empty() || profile.purpose.chars().count() > 160 {
        return Err("Role: 1–160 characters".into());
    }
    let has_cat_traits = template(id).is_none_or(|t| t.appearance.is_some());
    if profile.appearance.is_some() != has_cat_traits {
        return Err(if has_cat_traits { "A cat needs its appearance set" } else { "This animal has a fixed portrait" }.into());
    }
    Ok(profile)
}

fn joined(path: &Path, id: &str) -> Result<bool, String> {
    match std::fs::read_to_string(path.join(JOINED)) {
        Ok(saved) if saved.trim() == id => Ok(true),
        Ok(_) => Err(format!("Bot registration does not match: {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("Could not read the Bot registration: {error}")),
    }
}

fn saved_profile(dir: &Path, id: &str) -> Result<Option<Profile>, String> {
    match std::fs::read_to_string(dir.join(PROFILE)) {
        Ok(text) => {
            let profile = serde_json::from_str(&text).map_err(|e| format!("Could not read the Bot settings: {e}"))?;
            validate_profile(id, profile).map(Some)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Could not read the Bot settings: {e}")),
    }
}

fn description(cfg: &Config, id: &str) -> Result<ResidentBot, String> {
    let dir = cfg.home.join("bots").join(id);
    let saved = saved_profile(&dir, id)?;
    let is_joined = !dir.join(LEFT).exists() && (saved.is_some() || joined(&dir, id)?);
    let profile = saved.or_else(|| template(id).map(|t| Profile {
        name: t.name.into(), purpose: t.purpose.into(), appearance: t.appearance.clone(),
    })).ok_or("Bot not found")?;
    // A removed bot keeps its folder; its canonical path lets the sidebar keep that conversation out of the projects.
    let dir = if is_joined || dir.join(LEFT).exists() { dir.canonical().map_err(|e| format!("Could not read the Bot folder: {e}"))? } else { dir };
    Ok(ResidentBot { id: id.into(), name: profile.name, purpose: profile.purpose, appearance: profile.appearance,
        dir: dir.to_string_lossy().into_owned(), joined: is_joined })
}

fn clear_left(dir: &Path) -> Result<(), String> {
    match std::fs::remove_file(dir.join(LEFT)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Could not add the Bot: {e}")),
        _ => Ok(()),
    }
}

fn instructions(name: &str, purpose: &str) -> String {
    format!("# {name}\n\nYou are the user's resident Bot \"{name}\" in BC Agents. {purpose}\n\nThis folder is your own workspace. Start from what the user asks each time and read only the material that matters.\n")
}

/// A single app-owned gate covers joining and the load/create sequence of opening a resident task.
#[derive(Default)]
pub struct Bots {
    lock: Mutex<()>,
}

impl Bots {
    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn descriptions(cfg: &Config) -> Result<Vec<ResidentBot>, String> {
        let mut listed: Vec<_> = TEMPLATES.iter().map(|t| description(cfg, t.id)).collect::<Result<_, _>>()?;
        let root = cfg.home.join("bots");
        let entries = match std::fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(listed),
            Err(e) => return Err(format!("Could not read the cat list: {e}")),
        };
        let mut custom = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| format!("Could not read the cat list: {e}"))?;
            let id = entry.file_name().to_string_lossy().into_owned();
            if template(&id).is_none() && validate_id(&id).is_ok() && entry.path().join(PROFILE).is_file() {
                custom.push(id);
            }
        }
        custom.sort();
        for id in custom { listed.push(description(cfg, &id)?); }
        Ok(listed)
    }

    pub fn list(&self, cfg: &Config) -> Result<Vec<ResidentBot>, String> {
        let _held = self.guard();
        Self::descriptions(cfg)
    }

    pub fn join(&self, cfg: &Config, id: &str) -> Result<Vec<ResidentBot>, String> {
        validate_id(id)?;
        let _held = self.guard();
        let bot = description(cfg, id)?;
        let folder = format!("bots/{id}");
        let dir = crate::pm::ensure_role_dir(cfg, &folder, &instructions(&bot.name, &bot.purpose))?;
        if !bot.joined { write_atomic(&Path::new(&dir).join(JOINED), id)?; }
        clear_left(Path::new(&dir))?;
        Self::descriptions(cfg)
    }

    /// Off the My Bots list; nothing in its folder is deleted.
    pub fn leave(&self, cfg: &Config, id: &str) -> Result<Vec<ResidentBot>, String> {
        validate_id(id)?;
        let _held = self.guard();
        let dir = cfg.home.join("bots").join(id);
        if dir.is_dir() { write_atomic(&dir.join(LEFT), id)?; }
        Self::descriptions(cfg)
    }

    pub fn save(&self, cfg: &Config, id: &str, profile: Profile) -> Result<Vec<ResidentBot>, String> {
        validate_id(id)?;
        let profile = validate_profile(id, profile)?;
        let _held = self.guard();
        // The profile is the commit marker for customization. An interrupted first save can retry with the same id.
        let folder = format!("bots/{id}");
        let dir = crate::pm::ensure_role_dir(cfg, &folder, &instructions(&profile.name, &profile.purpose))?;
        let text = serde_json::to_string_pretty(&profile).map_err(|e| format!("Could not save the Bot settings: {e}"))?;
        write_atomic(&Path::new(&dir).join(PROFILE), &text)?;
        clear_left(Path::new(&dir))?;
        Self::descriptions(cfg)
    }

    pub fn open<T>(&self, cfg: &Config, id: &str, open: impl FnOnce(&ResidentBot) -> Result<T, String>) -> Result<T, String> {
        validate_id(id)?;
        let _held = self.guard();
        let bot = description(cfg, id)?;
        if !bot.joined { return Err("Add this Bot to My Bots first".into()); }
        // Serialize the entire task lookup/start operation, including calls arriving from separate windows.
        open(&bot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

    fn config(tag: &str) -> Config {
        let home = std::env::temp_dir().join(format!("bca-resident-bot-{tag}-{}", std::process::id()));
        assert!(!home.exists());
        Config { home, socket: "unused-bot-test".into(), bca_bin: "unused-bca".into(), user_statusline: None }
    }

    #[test]
    fn listing_and_invalid_ids_do_not_create_anything() {
        let cfg = config("list");
        let bots = Bots::default();
        let listed = bots.list(&cfg).unwrap();
        assert_eq!(listed.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
                   ["tabby", "calico", "tuxedo", "rabbit", "puppy", "red-panda", "hedgehog"]);
        assert_eq!(listed[3..].iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
                   ["Crescent", "Cocoa", "Maple", "Pinecone"]);
        assert!(listed[3..].iter().all(|b| b.appearance.is_none()));
        assert!(listed.iter().all(|b| !b.joined));
        assert!(bots.join(&cfg, "../../pm").is_err());
        assert!(bots.open(&cfg, "tabby", |_| Ok(())).is_err());
        assert!(!cfg.home.exists());
    }

    #[test]
    fn join_is_persistent_without_creating_a_session_and_preserves_user_instructions() {
        let cfg = config("join");
        let bots = Bots::default();
        let first = bots.join(&cfg, "calico").unwrap();
        let cat = first.iter().find(|b| b.id == "calico").unwrap();
        assert!(cat.joined);
        assert!(!cfg.home.join("tasks.json").exists());
        assert!(!cfg.home.join("agents").exists());
        let instructions = Path::new(&cat.dir).join("AGENTS.md");
        std::fs::write(&instructions, "my custom instructions").unwrap();
        bots.join(&cfg, "calico").unwrap();
        assert_eq!(std::fs::read_to_string(&instructions).unwrap(), "my custom instructions");
        let restarted = Bots::default();
        assert!(restarted.list(&cfg).unwrap().iter().find(|b| b.id == "calico").unwrap().joined);
        assert_eq!(restarted.open(&cfg, "calico", |b| Ok(b.dir.clone())).unwrap(), cat.dir);
        std::fs::remove_dir_all(cfg.home).unwrap();
    }

    #[test]
    fn concurrent_opens_serialize_the_lookup_and_start_sequence() {
        let cfg = Arc::new(config("concurrent"));
        let bots = Arc::new(Bots::default());
        bots.join(&cfg, "tabby").unwrap();
        let active = Arc::new(AtomicUsize::new(0));
        let max = Arc::new(AtomicUsize::new(0));
        let workers: Vec<_> = (0..6).map(|_| {
            let (bots, cfg, active, max) = (bots.clone(), cfg.clone(), active.clone(), max.clone());
            std::thread::spawn(move || bots.open(&cfg, "tabby", |_| {
                let count = active.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(count, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(3));
                active.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            }).unwrap())
        }).collect();
        for worker in workers { worker.join().unwrap(); }
        assert_eq!(max.load(Ordering::SeqCst), 1);
        std::fs::remove_dir_all(&cfg.home).unwrap();
    }

    #[test]
    fn leaving_keeps_the_folder_and_joining_again_returns_to_it() {
        let cfg = config("leave");
        let bots = Bots::default();
        let custom = "cat-52a016db-f14c-4b89-a47e-dd56868d2236";
        bots.join(&cfg, "tabby").unwrap();
        bots.save(&cfg, custom, profile("Snowball")).unwrap();
        let before: Vec<_> = bots.list(&cfg).unwrap().into_iter().filter(|b| b.joined).map(|b| b.dir).collect();
        for dir in &before { std::fs::write(Path::new(dir).join("conversation.txt"), "keep").unwrap(); }
        for id in ["tabby", custom] {
            let listed = bots.leave(&cfg, id).unwrap();
            assert!(!listed.iter().find(|b| b.id == id).unwrap().joined);
        }
        let restarted = Bots::default();
        assert!(restarted.list(&cfg).unwrap().iter().all(|b| !b.joined));
        assert_eq!(restarted.list(&cfg).unwrap().iter().filter(|b| b.id == custom).count(), 1);
        assert!(restarted.open(&cfg, custom, |_| Ok(())).is_err());
        restarted.join(&cfg, "tabby").unwrap();
        // Saving a left cat's profile (its edit form says Add) joins it again too.
        let after = restarted.save(&cfg, custom, profile("Moonbeam")).unwrap();
        let dirs: Vec<_> = after.into_iter().filter(|b| b.joined).map(|b| b.dir).collect();
        assert_eq!(dirs, before);
        for dir in &dirs { assert_eq!(std::fs::read_to_string(Path::new(dir).join("conversation.txt")).unwrap(), "keep"); }
        assert!(bots.leave(&cfg, "../../pm").is_err());
        std::fs::remove_dir_all(cfg.home).unwrap();
    }

    fn profile(name: &str) -> Profile {
        Profile { name: name.into(), purpose: "Writes with you".into(), appearance: Some(Appearance {
            coat: Coat::Cream, ears: Ears::Folded, tail: Tail::Short, eyes: Eyes::Blue,
        }) }
    }

    #[test]
    fn animal_settings_keep_the_fixed_portrait_and_reopen_the_same_folder() {
        let cfg = config("animal");
        let bots = Bots::default();
        let id = "rabbit";
        assert!(bots.save(&cfg, id, profile("Grey Ears")).is_err());
        assert!(!cfg.home.exists());
        bots.join(&cfg, id).unwrap();
        let dir = bots.open(&cfg, id, |b| Ok(b.dir.clone())).unwrap();
        let settings = serde_json::from_str(r#"{"name":"Smokey","purpose":"Reads with you"}"#).unwrap();
        bots.save(&cfg, id, settings).unwrap();
        bots.leave(&cfg, id).unwrap();
        let restarted = Bots::default();
        restarted.join(&cfg, id).unwrap();
        restarted.open(&cfg, id, |bot| {
            assert_eq!(bot.dir, dir);
            assert_eq!(bot.name, "Smokey");
            assert_eq!(bot.purpose, "Reads with you");
            assert_eq!(serde_json::to_value(bot).unwrap()["appearance"], serde_json::Value::Null);
            Ok(())
        }).unwrap();
        std::fs::remove_dir_all(cfg.home).unwrap();
    }

    #[test]
    fn legacy_cat_edit_keeps_folder_and_user_instructions() {
        let cfg = config("edit");
        let bots = Bots::default();
        let initial = bots.join(&cfg, "tabby").unwrap();
        let original = &initial[0];
        assert_eq!(original.appearance.as_ref().unwrap().coat, Coat::Orange);
        let dir = Path::new(&original.dir);
        std::fs::write(dir.join("AGENTS.md"), "user notes").unwrap();
        std::fs::write(dir.join("conversation.txt"), "keep this conversation").unwrap();
        std::fs::write(dir.join("profile.json"), "existing project artifact").unwrap();
        assert_eq!(bots.list(&cfg).unwrap()[0].name, "Kumquat");
        let edited = bots.save(&cfg, "tabby", profile("Snowball")).unwrap();
        assert_eq!(edited[0].id, original.id);
        assert_eq!(edited[0].dir, original.dir);
        assert_eq!(edited[0].name, "Snowball");
        assert_eq!(edited[0].appearance.as_ref().unwrap().eyes, Eyes::Blue);
        assert_eq!(std::fs::read_to_string(dir.join("AGENTS.md")).unwrap(), "user notes");
        assert!(std::fs::read_to_string(dir.join("CLAUDE.md")).unwrap().contains("Snowball"));
        assert_eq!(std::fs::read_to_string(dir.join("conversation.txt")).unwrap(), "keep this conversation");
        assert_eq!(std::fs::read_to_string(dir.join("profile.json")).unwrap(), "existing project artifact");
        assert!(dir.join(PROFILE).is_file());
        assert_eq!(Bots::default().open(&cfg, "tabby", |b| Ok(b.name.clone())).unwrap(), "Snowball");
        std::fs::remove_dir_all(cfg.home).unwrap();
    }

    #[test]
    fn custom_cats_persist_after_every_template_is_joined_and_saving_is_repeatable() {
        let cfg = config("custom");
        let bots = Bots::default();
        for template in &TEMPLATES { bots.join(&cfg, template.id).unwrap(); }
        let ids = ["cat-52a016db-f14c-4b89-a47e-dd56868d2236", "cat-a11d3279-5abb-448c-a82b-2cc248905798"];
        for id in ids {
            bots.save(&cfg, id, profile("Snowball")).unwrap();
            bots.save(&cfg, id, profile("Snowball")).unwrap();
        }
        let listed = Bots::default().list(&cfg).unwrap();
        assert_eq!(listed.len(), TEMPLATES.len() + ids.len());
        assert!(listed.iter().all(|b| b.joined));
        assert!(!cfg.home.join("tasks.json").exists());
        assert!(!cfg.home.join("agents").exists());
        let first = bots.open(&cfg, ids[0], |b| Ok(b.dir.clone())).unwrap();
        bots.save(&cfg, ids[0], profile("Moonbeam")).unwrap();
        assert_eq!(Bots::default().open(&cfg, ids[0], |b| Ok(b.dir.clone())).unwrap(), first);
        assert_ne!(first, bots.open(&cfg, ids[1], |b| Ok(b.dir.clone())).unwrap());
        std::fs::remove_dir_all(cfg.home).unwrap();
    }

    #[test]
    fn invalid_profiles_and_paths_leave_storage_untouched() {
        let cfg = config("invalid-save");
        let bots = Bots::default();
        assert!(bots.save(&cfg, "../../pm", profile("Kitty")).is_err());
        assert!(bots.save(&cfg, "cat-../pm", profile("Kitty")).is_err());
        assert!(bots.save(&cfg, "cat-52A016DB-f14c-4b89-a47e-dd56868d2236", profile("Kitty")).is_err());
        assert!(bots.save(&cfg, "tabby", profile("  ")).is_err());
        assert!(bots.save(&cfg, "tabby", profile(&"x".repeat(25))).is_err());
        assert!(bots.save(&cfg, "tabby", profile("Kit\nty")).is_err());
        let missing_appearance = serde_json::from_str(r#"{"name":"Kumquat","purpose":"Writing"}"#).unwrap();
        assert!(bots.save(&cfg, "tabby", missing_appearance).is_err());
        let mut invalid = profile("Kitty");
        invalid.purpose = "w".repeat(161);
        assert!(bots.save(&cfg, "tabby", invalid).is_err());
        let bad = r#"{"name":"Kitty","purpose":"Writing","appearance":{"coat":"purple","ears":"pointed","tail":"long","eyes":"green"}}"#;
        assert!(serde_json::from_str::<Profile>(bad).is_err());
        assert!(!cfg.home.exists());
    }

}
