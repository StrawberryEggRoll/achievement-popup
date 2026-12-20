//! In-game achievements page: every achievement with icon, name, description, gamerscore and
//! unlock date or progress, read from the same files PengVIn's launcher uses.
//!
//! Opened by the "Show achievements" button (Pause > Settings > PengVIn > Mods) or the hotkey
//! action (default Shift+Esc / Start then Select, rebindable in PengVIn's Hotkeys tab). While it is
//! open the game gets no input; B / Esc / the hotkey again close it.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use pengvin_mod::input::{self as inp, Pad};
use pengvin_mod::overlay::Overlay;

use crate::{CATALOG, catalog_populated, read_json, state_dir};

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub description: String,
    pub locked_description: String,
    pub gamerscore: u64,
    pub hidden: bool,
    pub icon: Option<PathBuf>,
    pub unlocked: bool,
    pub unlocked_at: i64,
    pub progress: u64,
}

fn num_key(id: &str) -> (u64, String) {
    (id.parse().unwrap_or(u64::MAX), id.to_owned())
}

/// The profile PengVIn is playing on: the one with the latest unlock, else "default", else any.
fn pick_profile(store: &serde_json::Value) -> Option<&serde_json::Map<String, serde_json::Value>> {
    let profiles = store.get("profiles")?.as_object()?;
    let latest = |p: &serde_json::Value| {
        p.get("entries")
            .and_then(|e| e.as_object())
            .map(|e| e.values().filter_map(|v| v.get("unlocked_at")?.as_i64()).max().unwrap_or(0))
            .unwrap_or(0)
    };
    let best = profiles
        .iter()
        .max_by_key(|(name, p)| (latest(p), name.as_str() == "default"))
        .map(|(_, p)| p)?;
    best.get("entries")?.as_object()
}

/// PengVIn's achievement list, ordered like Steam: in progress (closest first, hidden ones never),
/// unlocked (newest first), other locked, locked hidden. Names come from PengVIn's catalog when it has real
/// ones, else from the bundled copy; icons from the catalog, else `<mod folder>/icons`.
pub fn load(state: &Path, mod_dir: &Path) -> Vec<Item> {
    let catalog_file = state.join("achievements_catalog.json");
    let text = fs::read_to_string(&catalog_file).ok().filter(|t| catalog_populated(t));
    let defs: Vec<serde_json::Value> =
        serde_json::from_str(text.as_deref().unwrap_or(CATALOG)).unwrap_or_default();
    let store = read_json(&state.join("achievements.json")).unwrap_or(serde_json::Value::Null);
    let entries = pick_profile(&store);
    let s = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_owned();
    let mut out: Vec<Item> = defs
        .iter()
        .filter_map(|d| {
            let id = d.get("id")?.as_str()?.to_owned();
            if id == "1000" && d.get("gamerscore").and_then(|g| g.as_u64()) == Some(0) {
                return None; // PengVIn's 0G placeholder, not a real achievement
            }
            let prog = entries.and_then(|e| e.get(&id));
            let unlocked = prog.and_then(|p| p.get("unlocked")?.as_bool()).unwrap_or(false);
            let icon = d
                .get("icon")
                .and_then(|i| i.as_str())
                .map(PathBuf::from)
                .filter(|p| p.is_file())
                .or_else(|| Some(mod_dir.join("icons").join(format!("{id}.png"))).filter(|p| p.is_file()));
            Some(Item {
                name: s(d, "name"),
                description: s(d, "description"),
                locked_description: s(d, "locked_description"),
                gamerscore: d.get("gamerscore").and_then(|g| g.as_u64()).unwrap_or(15),
                hidden: d.get("hidden").and_then(|h| h.as_bool()).unwrap_or(false),
                icon,
                unlocked,
                unlocked_at: prog.and_then(|p| p.get("unlocked_at")?.as_i64()).unwrap_or(0),
                progress: if unlocked {
                    100
                } else {
                    prog.and_then(|p| p.get("progress")?.as_u64()).unwrap_or(0).min(100)
                },
                id,
            })
        })
        .collect();
    // Steam-like: the ones you're closest to first (locked, not hidden, some progress, highest %),
    // then unlocked (newest first), then the other locked ones, then locked hidden ones, each by id.
    out.sort_by(|a, b| {
        let bucket = |i: &Item| match (i.unlocked, i.hidden, i.progress) {
            (false, false, p) if p > 0 => 0u8,
            (true, _, _) => 1,
            (false, false, _) => 2,
            (false, true, _) => 3,
        };
        let within = |i: &Item| match bucket(i) {
            0 => (100 - i.progress as i64, 0),
            1 => (-i.unlocked_at, 0),
            _ => (0, 0),
        };
        (bucket(a), within(a), num_key(&a.id)).cmp(&(bucket(b), within(b), num_key(&b.id)))
    });
    out
}

