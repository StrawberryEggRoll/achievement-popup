//! PengVIn's own achievement pop-up (`[title] achievement_popups`, default on) in config.toml:
//! checking it, and turning it off by changing only that one setting, the way PengVIn itself
//! edits the file (toml_edit keeps every other line and comment, `config.toml.lock` is held
//! during the read-change-replace, the new file replaces the old one in one rename).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use toml_edit::{DocumentMut, Item, TableLike};

pub const KEY: &str = "achievement_popups";
pub const BACKUP_SUFFIX: &str = ".bak-achievement-popup";

/// `$XDG_CONFIG_HOME/PengVIn/config.toml` (only if absolute, as PengVIn), else `~/.config/...`.
pub fn config_file() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| super::home().join(".config"))
        .join("PengVIn/config.toml")
}

fn flag(title: Option<&Item>) -> Option<bool> {
    title?.as_table_like()?.get(KEY)?.as_bool()
}

/// Whether PengVIn would show its own pop-up according to `text`: on when the main settings
/// don't turn it off (missing = PengVIn's default, on) or any profile turns it on.
/// `None` if the file doesn't parse.
pub fn popups_on(text: &str) -> Option<bool> {
    let doc: DocumentMut = text.parse().ok()?;
    let mut on = flag(doc.as_table().get("title")) != Some(false);
    if let Some(profiles) = doc.get("profile").and_then(Item::as_table_like) {
        for (_, p) in profiles.iter() {
            if flag(p.as_table_like().and_then(|t| t.get("title"))) == Some(true) {
                on = true;
            }
        }
    }
    Some(on)
}

/// Sets `title.achievement_popups = false` in `table` (creating `[title]` / the key if `create`),
/// keeping the old value's surrounding spaces and comment.
fn set_false(table: &mut dyn TableLike, create: bool) -> Result<(), String> {
    if table.get("title").is_none() {
        if !create {
            return Ok(());
        }
        table.insert("title", Item::Table(toml_edit::Table::new()));
    }
    let title = table
        .get_mut("title")
        .and_then(Item::as_table_like_mut)
        .ok_or("`title` in config.toml isn't a section")?;
    match title.get_mut(KEY) {
        Some(item) => {
            let v = item
                .as_value_mut()
                .filter(|v| v.as_bool().is_some())
                .ok_or("`achievement_popups` in config.toml isn't true or false")?;
            let decor = v.decor().clone();
            *v = false.into();
            *v.decor_mut() = decor;
        }
        None => {
            title.insert(KEY, toml_edit::value(false));
        }
    }
    Ok(())
}

/// Removes the pop-up key from the main `title` and every profile's `title`, for comparing.
fn without_key(mut t: toml::Table) -> toml::Table {
    fn strip(table: &mut toml::Table) {
        if let Some(toml::Value::Table(title)) = table.get_mut("title") {
            title.remove(KEY);
            if title.is_empty() {
                table.remove("title");
            }
        }
    }
    strip(&mut t);
    if let Some(toml::Value::Table(profiles)) = t.get_mut("profile") {
        for (_, p) in profiles.iter_mut() {
            if let toml::Value::Table(p) = p {
                strip(p);
            }
        }
    }
    t
}

/// `text` with PengVIn's pop-up turned off (main settings, and any profile that turns it on);
/// every other setting is checked to come out unchanged.
pub fn turn_off(text: &str) -> Result<String, String> {
    let mut doc: DocumentMut = text.parse().map_err(|e| format!("config.toml doesn't parse: {e}"))?;
    set_false(doc.as_table_mut(), true)?;
    if let Some(profiles) = doc.get_mut("profile").and_then(Item::as_table_like_mut) {
        for (_, p) in profiles.iter_mut() {
            if let Some(p) = p.as_table_like_mut()
                && flag(p.get("title")) == Some(true)
            {
                set_false(p, false)?;
            }
        }
    }
    let out = doc.to_string();
    let before: toml::Table = toml::from_str(text).map_err(|e| format!("config.toml doesn't parse: {e}"))?;
    let after: toml::Table = toml::from_str(&out).map_err(|e| format!("edit made an unreadable file: {e}"))?;
    if without_key(before) != without_key(after) || popups_on(&out) != Some(false) {
        return Err("the edit would have changed more than achievement_popups; left the file alone".into());
    }
    Ok(out)
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    TurnedOff { backup: Option<PathBuf> },
    AlreadyOff,
}

/// Turns PengVIn's pop-up off in `file`. Keeps a copy of the file as it was before the first
/// change (`config.toml.bak-achievement-popup`).
pub fn apply(file: &Path) -> Result<Outcome, String> {
    let folder = file.parent().ok_or("config.toml has no folder")?;
    let name = file.file_name().ok_or("bad config path")?.to_string_lossy().into_owned();
    let lock = fs::File::create(folder.join(format!("{name}.lock"))).map_err(|e| format!("lock file: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => thread_sleep(),
            Err(fs::TryLockError::WouldBlock) => return Err("config.toml is busy (PengVIn is writing it)".into()),
            Err(fs::TryLockError::Error(e)) if e.kind() == std::io::ErrorKind::Unsupported => break,
            Err(fs::TryLockError::Error(e)) => return Err(format!("lock file: {e}")),
        }
    }
    let text = match fs::read_to_string(file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("reading config.toml: {e}")),
    };
    let old = text.as_deref().unwrap_or("");
    if popups_on(old) == Some(false) {
        return Ok(Outcome::AlreadyOff);
    }
    let new = turn_off(old)?;
    let mut backup = None;
    if text.is_some() {
        let b = folder.join(format!("{name}{BACKUP_SUFFIX}"));
        if !b.exists() {
            fs::copy(file, &b).map_err(|e| format!("backup: {e}"))?;
        }
        backup = Some(b);
    }
    let tmp = folder.join(format!(".{name}.achievement-popup.tmp"));
    let write = || -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(new.as_bytes())?;
        f.sync_all()?;
        if let Ok(meta) = fs::metadata(file) {
            fs::set_permissions(&tmp, meta.permissions())?;
        }
        fs::rename(&tmp, file)
    };
    if let Err(e) = write() {
        let _ = fs::remove_file(&tmp);
        return Err(format!("writing config.toml: {e}"));
    }
    Ok(Outcome::TurnedOff { backup })
}

