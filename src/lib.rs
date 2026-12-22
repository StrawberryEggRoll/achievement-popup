//! Achievement pop-up for PengVIn (native mod, ABI v1).
//!
//! When PengVIn records a new unlock in `achievements.json`, this plays Meritline's Xbox
//! achievement notification inside the game: the animation comes from
//! frames pre-rendered from Meritline's Xbox notification (one folder per achievement id, `frames.json` + PNGs), drawn on
//! the game's overlay through a streaming canvas, and the unlock sound is played through the
//! game's audio. PNG decoding runs on a worker thread a few frames ahead of the overlay.
//!
//! Files, all in the mod's own folder (`host.mod_dir()`):
//!   frames  frames/<id>/ (frames.json + PNGs, from `tools/`)
//!   sounds  sounds/xbox-{normal,rare}.wav
//!   icons   icons/<id>.png
//! PengVIn's state: $XDG_STATE_HOME/PengVIn/achievements.json (+ achievements_catalog.json)
//! Test: write an achievement id into `<mod data dir>/test` (or press "Test pop-up" in
//! Pause > Settings > PengVIn > Mods).
//!
//! PengVIn has a pop-up of its own (`[title] achievement_popups`, default on). If config.toml has
//! it on, real unlocks are left to PengVIn's pop-up alone (no animation and no sound from this mod;
//! it still gives PengVIn the names, descriptions and icons). A dialog in the game (with the Xbox sound) offers to turn PengVIn's off there
//! (see `config_check`; from the next start this mod's animation is used) or to dismiss the
//! question; dismissing is remembered in `<data dir>/dismissed`.
//!
//! Names, descriptions and icons: if PengVIn's `achievements_catalog.json` is missing or still has
//! the "Achievement #N" placeholders, the mod writes its own (`assets/catalog.json`) and copies the
//! icons from `<mod folder>/icons/<id>.png` into PengVIn's `achievement_icons/` (existing files are
//! kept), so PengVIn's pop-up and launcher show the real names and badges. A real catalog is never
//! replaced.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use pengvin_mod::actions::{ActionId, KeyChord, PadChord};
use pengvin_mod::config::ConfigId;
use pengvin_mod::input::{self as inp, Pad};
use pengvin_mod::overlay::Overlay;
use pengvin_mod::{Host, LogLevel, NativeMod, declare_mod};

mod config_check;
mod page;
mod vise;

const CANVAS_W: f32 = 672.0; // Meritline's xbox canvas at 1080p
const CANVAS_H: f32 = 294.0;
const MARGIN: f32 = 16.0;
const SOUND_SLOT: u32 = 7;
/// 54 names/descriptions/gamerscores (+ PengVIn's id 1000), in PengVIn's catalog format.
const CATALOG: &str = include_str!("../assets/catalog.json");

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/home/steamheadless".into())
}
/// Same rule as PengVIn's `paths::state_home`: XDG_STATE_HOME only if it is absolute.
fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".local/state"))
        .join("PengVIn")
}

fn read_json(p: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&fs::read(p).ok()?).ok()
}

fn unlocked_ids(store: &Path) -> Option<HashSet<String>> {
    let v = read_json(store)?;
    let mut out = HashSet::new();
    for (_, prof) in v.get("profiles")?.as_object()? {
        if let Some(entries) = prof.get("entries").and_then(|e| e.as_object()) {
            for (id, e) in entries {
                if e.get("unlocked").and_then(|u| u.as_bool()) == Some(true) {
                    out.insert(id.clone());
                }
            }
        }
    }
    Some(out)
}

fn catalog_gamerscore(c: &serde_json::Value, id: &str) -> Option<u64> {
    c.as_array()?
        .iter()
        .find(|d| d.get("id").and_then(|i| i.as_str()) == Some(id))?
        .get("gamerscore")?
        .as_u64()
}

fn gamerscore(id: &str) -> u64 {
    serde_json::from_str(CATALOG)
        .ok()
        .and_then(|c| catalog_gamerscore(&c, id))
        .or_else(|| read_json(&state_dir().join("achievements_catalog.json")).and_then(|c| catalog_gamerscore(&c, id)))
        .unwrap_or(0)
}

/// PengVIn's rule (`is_catalog_populated_in`): some entry has a real name.
fn catalog_populated(text: &str) -> bool {
    let Ok(serde_json::Value::Array(defs)) = serde_json::from_str::<serde_json::Value>(text) else {
        return false;
    };
    defs.iter().any(|d| {
        let id = d.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("");
        !name.trim().is_empty() && name != format!("Achievement #{id}")
    })
}