/// The overlay font is plain ASCII-safe; swap typographic punctuation for its plain form.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{2032}' => out.push('\''),
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{2033}' => out.push('"'),
            '\u{2013}' | '\u{2014}' | '\u{2212}' => out.push('-'),
            '\u{2026}' => out.push_str("..."),
            '\u{00A0}' | '\u{2009}' | '\u{202F}' => out.push(' '),
            '\u{00E9}' => out.push('e'),
            c if c.is_ascii() => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

/// Local date of a unix time, like "Dec 17, 2026".
pub fn date(unix: i64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let t: libc::time_t = unix as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are live locals; localtime_r is thread-safe.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return String::new();
    }
    format!("{} {}, {}", MONTHS[tm.tm_mon.clamp(0, 11) as usize], tm.tm_mday, tm.tm_year + 1900)
}

/// Word-wraps `text` into at most `max_lines` lines of `width`, the last one cut with "...".
fn wrap(o: &Overlay, text: &str, scale: f32, width: f32, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let next = if cur.is_empty() { word.to_owned() } else { format!("{cur} {word}") };
        if o.measure(&next, scale).0 <= width || cur.is_empty() {
            cur = next;
        } else {
            lines.push(std::mem::replace(&mut cur, word.to_owned()));
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        let last = lines.last_mut().unwrap();
        last.push_str("...");
    }
    for l in &mut lines {
        while o.measure(l, scale).0 > width && l.len() > 4 {
            let cut = l.trim_end_matches("...").chars().count().saturating_sub(1);
            *l = l.chars().take(cut).collect::<String>() + "...";
        }
    }
    lines
}

pub struct Page {
    pub open: bool,
    items: Vec<Item>,
    /// Index of the first visible row (whole rows only).
    top: usize,
    /// Rows that fit, from the last draw.
    rows: usize,
    pad_prev: u32,
    /// Held direction (-1 up, 1 down) and when it repeats next.
    hold: (i32, Option<Instant>),
}

impl Page {
    pub fn new() -> Self {
        Self { open: false, items: Vec::new(), top: 0, rows: 6, pad_prev: !0, hold: (0, None) }
    }

    pub fn show(&mut self, mod_dir: &Path) {
        self.items = load(&state_dir(), mod_dir);
        self.open = true;
        self.top = 0;
        self.pad_prev = !0; // buttons held while opening (the hotkey) don't count as presses
        self.hold = (0, None);
    }

    pub fn scroll(&mut self, by: i64) {
        let max = self.items.len().saturating_sub(self.rows.max(1));
        self.top = (self.top as i64 + by).clamp(0, max as i64) as usize;
    }

    pub fn page(&self) -> i64 {
        self.rows.saturating_sub(1).max(1) as i64
    }

    /// Pad navigation for one tick. Returns true when the page should close.
    pub fn pad(&mut self, pads: &[Pad]) -> bool {
        let mut buttons = 0u32;
        let mut stick = 0.0f32;
        for p in pads {
            buttons |= p.buttons;
            for v in [p.left_y, p.right_y] {
                if v.abs() > stick.abs() {
                    stick = v;
                }
            }
        }
        let pressed = buttons & !self.pad_prev;
        self.pad_prev = buttons;
        if pressed & inp::PAD_B != 0 {
            return true;
        }
        if pressed & inp::PAD_LEFT_SHOULDER != 0 {
            self.scroll(-self.page());
        }
        if pressed & inp::PAD_RIGHT_SHOULDER != 0 {
            self.scroll(self.page());
        }
        let dir = if buttons & inp::PAD_DPAD_UP != 0 || stick > 0.5 {
            -1
        } else if buttons & inp::PAD_DPAD_DOWN != 0 || stick < -0.5 {
            1
        } else {
            0
        };
        let now = Instant::now();
        if dir == 0 {
            self.hold = (0, None);
        } else if dir != self.hold.0 {
            self.scroll(dir as i64);
            self.hold = (dir, Some(now + std::time::Duration::from_millis(350)));
        } else if self.hold.1.is_some_and(|t| now >= t) {
            self.scroll(dir as i64);
            self.hold.1 = Some(now + std::time::Duration::from_millis(70));
        }
        false
    }