fn thread_sleep() {
    std::thread::sleep(Duration::from_millis(100));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_the_setting() {
        assert_eq!(popups_on(""), Some(true), "missing = PengVIn's default, on");
        assert_eq!(popups_on("[title]\nachievement_popups = false\n"), Some(false));
        assert_eq!(popups_on("[title]\nachievement_popups = true\n"), Some(true));
        assert_eq!(popups_on("title.achievement_popups = false\n"), Some(false));
        assert_eq!(
            popups_on("[title]\nachievement_popups = false\n[profile.x.title]\nachievement_popups = true\n"),
            Some(true)
        );
        assert_eq!(popups_on("[title\n"), None);
    }

    #[test]
    fn changes_only_that_line() {
        let text = "# my settings\n[display]\nwidth = 2560 # wide\n\n[title]\n# keep me\nmods = \"/m\"\nachievement_popups = true   # chime\nother = 1\n";
        let out = turn_off(text).unwrap();
        assert_eq!(out, text.replace("achievement_popups = true", "achievement_popups = false"));
    }

    #[test]
    fn adds_the_key_or_section_when_missing() {
        let out = turn_off("[title]\nmods = \"/m\"\n").unwrap();
        assert_eq!(out, "[title]\nmods = \"/m\"\nachievement_popups = false\n");
        let out = turn_off("[display]\nwidth = 1\n").unwrap();
        assert_eq!(popups_on(&out), Some(false));
        assert!(out.starts_with("[display]\nwidth = 1\n"), "{out}");
        assert_eq!(popups_on(&turn_off("").unwrap()), Some(false));
        let out = turn_off("title.mods = \"/m\"\n").unwrap();
        assert_eq!(popups_on(&out), Some(false));
        assert!(out.contains("mods = \"/m\""), "{out}");
    }

    #[test]
    fn turns_off_profiles_that_turn_it_on() {
        let text = "[title]\nachievement_popups = false\n\n[profile.big.title]\nachievement_popups = true\n\n[profile.small.display]\nwidth = 1\n";
        let out = turn_off(text).unwrap();
        assert_eq!(out, text.replace("achievement_popups = true", "achievement_popups = false"));
    }

    #[test]
    fn refuses_odd_files() {
        assert!(turn_off("[title\n").is_err());
        assert!(turn_off("title = 5\n").is_err());
        assert!(turn_off("[title]\nachievement_popups = \"yes\"\n").is_err());
    }

    #[test]
    fn apply_writes_atomically_with_a_backup() {
        let d = std::env::temp_dir().join(format!("achievement-popup-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let f = d.join("config.toml");
        let text = "[title]\nmods = \"/m\"\nachievement_popups = true\n";
        fs::write(&f, text).unwrap();
        let r = apply(&f).unwrap();
        assert_eq!(r, Outcome::TurnedOff { backup: Some(d.join("config.toml.bak-achievement-popup")) });
        assert_eq!(fs::read_to_string(&f).unwrap(), text.replace("true", "false"));
        assert_eq!(fs::read_to_string(d.join("config.toml.bak-achievement-popup")).unwrap(), text);
        assert_eq!(apply(&f).unwrap(), Outcome::AlreadyOff);
        assert!(!d.join(".config.toml.achievement-popup.tmp").exists());
        // PengVIn holding the lock: we wait, then give up without touching the file
        fs::write(&f, text).unwrap();
        let held = fs::File::create(d.join("config.toml.lock")).unwrap();
        held.lock().unwrap();
        let t = Instant::now();
        assert!(apply(&f).is_err());
        assert!(t.elapsed() >= Duration::from_secs(4));
        assert_eq!(fs::read_to_string(&f).unwrap(), text);
        held.unlock().unwrap();
        let _ = fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod real_file {
    /// `ACH_REAL_CONFIG=<path> cargo test real_config`: the real file with the pop-up turned on
    /// must come back byte for byte as it is now (read only, nothing written).
    #[test]
    fn real_config() {
        let Some(p) = std::env::var_os("ACH_REAL_CONFIG") else { return };
        let text = std::fs::read_to_string(p).unwrap();
        assert_eq!(super::popups_on(&text), Some(false));
        let on = text.replacen("achievement_popups = false", "achievement_popups = true", 1);
        assert_eq!(super::popups_on(&on), Some(true));
        assert_eq!(super::turn_off(&on).unwrap(), text);
        let without: String = text.lines().filter(|l| !l.starts_with("achievement_popups")).map(|l| format!("{l}\n")).collect();
        let out = super::turn_off(&without).unwrap();
        assert_eq!(super::popups_on(&out), Some(false));
        println!("--- added to a file without the line:\n{}", out.lines().filter(|l| !without.contains(*l)).collect::<Vec<_>>().join("\n"));
    }
}
