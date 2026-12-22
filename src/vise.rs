//! "Achievements" entry in the game's pause menu, through VISE (optional).
//!
//! PengVIn's mod ABI has no call that adds a pause-menu row; VISE (a separate mod) does: its plugin
//! API (`vise.h`, ABI 1.5+) has `register_pause_entry`. A native PengVIn mod becomes a VISE plugin
//! by emitting `vise:register_plugin` on PengVIn's event bus with the address of a
//! `vise_plugin_init`-style function (the same protocol as PengVIn's `vise-bridge` crate); VISE then
//! calls it with its host table. Without VISE nothing happens and the hotkey / Mods-page button
//! still open the list.
//!
//! Flow: selecting the row opens the achievements page (drawn by this mod's overlay) and marks the
//! entry's page active, so VISE routes pause-menu commands here and they are swallowed while the
//! page is up. When the page closes (B / Esc), a VISE tick calls `return_to_pause_entry`, which
//! puts the focus back on the row without unpausing.

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pengvin_mod::events::{EVENT_EXCLUDE_SELF, Events};
use pengvin_mod::{Host, LogLevel, Utf8};

pub const LABEL: &str = "Achievements";
const TOPIC_READY: &str = "vise:ready";
const TOPIC_REGISTER_PLUGIN: &str = "vise:register_plugin";
const PLUGIN_NAME: &str = "Achievement Pop-up";

const VISE_OK: i32 = 0;
const VISE_ERR_ABI_MISMATCH: i32 = 2;
const VISE_ERR_NOT_SUPPORTED: i32 = 3;
/// `register_pause_entry` came in VISE ABI 1.5.
const NEED_MINOR: u16 = 5;

#[repr(C)]
#[derive(Clone, Copy)]
struct StrView {
    data: *const u8,
    len: usize,
}