/// Writes the bundled catalog (with icons copied from `icon_src`) if PengVIn has none with real
/// names. Returns what it did.
fn install_catalog(dir: &Path, icon_src: &Path) -> Result<bool, String> {
    let path = dir.join("achievements_catalog.json");
    if fs::read_to_string(&path).is_ok_and(|t| catalog_populated(&t)) {
        return Ok(false);
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut defs: Vec<serde_json::Value> = serde_json::from_str(CATALOG).map_err(|e| e.to_string())?;
    let icon_dir = dir.join("achievement_icons");
    for d in &mut defs {
        let id = d["id"].as_str().unwrap_or_default().to_owned();
        let (src, dst) = (icon_src.join(format!("{id}.png")), icon_dir.join(format!("{id}.png")));
        if !dst.exists() && src.exists() {
            let _ = fs::create_dir_all(&icon_dir);
            let tmp = icon_dir.join(format!(".{id}.png.achievement-popup.tmp"));
            if fs::copy(&src, &tmp).and_then(|_| fs::rename(&tmp, &dst)).is_err() {
                let _ = fs::remove_file(&tmp);
            }
        }
        if dst.exists() {
            d["icon"] = dst.to_string_lossy().into_owned().into();
        }
    }
    let text = serde_json::to_string_pretty(&defs).map_err(|e| e.to_string())?;
    let tmp = dir.join(".achievements_catalog.json.achievement-popup.tmp");
    let write = || -> std::io::Result<()> {
        fs::write(&tmp, &text)?;
        fs::File::open(&tmp)?.sync_all()?;
        fs::rename(&tmp, &path)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(true)
}

struct Meta {
    fps: f64,
    frames: usize,
    files: Vec<Option<String>>,
    bbox: [f32; 4],
    scale: f32,
}

fn load_meta(dir: &Path) -> Option<Meta> {
    let v = read_json(&dir.join("frames.json"))?;
    let files: Vec<Option<String>> = v
        .get("files")?
        .as_array()?
        .iter()
        .map(|f| f.as_str().map(str::to_owned))
        .collect();
    let b: Vec<f32> = v.get("bbox")?.as_array()?.iter().filter_map(|x| x.as_f64()).map(|x| x as f32).collect();
    if b.len() != 4 {
        return None;
    }
    Some(Meta {
        fps: v.get("fps")?.as_f64()?,
        frames: v.get("frames")?.as_u64()? as usize,
        files,
        bbox: [b[0], b[1], b[2], b[3]],
        scale: v.get("scale").and_then(|s| s.as_f64()).unwrap_or(1.0) as f32,
    })
}

/// Any 8-bit PNG (RGBA, RGB, grey, or palette with transparency as pngquant writes) as RGBA.
fn decode_png(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let mut dec = png::Decoder::new(fs::File::open(path).ok()?);
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let px = (info.width * info.height) as usize;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf.chunks_exact(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    (rgba.len() == px * 4).then_some((info.width, info.height, rgba))
}

/// A decoded frame for overlay index `idx` (`None` pixels = nothing to draw).
struct Frame {
    idx: usize,
    px: Option<(u32, u32, Vec<u8>)>,
}

fn decoder(dir: PathBuf, files: Vec<Option<String>>, tx: SyncSender<Frame>, stop: Arc<AtomicBool>) {
    let mut last: Option<&String> = None;
    for (i, f) in files.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if i > 0 && f.as_ref() == last && f.is_some() {
            continue; // same picture as the previous index
        }
        last = f.as_ref();
        let px = f.as_ref().and_then(|name| decode_png(&dir.join(name)));
        if tx.send(Frame { idx: i, px }).is_err() {
            return;
        }
    }
}

struct Playing {
    meta: Meta,
    rx: Receiver<Frame>,
    stop: Arc<AtomicBool>,
    start: Option<Instant>,
    next: Option<Frame>,
    visible: bool,
    sound: PathBuf,
    done_decoding: bool,
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct State {
    playing: Option<Playing>,
    canvas: Option<(u32, u32, u32)>, // id, w, h
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Hidden,
    /// Shown once the player has been in the world for a few seconds (the overlay isn't visible
    /// on PengVIn's start screen, and input there belongs to it).
    Pending,
    Open,
    /// Editing config.toml on a worker thread.
    Working,
    /// Showing the result until the given time.
    Result(Instant),
}

struct Dialog {
    phase: Phase,
    /// When the tick first reported the player in the world.
    ready_since: Option<Instant>,
    sel: usize,
    buttons: [[f32; 4]; 2],
    message: String,
    ok: bool,
    pad_prev: u32,
    stick_prev: i32,
    mouse_prev: u8,
}

struct Popup {
    host: Host,
    queue: Arc<Mutex<VecDeque<(String, bool)>>>,
    state: Mutex<State>,
    dialog: Arc<Mutex<Dialog>>,
    /// PengVIn's own pop-up is on this session: real unlocks are left to it (nothing from this mod).
    pengvin_shows: bool,
    test_id: AtomicU64,
    volume_bits: AtomicU64,
    /// The achievements page (see `page`).
    page: Mutex<page::Page>,
    /// The "Show achievements" hotkey action (0 = not registered).
    action: AtomicU32,
}

const BUTTON_LABELS: [&str; 2] = ["Turn off PengVIn's pop-up", "Dismiss"];
const PAD_LEFTISH: u32 = inp::PAD_DPAD_LEFT | inp::PAD_DPAD_UP | inp::PAD_LEFT_SHOULDER;
const PAD_RIGHTISH: u32 = inp::PAD_DPAD_RIGHT | inp::PAD_DPAD_DOWN | inp::PAD_RIGHT_SHOULDER;

fn dismissed_file(host: &Host) -> PathBuf {
    PathBuf::from(host.data_dir()).join("dismissed")
}

/// Pending if config.toml has PengVIn's own pop-up on (and the question wasn't dismissed).
fn check_config(host: &Host, ignore_dismissed: bool) -> Phase {
    if !ignore_dismissed && dismissed_file(host).exists() {
        return Phase::Hidden;
    }
    let file = config_check::config_file();
    let text = fs::read_to_string(&file).unwrap_or_default();
    match config_check::popups_on(&text) {
        Some(true) => {
            host.log(LogLevel::Info, &format!("PengVIn's own achievement pop-up is on in {}", file.display()));
            Phase::Pending
        }
        Some(false) => Phase::Hidden,
        None => {
            host.log(LogLevel::Warn, &format!("{} doesn't parse; not checking the pop-up setting", file.display()));
            Phase::Hidden
        }
    }
}

/// Polls PengVIn's achievement store and queues every id that turns `unlocked` after the
/// mod started (unlocks from before are the baseline and never pop up).
fn watcher(queue: Arc<Mutex<VecDeque<(String, bool)>>>, test_file: PathBuf, store: PathBuf) {
    // Baseline: no file yet = nothing unlocked; a file that doesn't parse is retried.
    let mut seen = loop {
        if !store.exists() {
            break HashSet::new();
        }
        if let Some(ids) = unlocked_ids(&store) {
            break ids;
        }
        thread::sleep(Duration::from_millis(400));
    };
    let mut last: Option<(SystemTime, u64)> = None;
    loop {
        thread::sleep(Duration::from_millis(400));
        if let Ok(id) = fs::read_to_string(&test_file) {
            let _ = fs::remove_file(&test_file);
            let id = id.trim().to_owned();
            if !id.is_empty() {
                queue.lock().unwrap().push_back((id, true));
            }
        }
        let key = fs::metadata(&store).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        if key.is_none() || key == last {
            continue;
        }
        // only remember this version once it parsed, so a half-read file is read again
        if let Some(now) = unlocked_ids(&store) {
            last = key;
            let mut new: Vec<String> = now.difference(&seen).cloned().collect();
            new.sort_by_key(|s| s.parse::<u64>().unwrap_or(u64::MAX));
            queue.lock().unwrap().extend(new.into_iter().map(|id| (id, false)));
            seen = now;
        }
    }
}

impl Popup {
    fn assets(&self) -> PathBuf {
        PathBuf::from(self.host.mod_dir())
    }

    fn start(&self, id: &str) -> Option<Playing> {
        let dir = self.assets().join("frames").join(id);
        let Some(meta) = load_meta(&dir) else {
            self.host.log(LogLevel::Warn, &format!("no pre-rendered pop-up for achievement {id} in {}", dir.display()));
            return None;
        };
        let (tx, rx) = sync_channel(6);
        let stop = Arc::new(AtomicBool::new(false));
        let files = meta.files.clone();
        let s2 = stop.clone();
        thread::Builder::new()
            .name("achievement-popup-decode".into())
            .spawn(move || decoder(dir, files, tx, s2))
            .ok()?;
        let rare = gamerscore(id) >= 40;
        let sound = self.assets().join("sounds").join(if rare { "xbox-rare.wav" } else { "xbox-normal.wav" });
        self.host.log(LogLevel::Info, &format!("achievement {id}: playing pop-up (rare={rare})"));
        Some(Playing { meta, rx, stop, start: None, next: None, visible: false, sound, done_decoding: false })
    }

    fn draw(&self, surface: &Overlay) {
        let mut st = self.state.lock().unwrap();
        if st.playing.is_none() {
            let item = self.queue.lock().unwrap().pop_front();
            let Some((id, test)) = item else { return };
            if self.pengvin_shows && !test {
                self.host.log(LogLevel::Info, &format!("achievement {id}: left to PengVIn's own pop-up"));
                return;
            }
            st.playing = self.start(&id);
            if st.playing.is_none() {
                return;
            }
        }
        let State { playing, canvas } = &mut *st;
        let p = playing.as_mut().unwrap();
        let now = Instant::now();
        let start = *p.start.get_or_insert_with(|| {
            let vol = f64::from_bits(self.volume_bits.load(Ordering::Relaxed)) as f32;
            if vol > 0.0 && !self.host.audio().play_file(SOUND_SLOT, &p.sound.to_string_lossy(), vol) {
                self.host.log(LogLevel::Warn, &format!("could not play {}", p.sound.display()));
            }
            now
        });
        let target = ((now - start).as_secs_f64() * p.meta.fps) as usize;
        if target >= p.meta.frames {
            if let Some((id, _, _)) = canvas.take() {
                surface.canvas_destroy(id);
            }
            *playing = None;
            return;
        }
        // take every decoded frame up to the current index; upload the newest one
        let mut newest: Option<Frame> = None;
        loop {
            if p.next.is_none() && !p.done_decoding {
                match p.rx.try_recv() {
                    Ok(f) => p.next = Some(f),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        p.done_decoding = true;
                        break;
                    }
                }
            }
            match &p.next {
                Some(f) if f.idx <= target => newest = p.next.take(),
                _ => break,
            }
        }
        if let Some(f) = newest {
            match f.px {
                None => p.visible = false,
                Some((w, h, px)) => {
                    if canvas.is_none_or(|(_, cw, ch)| cw != w || ch != h) {
                        if let Some((id, _, _)) = canvas.take() {
                            surface.canvas_destroy(id);
                        }
                        *canvas = surface.canvas_create(w, h).map(|id| (id, w, h));
                    }
                    if let Some((id, _, _)) = *canvas {
                        p.visible = surface.canvas_update(id, &px, w * 4);
                    }
                }
            }
        }
        if !p.visible {
            return;
        }
        let Some((id, w, h)) = *canvas else { return };
        let s = surface.height / 1080.0;
        let rs = p.meta.scale;
        let ox = (surface.width - CANVAS_W * s) / 2.0;
        let oy = surface.height - CANVAS_H * s - MARGIN * s;
        let [bx, by, _, _] = p.meta.bbox;
        surface.canvas_draw(id, ox + bx / rs * s, oy + by / rs * s, w as f32 / rs * s, h as f32 / rs * s, [1.0, 1.0, 1.0, 1.0]);
    }
}

impl Popup {
    fn toggle_page(&self) {
        let phase = self.dialog.lock().unwrap().phase;
        if !matches!(phase, Phase::Hidden | Phase::Pending) {
            return; // the config dialog has the screen
        }
        let mut p = self.page.lock().unwrap();
        if p.open {
            self.close_page(&mut p);
        } else {
            p.show(Path::new(self.host.mod_dir()));
            self.host.input().focus(true);
            self.host.input().set_cursor_visible(false);
            self.host.log(LogLevel::Info, "showing the achievements page");
        }
    }

    fn close_page(&self, p: &mut page::Page) {
        p.open = false;
        self.host.input().focus(false);
    }

    fn hotkey_text(&self) -> String {
        match self.action.load(Ordering::Relaxed) {
            0 => String::new(),
            // the host names the pad's Start/Select buttons Menu/View
            id => self.host.actions_ext().format_binding(id).unwrap_or_default().replace("Menu+View", "Start+Select"),
        }
    }

    fn page_input(&self) {
        let mut p = self.page.lock().unwrap();
        if !p.open {
            return;
        }
        let input = self.host.input();
        input.block_title(inp::BLOCK_KEYBOARD | inp::BLOCK_ALL_PAD | inp::BLOCK_MOUSE);
        let pads: Vec<Pad> = (0..4).filter_map(|i| input.pad_state(i)).collect();
        if p.pad(&pads) {
            self.close_page(&mut p);
        }
    }

    fn close_dialog(&self, d: &mut Dialog) {
        d.phase = Phase::Hidden;
        self.host.input().set_cursor_visible(false);
        self.host.input().focus(false);
    }

    fn activate(&self, d: &mut Dialog, which: usize) {
        if d.phase != Phase::Open {
            return;
        }
        if which == 1 {
            let _ = fs::write(dismissed_file(&self.host), "dismissed in game\n");
            self.host.log(LogLevel::Info, "config check dismissed");
            self.close_dialog(d);
            return;
        }
        d.phase = Phase::Working;
        let dialog = self.dialog.clone();
        let host = self.host;
        thread::spawn(move || {
            let file = config_check::config_file();
            let (ok, msg) = match config_check::apply(&file) {
                Ok(config_check::Outcome::TurnedOff { backup }) => {
                    host.log(
                        LogLevel::Info,
                        &format!("turned off achievement_popups in {} (backup {:?})", file.display(), backup),
                    );
                    (true, "Done. PengVIn's own pop-up is off from the next game start.".to_owned())
                }
                Ok(config_check::Outcome::AlreadyOff) => (true, "It's already off in config.toml.".to_owned()),
                Err(e) => {
                    host.log(LogLevel::Warn, &format!("couldn't change {}: {e}", file.display()));
                    (false, format!("Couldn't change config.toml: {e}"))
                }
            };
            let mut d = dialog.lock().unwrap();
            d.ok = ok;
            d.message = msg;
            d.phase = Phase::Result(Instant::now() + Duration::from_secs(if ok { 4 } else { 10 }));
        });
    }

    fn dialog_input(&self, player_ready: bool) {
        let mut d = self.dialog.lock().unwrap();
        if player_ready {
            d.ready_since.get_or_insert_with(Instant::now);
        } else {
            d.ready_since = None;
        }
        match d.phase {
            Phase::Open | Phase::Working => {}
            Phase::Result(until) => {
                if Instant::now() >= until {
                    self.close_dialog(&mut d);
                } else {
                    self.host.input().block_title(inp::BLOCK_KEYBOARD | inp::BLOCK_ALL_PAD | inp::BLOCK_MOUSE);
                }
                return;
            }
            _ => return,
        }
        let input = self.host.input();
        input.block_title(inp::BLOCK_KEYBOARD | inp::BLOCK_ALL_PAD | inp::BLOCK_MOUSE);
        let mut buttons = 0u32;
        let mut stick = 0.0f32;
        for slot in 0..4 {
            if let Some(Pad { buttons: b, left_x, .. }) = input.pad_state(slot) {
                buttons |= b;
                if left_x.abs() > stick.abs() {
                    stick = left_x;
                }
            }
        }
        let pressed = buttons & !d.pad_prev;
        d.pad_prev = buttons;
        let stick_dir = if stick < -0.6 { -1 } else if stick > 0.6 { 1 } else { 0 };
        let stick_edge = if stick_dir != d.stick_prev { stick_dir } else { 0 };
        d.stick_prev = stick_dir;
        if pressed & PAD_LEFTISH != 0 || stick_edge < 0 {
            d.sel = 0;
        }
        if pressed & PAD_RIGHTISH != 0 || stick_edge > 0 {
            d.sel = 1;
        }
        // the pointer picks the button it moves onto (a resting cursor doesn't fight the pad)
        if let Some((x, y)) = input.pointer_pos()
            && self.pointer_moved(x, y)
            && let Some(i) = d.buttons.iter().position(|r| x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3])
        {
            d.sel = i;
        }
        if pressed & inp::PAD_A != 0 {
            let sel = d.sel;
            self.activate(&mut d, sel);
        } else if pressed & inp::PAD_B != 0 {
            self.activate(&mut d, 1);
        }
    }

    /// True when the pointer moved since the last call (so a resting cursor doesn't fight the pad).
    fn pointer_moved(&self, x: f32, y: f32) -> bool {
        static LAST: Mutex<(f32, f32)> = Mutex::new((f32::NAN, f32::NAN));
        let mut last = LAST.lock().unwrap();
        let moved = (last.0 - x).abs() > 0.5 || (last.1 - y).abs() > 0.5 || last.0.is_nan();
        *last = (x, y);
        moved
    }

    /// Draws the dialog; true while it is on screen (achievement pop-ups wait meanwhile).
    fn draw_dialog(&self, o: &Overlay) -> bool {
        let mut d = self.dialog.lock().unwrap();
        match d.phase {
            Phase::Hidden => return false,
            Phase::Pending => {
                if !d.ready_since.is_some_and(|t| t.elapsed() >= Duration::from_secs(4)) {
                    return false;
                }
                d.phase = Phase::Open;
                d.sel = 0;
                let input = self.host.input();
                input.focus(true);
                input.set_cursor_visible(true);
                let vol = f64::from_bits(self.volume_bits.load(Ordering::Relaxed)) as f32;
                let sound = self.assets().join("sounds/xbox-normal.wav");
                if vol > 0.0 && !self.host.audio().play_file(SOUND_SLOT, &sound.to_string_lossy(), vol) {
                    self.host.log(LogLevel::Warn, &format!("could not play {}", sound.display()));
                }
                self.host.log(LogLevel::Info, "showing the config check");
            }
            _ => {}
        }
        let s = o.height / 1080.0;
        let px = |h: f32| {
            let (_, mh) = o.measure("Ag", 1.0);
            if mh > 0.0 { h * s / mh } else { s }
        };
        let (big, normal, small) = (px(34.0), px(24.0), px(20.0));
        let (w, h) = (900.0 * s, 330.0 * s);
        let (x, y) = ((o.width - w) / 2.0, (o.height - h) / 2.0);
        let green = [0.063, 0.486, 0.063, 1.0];
        let white = [1.0, 1.0, 1.0, 1.0];
        let grey = [0.78, 0.78, 0.78, 1.0];
        o.rect(0.0, 0.0, o.width, o.height, [0.0, 0.0, 0.0, 0.45], 0.0);
        o.rect(x, y, w, h, [0.09, 0.09, 0.09, 0.97], 14.0 * s);
        o.rect(x, y, w, 8.0 * s, green, 0.0);
        let title = match d.phase {
            Phase::Result(_) if d.ok => "PengVIn's own achievement pop-up is off",
            Phase::Result(_) => "Couldn't turn off PengVIn's pop-up",
            _ => "PengVIn's own achievement pop-up is on",
        };
        o.text(x + 40.0 * s, y + 40.0 * s, title, big, white, 0);
        match d.phase {
            Phase::Result(_) | Phase::Working => {
                let msg = if d.phase == Phase::Working { "Changing config.toml..." } else { d.message.as_str() };
                let col = if d.ok || d.phase == Phase::Working { white } else { [1.0, 0.55, 0.45, 1.0] };
                o.text(x + 40.0 * s, y + 130.0 * s, msg, normal, col, 0);
                if !d.ok && d.phase != Phase::Working {
                    o.text(
                        x + 40.0 * s,
                        y + 175.0 * s,
                        "Set achievement_popups = false under [title] in ~/.config/PengVIn/config.toml.",
                        small,
                        grey,
                        0,
                    );
                }
                d.buttons = [[0.0; 4]; 2];
                return true;
            }
            _ => {}
        }
        let lines = [
            "Unlocks now show PengVIn's own pop-up. Turn it off to get the animated",
            "Xbox pop-up with its sound instead? Only achievement_popups in config.toml",
            "is changed (a backup is kept); it applies from the next start.",
        ];
        for (i, l) in lines.iter().enumerate() {
            o.text(x + 40.0 * s, y + (100.0 + 34.0 * i as f32) * s, l, normal, grey, 0);
        }
        let (bw, bh, gap) = (390.0 * s, 64.0 * s, 40.0 * s);
        let by = y + h - bh - 54.0 * s;
        for i in 0..2 {
            let bx = x + 40.0 * s + i as f32 * (bw + gap);
            d.buttons[i] = [bx, by, bw, bh];
            let selected = d.sel == i;
            let fill = if selected { green } else { [0.2, 0.2, 0.2, 1.0] };
            o.rect(bx, by, bw, bh, fill, 8.0 * s);
            if selected {
                o.outline(bx - 3.0 * s, by - 3.0 * s, bw + 6.0 * s, bh + 6.0 * s, white, 10.0 * s, 3.0 * s);
            }
            let (_, th) = o.measure(BUTTON_LABELS[i], normal);
            o.text(bx + bw / 2.0, by + (bh - th) / 2.0, BUTTON_LABELS[i], normal, white, 1);
        }
        o.text(x + w / 2.0, y + h - 36.0 * s, "A / Enter: choose     B / Esc: dismiss", small, grey, 1);
        true
    }
}

impl NativeMod for Popup {
    const HAS_OVERLAY: bool = true;
    const HAS_KEY_LISTENER: bool = true;
    const HAS_MOUSE_LISTENER: bool = true;

    fn init(host: Host) -> Result<Self, String> {
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let q2 = queue.clone();
        let test_file = PathBuf::from(host.data_dir()).join("test");
        let _ = fs::create_dir_all(host.data_dir());
        let store = state_dir().join("achievements.json");
        thread::Builder::new()
            .name("achievement-popup-watch".into())
            .spawn(move || watcher(q2, test_file, store))
            .map_err(|e| e.to_string())?;
        host.log(LogLevel::Info, &format!("achievement-popup loaded; watching {}", state_dir().join("achievements.json").display()));
        let phase = check_config(&host, false);
        let pengvin_shows = config_check::popups_on(&fs::read_to_string(config_check::config_file()).unwrap_or_default()) == Some(true);
        if pengvin_shows {
            host.log(LogLevel::Info, "PengVIn's own pop-up is on: real unlocks are left to it (no animation or sound from this mod)");
        }
        match install_catalog(&state_dir(), &Path::new(host.mod_dir()).join("icons")) {
            Ok(true) => host.log(LogLevel::Info, "installed achievement names and descriptions for PengVIn"),
            Ok(false) => {}
            Err(e) => host.log(LogLevel::Warn, &format!("couldn't install the achievement catalog: {e}")),
        }
        Ok(Self {
            host,
            queue,
            state: Mutex::new(State { playing: None, canvas: None }),
            pengvin_shows,
            dialog: Arc::new(Mutex::new(Dialog {
                phase,
                ready_since: None,
                sel: 0,
                buttons: [[0.0; 4]; 2],
                message: String::new(),
                ok: true,
                pad_prev: 0,
                stick_prev: 0,
                mouse_prev: 0,
            })),
            test_id: AtomicU64::new(1),
            volume_bits: AtomicU64::new(1.0f64.to_bits()),
            page: Mutex::new(page::Page::new()),
            action: AtomicU32::new(0),
        })
    }

    fn register(&self, host: Host) -> Result<(), String> {
        let user = std::ptr::from_ref(self) as usize;
        let cfg = host.config();
        if let Some(id) = cfg.register_float(
            "volume",
            "Sound volume",
            "Volume of the unlock sound (0 = off).",
            1.0,
            0.0,
            2.0,
            0.1,
            Some(on_volume),
            user,
        ) {
            self.volume_bits.store(cfg.get_float(id).to_bits(), Ordering::Relaxed);
        }
        cfg.register_button(
            "show",
            "Show achievements",
            "Lists every achievement with its progress (also on the Show achievements hotkey).",
            on_show,
            user,
        );
        cfg.register_button("test", "Test pop-up", "Plays an achievement pop-up now.", on_test, user);
        cfg.register_button(
            "check",
            "Check PengVIn's pop-up setting",
            "Asks again (in the game) whether to turn off PengVIn's own achievement pop-up, if it is on.",
            on_check,
            user,
        );
        // Shift+Esc, and Start held then Select on a pad; players can rebind both in PengVIn's
        // Hotkeys tab. The host keeps the chord's keys/buttons from the game.
        match host
            .actions()
            .action("show-achievements", "Show achievements")
            .description("Opens the list of all achievements.")
            .default_key(KeyChord::new(inp::VK_ESCAPE, inp::MOD_SHIFT))
            .default_pad(PadChord::new(inp::PAD_MENU | inp::PAD_VIEW))
            .on_trigger(on_action, user)
        {
            Some(id) => self.action.store(id, Ordering::Relaxed),
            None => host.log(LogLevel::Warn, "couldn't register the Show achievements hotkey"),
        }
        // "Achievements" row in the game's pause menu, if VISE is installed (see `vise`)
        vise::attach(host, vise::Callbacks { open: vise_open, is_open: vise_is_open, user });
        Ok(())
    }

    fn tick(&self, frame: u32, _dt: f64, player_ready: bool) {
        self.dialog_input(player_ready);
        // test hook: `<data dir>/page` toggles the achievements page
        if frame % 30 == 0 {
            let f = PathBuf::from(self.host.data_dir()).join("page");
            if fs::remove_file(&f).is_ok() {
                self.toggle_page();
            }
        }
        self.page_input();
    }

    fn overlay(&self, surface: &Overlay) {
        if self.draw_dialog(surface) {
            return;
        }
        {
            let mut p = self.page.lock().unwrap();
            if p.open {
                let hotkey = self.hotkey_text();
                p.draw(surface, &hotkey);
            }
        }
        self.draw(surface);
    }

    fn on_key(&self, vk: u8, down: bool, _repeats: u16, _modifiers: u8) -> bool {
        {
            let mut p = self.page.lock().unwrap();
            if p.open {
                if down {
                    match vk {
                        inp::VK_UP => p.scroll(-1),
                        inp::VK_DOWN => p.scroll(1),
                        inp::VK_PRIOR => {
                            let n = p.page();
                            p.scroll(-n)
                        }
                        inp::VK_NEXT => {
                            let n = p.page();
                            p.scroll(n)
                        }
                        inp::VK_HOME => p.scroll(-10_000),
                        inp::VK_END => p.scroll(10_000),
                        inp::VK_ESCAPE | inp::VK_BACK => self.close_page(&mut p),
                        _ => {}
                    }
                }
                return true;
            }
        }
        let mut d = self.dialog.lock().unwrap();
        match d.phase {
            Phase::Open => {}
            Phase::Working | Phase::Result(_) => return true,
            _ => return false,
        }
        if down {
            match vk {
                inp::VK_LEFT | inp::VK_UP => d.sel = 0,
                inp::VK_RIGHT | inp::VK_DOWN => d.sel = 1,
                inp::VK_TAB => d.sel = 1 - d.sel,
                inp::VK_RETURN | inp::VK_SPACE => {
                    let sel = d.sel;
                    self.activate(&mut d, sel);
                }
                inp::VK_ESCAPE => self.activate(&mut d, 1),
                _ => {}
            }
        }
        true
    }

    fn on_mouse(&self, buttons: u8, _dx: i32, _dy: i32, wheel: i32) -> bool {
        {
            let mut p = self.page.lock().unwrap();
            if p.open {
                if wheel != 0 {
                    // one notch (120) = three rows; positive wheel = up
                    let rows = -(wheel as i64 * 3 / 120).clamp(-30, 30);
                    p.scroll(if rows == 0 { -(wheel.signum() as i64) } else { rows });
                }
                return true;
            }
        }
        let mut d = self.dialog.lock().unwrap();
        let pressed = buttons & !d.mouse_prev;
        d.mouse_prev = buttons;
        match d.phase {
            Phase::Open => {}
            Phase::Working | Phase::Result(_) => return true,
            _ => return false,
        }
        if pressed & 1 != 0
            && let Some((x, y)) = self.host.input().pointer_pos()
        {
            let hit = d.buttons.iter().position(|r| x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3]);
            if let Some(i) = hit {
                d.sel = i;
                self.activate(&mut d, i);
            }
        }
        true
    }

    fn shutdown(&self) {
        vise::detach();
        if let Ok(mut p) = self.page.lock()
            && p.open
        {
            self.close_page(&mut p);
        }
        if let Ok(mut st) = self.state.lock() {
            st.playing = None;
        }
        if let Ok(mut d) = self.dialog.lock()
            && d.phase != Phase::Hidden
        {
            self.close_dialog(&mut d);
        }
    }
}