    pub fn draw(&mut self, o: &Overlay, hotkey: &str) {
        let s = o.height / 1080.0;
        let px = |h: f32| {
            let (_, mh) = o.measure("Ag", 1.0);
            if mh > 0.0 { h * s / mh } else { s }
        };
        let (title, name_sz, body_sz, small) = (px(36.0), px(25.0), px(20.0), px(18.0));
        let white = [1.0, 1.0, 1.0, 1.0];
        let grey = [0.72, 0.72, 0.72, 1.0];
        let dim = [0.5, 0.5, 0.5, 1.0];
        let green = [0.063, 0.486, 0.063, 1.0];
        // panel just tall enough for whole rows (at most 900 px at 1080p)
        let row_h = 104.0 * s;
        let (head, foot) = (130.0 * s, 56.0 * s);
        self.rows = ((((900.0 * s).min(o.height - 40.0 * s) - head - foot) / row_h).floor() as usize).max(1);
        let (w, h) = ((1180.0 * s).min(o.width - 40.0 * s), head + self.rows as f32 * row_h + foot);
        let (x, y) = ((o.width - w) / 2.0, (o.height - h) / 2.0);
        o.rect(0.0, 0.0, o.width, o.height, [0.0, 0.0, 0.0, 0.55], 0.0);
        o.rect(x, y, w, h, [0.08, 0.08, 0.08, 0.97], 14.0 * s);
        o.rect(x, y, w, 8.0 * s, green, 0.0);

        // header: count, gamerscore, bar
        let unlocked = self.items.iter().filter(|i| i.unlocked).count();
        let gs_total: u64 = self.items.iter().map(|i| i.gamerscore).sum();
        let gs: u64 = self.items.iter().filter(|i| i.unlocked).map(|i| i.gamerscore).sum();
        let pad_x = 40.0 * s;
        o.text(x + pad_x, y + 34.0 * s, "Achievements", title, white, 0);
        let summary = format!("{unlocked} / {}  unlocked     {gs} / {gs_total} G", self.items.len());
        o.text(x + w - pad_x, y + 42.0 * s, &summary, name_sz, white, 2);
        let (bx, by, bw, bh) = (x + pad_x, y + 96.0 * s, w - 2.0 * pad_x, 10.0 * s);
        o.rect(bx, by, bw, bh, [0.22, 0.22, 0.22, 1.0], bh / 2.0);
        let ratio = if self.items.is_empty() { 0.0 } else { unlocked as f32 / self.items.len() as f32 };
        if ratio > 0.0 {
            o.rect(bx, by, (bw * ratio).max(bh), bh, [0.2, 0.75, 0.2, 1.0], bh / 2.0);
        }

        // list
        let list_y = y + head;
        let list_h = self.rows as f32 * row_h;
        self.scroll(0);
        let icon = 76.0 * s;
        let text_x = bx + icon + 24.0 * s;
        let right_w = 200.0 * s;
        let text_w = bw - (text_x - bx) - right_w - 20.0 * s;
        o.push_clip(x, list_y, w, list_h);
        if self.items.is_empty() {
            o.text(x + w / 2.0, list_y + 40.0 * s, "No achievement list found.", name_sz, grey, 1);
        }
        for (n, it) in self.items.iter().enumerate().skip(self.top).take(self.rows) {
            let ry = list_y + (n - self.top) as f32 * row_h;
            if n % 2 == 0 {
                o.rect(x + 16.0 * s, ry, w - 32.0 * s, row_h - 6.0 * s, [1.0, 1.0, 1.0, 0.035], 8.0 * s);
            }
            let iy = ry + (row_h - 6.0 * s - icon) / 2.0;
            let shown = it.unlocked || !it.hidden;
            match (&it.icon, shown) {
                (Some(path), true) => {
                    let tint = if it.unlocked { white } else { [0.45, 0.45, 0.45, 0.8] };
                    if !o.image(&path.to_string_lossy(), bx, iy, icon, icon, tint) {
                        o.rect(bx, iy, icon, icon, [0.2, 0.2, 0.2, 1.0], 8.0 * s);
                    }
                }
                _ => {
                    o.rect(bx, iy, icon, icon, [0.18, 0.18, 0.18, 1.0], 8.0 * s);
                    o.text(bx + icon / 2.0, iy + icon * 0.22, "?", title, dim, 1);
                }
            }
            let (name, desc) = if shown {
                (plain(&it.name), plain(if it.unlocked || it.locked_description.is_empty() || !it.hidden {
                    &it.description
                } else {
                    &it.locked_description
                }))
            } else {
                ("Hidden achievement".to_owned(), plain(if it.locked_description.is_empty() {
                    "Keep playing to reveal this achievement."
                } else {
                    &it.locked_description
                }))
            };
            let ty = ry + 14.0 * s;
            let name_col = if it.unlocked { white } else { grey };
            let name = wrap(o, &name, name_sz, text_w, 1).pop().unwrap_or_default();
            o.text(text_x, ty, &name, name_sz, name_col, 0);
            for (k, line) in wrap(o, &desc, body_sz, text_w, 2).iter().enumerate() {
                o.text(text_x, ty + (34.0 + 26.0 * k as f32) * s, line, body_sz, if it.unlocked { grey } else { dim }, 0);
            }
            let rx = bx + bw;
            o.text(rx, ty, &format!("{} G", it.gamerscore), name_sz, name_col, 2);
            if it.unlocked {
                let when = if it.unlocked_at > 0 { date(it.unlocked_at) } else { "Unlocked".to_owned() };
                o.text(rx, ty + 36.0 * s, &when, small, [0.45, 0.85, 0.45, 1.0], 2);
            } else if it.progress > 0 {
                let (pw, ph) = (150.0 * s, 8.0 * s);
                let py = ty + 44.0 * s;
                o.rect(rx - pw, py, pw, ph, [0.25, 0.25, 0.25, 1.0], ph / 2.0);
                o.rect(rx - pw, py, (pw * it.progress as f32 / 100.0).max(ph), ph, [0.75, 0.75, 0.75, 1.0], ph / 2.0);
                o.text(rx, py + 16.0 * s, &format!("{}%", it.progress), small, grey, 2);
            } else {
                o.text(rx, ty + 36.0 * s, "Locked", small, dim, 2);
            }
        }
        o.pop_clip();

        // scroll bar
        if self.items.len() > self.rows {
            let track = list_h - 8.0 * s;
            let thumb = (track * self.rows as f32 / self.items.len() as f32).max(30.0 * s);
            let max_top = (self.items.len() - self.rows) as f32;
            let ty = list_y + 4.0 * s + (track - thumb) * self.top as f32 / max_top;
            o.rect(x + w - 12.0 * s, list_y + 4.0 * s, 4.0 * s, track, [1.0, 1.0, 1.0, 0.08], 2.0 * s);
            o.rect(x + w - 12.0 * s, ty, 4.0 * s, thumb, [1.0, 1.0, 1.0, 0.45], 2.0 * s);
        }
        let hint = if hotkey.is_empty() {
            "Up / Down: scroll     LB / RB, Page Up / Down: page     B / Esc: close".to_owned()
        } else {
            format!("Up / Down: scroll     LB / RB, Page Up / Down: page     B / Esc / {hotkey}: close")
        };
        o.text(x + w / 2.0, y + h - 38.0 * s, &hint, small, grey, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ach-page-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn closest_first_then_unlocked_newest_then_locked_then_hidden() {
        let state = scratch("list");
        let mods = scratch("list-mod");
        fs::write(
            state.join("achievements.json"),
            r#"{"profiles":{"default":{"entries":{
                "19":{"unlocked":true,"unlocked_at":1797474516,"progress":100},
                "1":{"unlocked":true,"unlocked_at":1797400000,"progress":100},
                "13":{"unlocked":false,"unlocked_at":0,"progress":10},
                "20":{"unlocked":false,"unlocked_at":0,"progress":80}}}}}"#,
        )
        .unwrap();
        let items = load(&state, &mods);
        assert_eq!(items.len(), 54, "placeholder 1000 left out");
        let ids: Vec<&str> = items.iter().take(4).map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["20", "13", "19", "1"], "80% then 10% in progress, then newest unlock first");
        assert_eq!(items[1].progress, 10);
        let first_hidden = items.iter().position(|i| !i.unlocked && i.hidden).unwrap();
        assert!(items[first_hidden..].iter().all(|i| !i.unlocked && i.hidden));
        assert!(items[4..first_hidden].iter().all(|i| !i.unlocked && !i.hidden && i.progress == 0));
        assert_eq!(items.iter().map(|i| i.gamerscore).sum::<u64>(), 1000);
    }

    #[test]
    fn hidden_achievements_with_progress_stay_at_the_bottom() {
        let state = scratch("hidden");
        let mods = scratch("hidden-mod");
        let defs: Vec<serde_json::Value> = serde_json::from_str(CATALOG).unwrap();
        let hid = defs.iter().find(|d| d["hidden"] == true).unwrap()["id"].as_str().unwrap().to_owned();
        fs::write(
            state.join("achievements.json"),
            format!(r#"{{"profiles":{{"default":{{"entries":{{"{hid}":{{"unlocked":false,"progress":90}}}}}}}}}}"#),
        )
        .unwrap();
        let items = load(&state, &mods);
        let pos = items.iter().position(|i| i.id == hid).unwrap();
        assert!(items[pos..].iter().all(|i| i.hidden), "a hidden one in progress isn't moved up");
        assert!(items[0].progress == 0 || !items[0].hidden);
    }

    #[test]
    fn prefers_pengvins_real_catalog_and_its_icons() {
        let state = scratch("cat");
        let mods = scratch("cat-mod");
        let icon = state.join("x.png");
        fs::write(&icon, b"png").unwrap();
        fs::write(
            state.join("achievements_catalog.json"),
            format!(r#"[{{"id":"7","name":"Real","description":"d","gamerscore":30,"icon":"{}"}}]"#, icon.display()),
        )
        .unwrap();
        let items = load(&state, &mods);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "Real");
        assert_eq!(items[0].icon.as_deref(), Some(icon.as_path()));
        // a placeholder catalog falls back to the bundled names, icons from the mod folder
        fs::write(state.join("achievements_catalog.json"), r#"[{"id":"7","name":"Achievement #7"}]"#).unwrap();
        fs::create_dir_all(mods.join("icons")).unwrap();
        fs::write(mods.join("icons/7.png"), b"png").unwrap();
        let items = load(&state, &mods);
        assert_eq!(items.len(), 54);
        let i7 = items.iter().find(|i| i.id == "7").unwrap();
        assert_ne!(i7.name, "Achievement #7");
        assert_eq!(i7.icon.as_deref(), Some(mods.join("icons/7.png").as_path()));
    }

    #[test]
    fn picks_the_profile_with_the_latest_unlock() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"profiles":{"default":{"entries":{"1":{"unlocked":true,"unlocked_at":5}}},
                            "other":{"entries":{"2":{"unlocked":true,"unlocked_at":9}}}}}"#,
        )
        .unwrap();
        assert!(pick_profile(&v).unwrap().contains_key("2"));
        let v: serde_json::Value =
            serde_json::from_str(r#"{"profiles":{"zz":{"entries":{}},"default":{"entries":{"3":{}}}}}"#).unwrap();
        assert!(pick_profile(&v).unwrap().contains_key("3"));
    }

    #[test]
    fn plain_text_and_dates() {
        assert_eq!(plain("Complete the \u{201C}Big Catch\u{201D} mission \u{2013} it\u{2019}s done\u{2026}"), "Complete the \"Big Catch\" mission - it's done...");
        assert!(date(1797474516).ends_with(", 2026"));
    }
}