impl StrView {
    const fn of(s: &'static str) -> Self {
        Self { data: s.as_ptr(), len: s.len() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Handle {
    id: u32,
    generation: u32,
}

type TickFn = unsafe extern "C" fn(user: *mut c_void, dt: f64);
type SelectFn = unsafe extern "C" fn(user: *mut c_void, entry: Handle) -> i32;
type CommandFn = unsafe extern "C" fn(user: *mut c_void, entry: Handle, cmd: *const c_void) -> i32;

#[repr(C)]
struct PauseEntryDesc {
    size: u32,
    flags: u32,
    label: StrView,
    on_select: SelectFn,
    on_command: Option<CommandFn>,
    user: *mut c_void,
}

/// `vise_host_api_v1` up to the ABI 1.5 pause-menu calls (layout from `vise.h`; fields this mod
/// does not call are plain pointers).
#[repr(C)]
struct HostApi {
    size: u32,
    abi_major: u16,
    abi_minor: u16,
    ctx: *mut c_void,
    log: unsafe extern "C" fn(ctx: *mut c_void, level: i32, msg: StrView),
    register_tick: unsafe extern "C" fn(ctx: *mut c_void, f: TickFn, user: *mut c_void, out: *mut Handle) -> i32,
    unregister_tick: usize,
    query_capability: unsafe extern "C" fn(ctx: *mut c_void, name: StrView, out_present: *mut i32) -> i32,
    register_ui: usize,
    unregister_ui: usize,
    invoke_native: usize,
    invoke_interface: usize,
    resolve_native_name: usize,
    is_menu_open: usize,
    target_image: usize,
    subscribe_event: usize,
    unsubscribe_event: usize,
    emit_event: usize,
    register_script: usize,
    unregister_script: usize,
    script_wait: usize,
    register_hud: usize,
    unregister_hud: usize,
    register_key: usize,
    unregister_key: usize,
    // ABI 1.5
    register_pause_entry: unsafe extern "C" fn(ctx: *mut c_void, desc: *const PauseEntryDesc, out: *mut Handle) -> i32,
    unregister_pause_entry: unsafe extern "C" fn(ctx: *mut c_void, h: Handle) -> i32,
    set_pause_page_active: unsafe extern "C" fn(ctx: *mut c_void, h: Handle, active: i32) -> i32,
    return_to_pause_entry: unsafe extern "C" fn(ctx: *mut c_void, h: Handle) -> i32,
}

#[repr(C)]
struct PluginInfo {
    size: u32,
    abi_major: u16,
    abi_minor: u16,
    name: StrView,
    version: StrView,
    author: StrView,
}

/// What the mod does when the row is selected / the page should close.
pub struct Callbacks {
    /// Opens the page (no-op if open). Returns false when it could not open (a dialog is up).
    pub open: fn(usize) -> bool,
    /// Whether the page is open.
    pub is_open: fn(usize) -> bool,
    pub user: usize,
}

struct Session {
    host: usize,   // *const HostApi, valid between init and shutdown
    entry: Handle, // the pause-menu row
}

static CALLBACKS: Mutex<Option<Callbacks>> = Mutex::new(None);
static SESSION: Mutex<Option<Session>> = Mutex::new(None);
/// The page was opened from the pause menu and has not been handed back yet.
static FROM_PAUSE: AtomicBool = AtomicBool::new(false);
static EVENTS: Mutex<Option<Events>> = Mutex::new(None);
static READY_SUB: AtomicUsize = AtomicUsize::new(0);
static DIR: Mutex<String> = Mutex::new(String::new());
static LOG: Mutex<Option<Host>> = Mutex::new(None);

fn log(level: LogLevel, msg: &str) {
    if let Some(h) = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        h.log(level, msg);
    }
}

fn payload() -> String {
    serde_json::json!({
        "name": PLUGIN_NAME,
        "dir": *DIR.lock().unwrap_or_else(|e| e.into_inner()),
        "init": format!("{:#x}", vise_init as *const () as usize),
        "shutdown": format!("{:#x}", vise_shutdown as *const () as usize),
    })
    .to_string()
}

fn emit() {
    if let Some(ev) = EVENTS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        ev.emit(TOPIC_REGISTER_PLUGIN, &payload(), EVENT_EXCLUDE_SELF);
    }
}

/// Offers this mod to VISE as a plugin (now, and again whenever VISE says it is ready).
pub fn attach(host: Host, cb: Callbacks) {
    *CALLBACKS.lock().unwrap_or_else(|e| e.into_inner()) = Some(cb);
    *DIR.lock().unwrap_or_else(|e| e.into_inner()) = host.mod_dir().to_owned();
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some(host);
    let events = host.events();
    if READY_SUB.load(Ordering::Acquire) == 0
        && let Some(h) = events.subscribe(TOPIC_READY, on_ready, 0)
    {
        READY_SUB.store(h as usize, Ordering::Release);
    }
    *EVENTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(events);
    emit();
}

pub fn detach() {
    let sub = READY_SUB.swap(0, Ordering::AcqRel);
    if let Some(ev) = EVENTS.lock().unwrap_or_else(|e| e.into_inner()).take()
        && sub != 0
    {
        ev.unsubscribe(sub as u64);
    }
    *CALLBACKS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

unsafe extern "C" fn on_ready(_user: usize, _name: Utf8, _payload: Utf8) {
    let _ = std::panic::catch_unwind(emit);
}

fn with_session<R>(f: impl FnOnce(&HostApi, Handle) -> R) -> Option<R> {
    let s = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let s = s.as_ref()?;
    // SAFETY: VISE keeps its host table alive from init until shutdown, when SESSION is cleared.
    let host = unsafe { &*(s.host as *const HostApi) };
    Some(f(host, s.entry))
}

/// `vise_plugin_init`: called by VISE (on its thread) after it receives our registration.
unsafe extern "C" fn vise_init(host: *const HostApi, info: *mut PluginInfo) -> i32 {
    std::panic::catch_unwind(|| unsafe { init(host, info) }).unwrap_or(VISE_ERR_NOT_SUPPORTED)
}

unsafe fn init(host: *const HostApi, info: *mut PluginInfo) -> i32 {
    if host.is_null() {
        return VISE_ERR_ABI_MISMATCH;
    }
    let api = unsafe { &*host };
    if !info.is_null() {
        unsafe {
            *info = PluginInfo {
                size: size_of::<PluginInfo>() as u32,
                abi_major: 1,
                abi_minor: NEED_MINOR,
                name: StrView::of(PLUGIN_NAME),
                version: StrView::of(env!("CARGO_PKG_VERSION")),
                author: StrView::of("StrawberryEggRoll"),
            };
        }
    }
    if api.abi_major != 1 || api.abi_minor < NEED_MINOR || (api.size as usize) < size_of::<HostApi>() {
        log(LogLevel::Warn, &format!("VISE {}.{} has no pause-menu entries (needs 1.{NEED_MINOR}+)", api.abi_major, api.abi_minor));
        return VISE_ERR_ABI_MISMATCH;
    }
    let mut present = 0i32;
    let cap = StrView::of("pause_menu");
    unsafe { (api.query_capability)(api.ctx, cap, &mut present) };
    if present == 0 {
        log(LogLevel::Warn, "VISE reports no pause_menu capability: no pause-menu entry");
        return VISE_ERR_NOT_SUPPORTED;
    }
    let desc = PauseEntryDesc {
        size: size_of::<PauseEntryDesc>() as u32,
        flags: 0,
        label: StrView::of(LABEL),
        on_select,
        on_command: Some(on_command),
        user: std::ptr::null_mut(),
    };
    let mut entry = Handle::default();
    let rc = unsafe { (api.register_pause_entry)(api.ctx, &desc, &mut entry) };
    if rc != VISE_OK || entry.id == 0 {
        log(LogLevel::Warn, &format!("VISE refused the pause-menu entry (status {rc})"));
        return rc.max(1);
    }
    let mut tick = Handle::default();
    unsafe { (api.register_tick)(api.ctx, on_tick, std::ptr::null_mut(), &mut tick) };
    *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(Session { host: host as usize, entry });
    let msg = "added \"Achievements\" to the pause menu (through VISE)";
    unsafe { (api.log)(api.ctx, 2, StrView { data: msg.as_ptr(), len: msg.len() }) };
    log(LogLevel::Info, msg);
    VISE_OK
}

/// `vise_plugin_shutdown`: VISE has already removed the entry and the tick.
unsafe extern "C" fn vise_shutdown(_host: *const HostApi) {
    let _ = std::panic::catch_unwind(|| {
        *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = None;
        FROM_PAUSE.store(false, Ordering::Release);
    });
}

fn callbacks<R>(f: impl FnOnce(&Callbacks) -> R) -> Option<R> {
    CALLBACKS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(f)
}

unsafe extern "C" fn on_select(_user: *mut c_void, entry: Handle) -> i32 {
    std::panic::catch_unwind(|| {
        let opened = callbacks(|c| (c.open)(c.user)).unwrap_or(false);
        if !opened {
            return 0; // let VISE / the game handle it as usual
        }
        FROM_PAUSE.store(true, Ordering::Release);
        with_session(|api, _| unsafe { (api.set_pause_page_active)(api.ctx, entry, 1) });
        1
    })
    .unwrap_or(0)
}

/// Pause-menu commands while our page is active: swallowed while the page is up (the page reads the
/// pad and keyboard itself); once it has closed, hand the focus back to the row.
unsafe extern "C" fn on_command(_user: *mut c_void, entry: Handle, _cmd: *const c_void) -> i32 {
    std::panic::catch_unwind(|| {
        if callbacks(|c| (c.is_open)(c.user)).unwrap_or(false) {
            return 1;
        }
        hand_back(entry);
        1
    })
    .unwrap_or(0)
}

fn hand_back(entry: Handle) {
    if FROM_PAUSE.swap(false, Ordering::AcqRel) {
        with_session(|api, _| unsafe {
            (api.set_pause_page_active)(api.ctx, entry, 0);
            (api.return_to_pause_entry)(api.ctx, entry);
        });
    }
}

/// VISE tick: the page was closed (B / Esc / the hotkey) after being opened from the pause menu.
unsafe extern "C" fn on_tick(_user: *mut c_void, _dt: f64) {
    let _ = std::panic::catch_unwind(|| {
        if FROM_PAUSE.load(Ordering::Acquire) && !callbacks(|c| (c.is_open)(c.user)).unwrap_or(true) {
            let entry = SESSION.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|s| s.entry);
            if let Some(entry) = entry {
                hand_back(entry);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_table_matches_vise_h() {
        // vise.h: 4 + 2 + 2 + ctx, then log .. unregister_key (21 calls), then the 4 pause calls
        assert_eq!(std::mem::offset_of!(HostApi, log), 16);
        assert_eq!(std::mem::offset_of!(HostApi, register_pause_entry), 16 + 21 * 8);
        assert_eq!(std::mem::offset_of!(HostApi, return_to_pause_entry), 16 + 24 * 8);
        assert_eq!(size_of::<PauseEntryDesc>(), 48);
        assert_eq!(size_of::<PluginInfo>(), 56);
    }
}