fn vise_open(user: usize) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if user == 0 {
            return false;
        }
        // SAFETY: `user` is the live mod registered in `register`; vise::detach runs in shutdown.
        let m = unsafe { &*(user as *const Popup) };
        if !m.page.lock().unwrap().open {
            m.toggle_page();
        }
        m.page.lock().unwrap().open
    }))
    .unwrap_or(false)
}

fn vise_is_open(user: usize) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: as in `vise_open`.
        user != 0 && unsafe { &*(user as *const Popup) }.page.lock().unwrap().open
    }))
    .unwrap_or(false)
}

unsafe extern "C" fn on_volume(user: usize, _id: ConfigId, value: f64) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if user != 0 {
            // SAFETY: `user` is the live mod registered in `register`.
            let m = unsafe { &*(user as *const Popup) };
            m.volume_bits.store(value.to_bits(), Ordering::Relaxed);
        }
    }));
}

unsafe extern "C" fn on_show(user: usize, _id: ConfigId) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if user != 0 {
            // SAFETY: `user` is the live mod registered in `register`.
            let m = unsafe { &*(user as *const Popup) };
            if !m.page.lock().unwrap().open {
                m.toggle_page();
            }
        }
    }));
}

unsafe extern "C" fn on_action(user: usize, _id: ActionId) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if user != 0 {
            // SAFETY: `user` is the live mod registered in `register`.
            let m = unsafe { &*(user as *const Popup) };
            m.toggle_page();
        }
    }));
}

unsafe extern "C" fn on_test(user: usize, _id: ConfigId) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if user != 0 {
            // SAFETY: `user` is the live mod registered in `register`.
            let m = unsafe { &*(user as *const Popup) };
            // cycle through the achievements so each press shows a different one
            let n = m.test_id.fetch_add(1, Ordering::Relaxed);
            let id = ((n - 1) % 54 + 1).to_string();
            m.queue.lock().unwrap().push_back((id, true));
        }
    }));
}

unsafe extern "C" fn on_check(user: usize, _id: ConfigId) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if user != 0 {
            // SAFETY: `user` is the live mod registered in `register`.
            let m = unsafe { &*(user as *const Popup) };
            let _ = fs::remove_file(dismissed_file(&m.host));
            let phase = check_config(&m.host, true);
            let mut d = m.dialog.lock().unwrap();
            if d.phase == Phase::Hidden {
                d.phase = phase;
                d.ready_since = None;
            }
            if phase == Phase::Hidden {
                m.host.log(LogLevel::Info, "config check: PengVIn's own pop-up is already off");
            }
        }
    }));
}

declare_mod!(Popup);

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes the store the way PengVIn does (temp file in the same folder, then rename).
    fn write_store(dir: &Path, entries: &[(&str, bool, u32)]) {
        let mut e = serde_json::Map::new();
        for (id, unlocked, progress) in entries {
            e.insert(
                id.to_string(),
                serde_json::json!({"unlocked": unlocked, "unlocked_at": if *unlocked { 1797474516u64 } else { 0 }, "progress": progress}),
            );
        }
        let v = serde_json::json!({"profiles": {"default": {"entries": e}}, "discovered": []});
        let tmp = dir.join(".achievements.json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
        fs::rename(&tmp, dir.join("achievements.json")).unwrap();
    }

    fn start(dir: &Path) -> Arc<Mutex<VecDeque<(String, bool)>>> {
        let q = Arc::new(Mutex::new(VecDeque::new()));
        let (q2, test, store) = (q.clone(), dir.join("test"), dir.join("achievements.json"));
        thread::spawn(move || watcher(q2, test, store));
        thread::sleep(Duration::from_millis(1000));
        q
    }

    fn settle() {
        thread::sleep(Duration::from_millis(1200));
    }

    /// Queued ids; test requests show as `test:<id>`.
    fn drain(q: &Arc<Mutex<VecDeque<(String, bool)>>>) -> Vec<String> {
        q.lock().unwrap().drain(..).map(|(id, test)| if test { format!("test:{id}") } else { id }).collect()
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("achievement-popup-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn new_unlocks_pop_up_once_and_old_ones_never() {
        let d = scratch("existing");
        write_store(&d, &[("1", true, 100), ("13", false, 10)]);
        let q = start(&d);
        assert!(drain(&q).is_empty(), "an unlock from before the game started popped up");

        write_store(&d, &[("1", true, 100), ("13", false, 11)]); // progress only
        settle();
        assert!(drain(&q).is_empty(), "progress without an unlock popped up");

        write_store(&d, &[("1", true, 100), ("13", true, 100)]);
        settle();
        assert_eq!(drain(&q), ["13"]);

        write_store(&d, &[("1", true, 100), ("13", true, 100), ("15", false, 12)]); // unrelated rewrite
        settle();
        assert!(drain(&q).is_empty(), "an achievement popped up twice");

        write_store(&d, &[("1", true, 100), ("13", true, 100), ("15", true, 100), ("9", true, 100)]);
        settle();
        assert_eq!(drain(&q), ["9", "15"], "two unlocks at once should both play, lowest id first");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn first_ever_unlock_creates_the_file_and_pops_up() {
        let d = scratch("fresh");
        let q = start(&d);
        write_store(&d, &[("1", true, 100)]);
        settle();
        assert_eq!(drain(&q), ["1"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn half_written_file_is_read_again() {
        let d = scratch("partial");
        write_store(&d, &[("1", true, 100)]);
        let q = start(&d);
        fs::write(d.join("achievements.json"), b"{\"profiles\": {\"default\": {\"ent").unwrap();
        settle();
        assert!(drain(&q).is_empty());
        write_store(&d, &[("1", true, 100), ("2", true, 100)]);
        settle();
        assert_eq!(drain(&q), ["2"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn test_file_queues_its_id() {
        let d = scratch("testfile");
        let q = start(&d);
        fs::write(d.join("test"), "34\n").unwrap();
        settle();
        assert_eq!(drain(&q), ["test:34"]);
        assert!(!d.join("test").exists());
        let _ = fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn bundled_catalog_is_complete() {
        let c: serde_json::Value = serde_json::from_str(CATALOG).unwrap();
        let defs = c.as_array().unwrap();
        assert_eq!(defs.len(), 55);
        let total: u64 = defs.iter().map(|d| d["gamerscore"].as_u64().unwrap()).sum();
        assert_eq!(total, 1000);
        assert!(catalog_populated(CATALOG));
        assert_eq!(gamerscore("6"), 50);
        assert_eq!(gamerscore("34"), 20);
    }

    #[test]
    fn installs_only_over_missing_or_placeholder_catalogs() {
        let d = std::env::temp_dir().join(format!("achievement-popup-cat-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
        assert_eq!(install_catalog(&d, &icons), Ok(true), "missing");
        let cat: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(d.join("achievements_catalog.json")).unwrap()).unwrap();
        let defs = cat.as_array().unwrap();
        assert_eq!(defs.len(), 55);
        assert_eq!(defs[0]["name"], "Like paradise");
        let with_icon = defs.iter().filter(|x| x["icon"].is_string()).count();
        assert_eq!(with_icon, 54, "every real achievement gets its badge");
        let p = defs[0]["icon"].as_str().unwrap();
        assert!(Path::new(p).is_absolute() && fs::read(p).unwrap() == fs::read(icons.join("1.png")).unwrap());
        assert!(defs.iter().find(|x| x["id"] == "1000").unwrap()["icon"].is_null());
        // an icon already there is kept
        fs::write(d.join("achievement_icons/2.png"), b"theirs").unwrap();
        fs::write(d.join("achievements_catalog.json"), r#"[{"id":"1","name":"Achievement #1"}]"#).unwrap();
        assert_eq!(install_catalog(&d, &icons), Ok(true), "placeholders");
        assert_eq!(fs::read(d.join("achievement_icons/2.png")).unwrap(), b"theirs");
        let mine = r#"[{"id":"1","name":"Real name from OpenXBL","icon":"/x.png"}]"#;
        fs::write(d.join("achievements_catalog.json"), mine).unwrap();
        assert_eq!(install_catalog(&d, &icons), Ok(false), "a real catalog stays");
        assert_eq!(fs::read_to_string(d.join("achievements_catalog.json")).unwrap(), mine);
        let _ = fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod png_tests {
    use super::*;

    #[test]
    fn decodes_rgba_and_palette_pngs() {
        let d = std::env::temp_dir().join(format!("achievement-popup-png-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        // 2x1 palette PNG with transparency (what pngquant writes)
        let p = d.join("pal.png");
        {
            let mut e = png::Encoder::new(fs::File::create(&p).unwrap(), 2, 1);
            e.set_color(png::ColorType::Indexed);
            e.set_depth(png::BitDepth::Eight);
            e.set_palette(vec![255, 0, 0, 0, 0, 255]);
            e.set_trns(vec![128, 255]);
            e.write_header().unwrap().write_image_data(&[0, 1]).unwrap();
        }
        assert_eq!(decode_png(&p), Some((2, 1, vec![255, 0, 0, 128, 0, 0, 255, 255])));
        let q = d.join("rgba.png");
        {
            let mut e = png::Encoder::new(fs::File::create(&q).unwrap(), 1, 1);
            e.set_color(png::ColorType::Rgba);
            e.write_header().unwrap().write_image_data(&[1, 2, 3, 4]).unwrap();
        }
        assert_eq!(decode_png(&q), Some((1, 1, vec![1, 2, 3, 4])));
        let _ = fs::remove_dir_all(&d);
    }
}
