//! Pawline native UI. Pure CPU rendering (tiny-skia + fontdue) into wl_shm
//! buffers on a Wayland layer-shell surface (xdg-toplevel fallback). No
//! OpenGL, EGL, GTK or WebKit is loaded.
mod bridge;
mod engine;
mod dropin;
mod edit;
mod shape;
mod theme;
mod fsearch;
mod voice;
mod history;
mod md;
mod thumb;

mod ctl;
#[cfg(unix)]
mod x11;
#[cfg(unix)]
use x11::{Xb, XEv};
#[cfg(windows)]
use winb::{Xb, XEv};
use bridge::UiReply;
#[cfg(unix)]
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_dispatch2,
    data_device_manager::{
        data_device::{DataDevice, DataDeviceHandler},
        data_offer::{DataOfferHandler, DragOffer},
        data_source::{CopyPasteSource, DataSourceHandler},
        DataDeviceManagerState, WritePipe,
    },
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop_wayland_source::WaylandSource,
        client::{globals::registry_queue_init, protocol::*, Connection, QueueHandle},
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        xdg::{
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use calloop::{channel, EventLoop};
#[cfg(windows)]
mod keys;
#[cfg(all(feature = "laya", not(windows)))]
mod laya;
#[cfg(windows)]
mod winb;
#[cfg(windows)]
use keys::{KeyEvent, Keysym};
use std::collections::HashMap;
use std::sync::mpsc;
use tiny_skia::*;


/// Typing "/" lists Pawline's built-in skills. Choosing one only fills the input with a starter
/// phrase; nothing runs until Enter, and anything that changes things still asks first.
const SKILL_MENU: &[(&str, &str, &str)] = &[
    ("/files", "make, delete, rename, move, copy, list", "make a folder called "),
    ("/open", "open an installed app (asks first)", "open "),
    ("/wallpaper", "set a wallpaper (asks first, undoable)", "set wallpaper to "),
    ("/search", "search the web or Wikipedia", "search for "),
    ("/math", "simple math, solve for x", "what is "),
    ("/picture", "Pollinations or AI Horde (asks first)", "generate a picture of "),
    ("/ask", "online answer: general asks send, private-looking ask first", "what is "),
    ("/undo", "undo the last change", "undo"),
    ("/skills", "list skills", "/skills"),
];

/// The request that is sent: the chosen skill's starter text, then the draft. Without a skill, the draft as typed.
fn compose_request(skill: Option<usize>, draft: &str) -> String {
    match skill.and_then(|i| SKILL_MENU.get(i)) {
        Some(s) => format!("{}{}", s.2, draft.trim()),
        None => draft.trim().to_string(),
    }
}

fn menu_filter(t: &str) -> Vec<usize> {
    let t = t.to_ascii_lowercase();
    SKILL_MENU.iter().enumerate().filter(|(_, m)| m.0.starts_with(&t)).map(|(i, _)| i).collect()
}

#[cfg(test)]
mod copy_conversation_tests {
    use super::copy_conversation_count;

    #[test]
    fn whole_conversation_and_last_n_phrases() {
        assert_eq!(copy_conversation_count("copy the conversation"), Some(None));
        assert_eq!(copy_conversation_count("copy our chat"), Some(None));
        assert_eq!(copy_conversation_count("copy everything."), Some(None));
        assert_eq!(copy_conversation_count("copy the last 5 messages"), Some(Some(5)));
        assert_eq!(copy_conversation_count("copy last 1 message"), Some(Some(1)));
        // a file copy is never intercepted
        assert_eq!(copy_conversation_count("copy the conversation file to Documents"), None);
        assert_eq!(copy_conversation_count("copy the last slice of cake"), None);
        assert_eq!(copy_conversation_count("copy pics to Documents"), None);
    }
}

#[cfg(test)]
mod view_cap_tests {
    use super::*;

    fn msg(kind: &str, text: &str) -> Msg {
        Msg { user: kind == "user", kind: kind.into(), text: text.into(), md: false, thumb: None, quote: None }
    }

    #[test]
    fn under_the_cap_nothing_changes() {
        let mut v = vec![msg("welcome", "w"), msg("user", "a"), msg("message", "b")];
        let mut h = 1usize;
        App::cap_view(&mut v, &mut h);
        assert_eq!(v.len(), 3);
        assert_eq!(h, 1);
    }

    #[test]
    fn over_the_cap_drops_oldest_keeps_welcome_marks_and_adjusts_the_watermark() {
        let mut v: Vec<Msg> = std::iter::once(msg("welcome", "w"))
            .chain((0..App::MAX_VIEW + 10).map(|i| msg("user", &format!("line {i}"))))
            .collect();
        let mut h = 30usize;
        App::cap_view(&mut v, &mut h);
        assert_eq!(v[0].kind, "welcome");
        // drop = 11 (welcome line is extra), plus one marker inserted
        assert_eq!(v.len(), App::MAX_VIEW + 1);
        assert_eq!(v[1].kind, "restored", "a marker explains the drop");
        assert!(v[1].text.contains("Dropped 11 older bubbles"), "{}", v[1].text);
        assert_eq!(v[2].text, "line 11", "the eleven oldest went");
        // watermark: 30 - 11 drained + 1 marker inserted
        assert_eq!(h, 20);
        // The newest lines survive
        assert_eq!(v.last().unwrap().text, format!("line {}", App::MAX_VIEW + 9));
        // The marker itself is never saved to the history file
        assert!(!crate::history::keep_kind(v[1].user, &v[1].kind));
    }

    #[test]
    fn the_marker_itself_is_never_counted_as_a_dropped_bubble() {
        let mut v: Vec<Msg> = std::iter::once(msg("welcome", "w"))
            .chain((0..App::MAX_VIEW).map(|i| msg("user", &format!("line {i}"))))
            .collect();
        let mut h = 1usize;
        App::cap_view(&mut v, &mut h);
        assert_eq!(v.len(), App::MAX_VIEW + 1);
        assert!(v[1].text.contains("Dropped 1 older bubble from this view"), "{}", v[1].text);
        // Settled at the cap: trimming again can only replace the marker, so it must not claim a
        // bubble went when none did (found 2026-11-28).
        App::cap_view(&mut v, &mut h);
        assert_eq!(v.len(), App::MAX_VIEW + 1);
        assert!(v[1].text.contains("Dropped 1 older bubble from this view"), "{}", v[1].text);
        assert!(v.iter().any(|m| m.text == "line 1"), "no real bubble went");
    }

    #[test]
    fn a_zero_watermark_stays_zero() {
        let mut v: Vec<Msg> = std::iter::once(msg("welcome", "w"))
            .chain((0..App::MAX_VIEW + 3).map(|i| msg("user", &format!("x{i}"))))
            .collect();
        let mut h = 0usize;
        App::cap_view(&mut v, &mut h);
        assert_eq!(h, 0);
    }
}

#[cfg(test)]
mod menu_tests {
    use super::*;
    #[test]
    fn skill_chip_dispatch_is_starter_plus_draft() {
        let files = SKILL_MENU.iter().position(|m| m.0 == "/files").unwrap();
        let undo = SKILL_MENU.iter().position(|m| m.0 == "/undo").unwrap();
        let search = SKILL_MENU.iter().position(|m| m.0 == "/search").unwrap();
        assert_eq!(compose_request(Some(files), "  kitten  "), "make a folder called kitten");
        assert_eq!(compose_request(Some(undo), ""), "undo");
        assert_eq!(compose_request(Some(search), "cats"), "search for cats");
        assert_eq!(compose_request(None, " delete x "), "delete x");
        assert_eq!(compose_request(Some(999), "x"), "x", "unknown skill index is ignored");
    }

    #[test]
    fn filters_by_prefix_and_starters_never_run_themselves() {
        assert_eq!(menu_filter("/").len(), SKILL_MENU.len());
        assert_eq!(menu_filter("/pi"), vec![5]);
        assert!(menu_filter("/zzz").is_empty());
        // every starter is plain text that goes through the normal parser and its confirmations
        assert!(SKILL_MENU.iter().all(|m| !m.2.starts_with('/') || m.2 == "/skills"));
    }
}

const W: u32 = 440;
const H: u32 = 470;
const COMPACT: u32 = 68;
const BAR_W: u32 = 300;
const BAR_H: u32 = 40;
fn px() -> f32 {
    15.0 * theme::text_scale()
}
fn lh() -> f32 {
    20.0 * theme::text_scale()
}
/// The settings screen shows one theme row (Enter cycles), so the notes below it stay readable at the fixed window height.
const THEME_ROWS: usize = 1;

/// Room taken on the left of the prompt box by the screen-share pill.
const SHARE_INSET: f32 = 28.0;
const PAD: f32 = 14.0;
const CHAT_TOP: f32 = 64.0;
const BOTTOM: f32 = 64.0;

/// Clamp a scroll offset to the scrollable range (settings panel; unit-tested).
fn scroll_clamp(scroll: f32, content: f32, viewport: f32) -> f32 {
    scroll.clamp(0.0, (content - viewport).max(0.0))
}

/// Smallest scroll change that brings [item_top, item_bot] fully into a viewport this tall (settings panel; unit-tested).
fn scroll_to_visible(scroll: f32, item_top: f32, item_bot: f32, viewport: f32) -> f32 {
    if item_top < scroll {
        item_top
    } else if item_bot > scroll + viewport {
        item_bot - viewport
    } else {
        scroll
    }
}
const MAX_IN_LINES: usize = 4;
const REPLY_H: f32 = 22.0;
const THUMB_W: u32 = 220;
const THUMB_H: u32 = 150;

/// Path of a picture Pawline just saved, taken from a "Saved <path>" line. Only files directly inside a
/// Pictures/Pawline folder count, so no other text can make the app open an arbitrary file.
fn saved_picture(text: &str) -> Option<std::path::PathBuf> {
    let line = text.lines().find_map(|l| l.trim().strip_prefix("Saved "))?;
    let p = std::path::PathBuf::from(line.trim());
    let dir = p.parent()?;
    let ok = dir.file_name()? == "Pawline" && dir.parent()?.file_name()? == "Pictures" && p.is_absolute();
    ok.then_some(p)
}

/// Hard-wrap by character widths: (start, end) char ranges, never empty (an empty input is one empty line).
fn wrap_ranges(widths: &[f32], maxw: f32, spaces: &[bool]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut acc = 0.0f32;
    let mut brk: Option<usize> = None; // index just after the last space on this line
    while i < widths.len() {
        if acc + widths[i] > maxw && i > start {
            let cut = match brk {
                Some(b) if b > start && b <= i => b,
                _ => i,
            };
            out.push((start, cut));
            start = cut;
            i = cut;
            acc = 0.0;
            brk = None;
            continue;
        }
        acc += widths[i];
        if spaces[i] {
            brk = Some(i + 1);
        }
        i += 1;
    }
    out.push((start, widths.len()));
    out
}

/// Index within a line for an x offset: the nearest boundary between glyphs.
fn pick_in_line(widths: &[f32], target: f32) -> usize {
    let mut acc = 0.0;
    for (i, w) in widths.iter().enumerate() {
        if acc + w / 2.0 > target {
            return i;
        }
        acc += w;
    }
    widths.len()
}

/// Line holding the caret; a caret at a wrap boundary sits at the start of the next line.
fn line_of(lines: &[(usize, usize)], caret: usize) -> usize {
    for (k, (_, e)) in lines.iter().enumerate() {
        if caret < *e || (k + 1 == lines.len() && caret <= *e) {
            return k;
        }
    }
    lines.len() - 1
}

trait Rgba {
    fn rgba(self) -> (u8, u8, u8, u8);
}
impl Rgba for (u8, u8, u8) {
    fn rgba(self) -> (u8, u8, u8, u8) {
        (self.0, self.1, self.2, 255)
    }
}

/// "copy the conversation" / "copy the last 5 messages": Some(None) = all, Some(Some(k)) = last k.
/// None when the line is not a copy-the-conversation request (a file "copy X to Y" is never one).
fn copy_conversation_count(t: &str) -> Option<Option<usize>> {
    let l = t.to_lowercase().trim_end_matches(['.', '!']).trim().to_string();
    const WHOLE: &[&str] = &[
        "copy our conversation", "copy the conversation", "copy conversation", "copy the whole conversation",
        "copy whole conversation", "copy everything", "copy all messages", "copy all our messages", "copy the chat",
        "copy chat", "copy our chat", "copy this conversation", "copy the full conversation", "copy the entire conversation",
    ];
    if WHOLE.contains(&l.as_str()) {
        return Some(None);
    }
    for p in ["copy the last ", "copy last "] {
        if let Some(r) = l.strip_prefix(p) {
            let r = r.trim().trim_end_matches(" messages").trim_end_matches(" message").trim();
            return r.parse::<usize>().ok().filter(|n| (1..=10000).contains(n)).map(Some);
        }
    }
    None
}

fn history_path() -> Option<std::path::PathBuf> {
    settings_path().map(|p| p.with_file_name("history.txt"))
}

/// The model files the user pointed Pawline at (Settings rows, or "use vision model <path>").
fn model_paths() -> pawline_core::models::ModelPaths {
    pawline_core::models::store_path().map(|p| pawline_core::models::load(&p)).unwrap_or_default()
}

/// What a Settings row shows: the file name in use, or "automatic" when nothing is set.
/// Long names are shortened in the middle so the row never runs off the panel; the
/// full path is what the setting holds and what the prompt box shows.
fn model_file_label(kind: pawline_core::models::Kind) -> String {
    let name = match model_paths().get(kind) {
        Some(p) => p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string_lossy().to_string()),
        None => return "automatic".to_string(),
    };
    let n = name.chars().count();
    if n <= 17 {
        return name;
    }
    let head: String = name.chars().take(8).collect();
    let tail: String = name.chars().skip(n - 7).collect();
    format!("{head}...{tail}")
}

fn settings_path() -> Option<std::path::PathBuf> {
    pawline_core::searchmem::default_path().map(|p| p.with_file_name("ui-settings.txt"))
}

/// Lines that carry a path are laid out strictly left to right with every path part in written order.
fn line_mode(l: &str) -> shape::Mode {
    if l.contains("~/") || l.starts_with('/') || l.contains(" /") || l.contains(":/") {
        shape::Mode::Strict
    } else {
        shape::Mode::Auto
    }
}

/// App-level (non-engine) confirmable actions: the saved-conversation delete is Pawline's own
/// data, not a confined filesystem plan, so it cannot ride the engine's confirm path.
enum AppAction {
    DeleteHistory(Vec<std::path::PathBuf>),
    /// Chosen target path and the already-rendered text (rendered when the card is shown,
    /// so the card's line count is exactly what is written).
    ExportHistory { target: std::path::PathBuf, text: String },
    /// One saved-conversation file chosen from a fresh listing (item 19: per-conversation delete).
    DeleteConversation { path: std::path::PathBuf, label: String, current: bool, lines: usize },
    /// Load a named conversation's file as the live one (item 19).
    SwitchConversation { target: std::path::PathBuf, name: String },
    /// The llama-server folder Pawline installed, and its size at the time the card was shown (item 20).
    RemoveLlama { dir: std::path::PathBuf, size: u64 },
}

enum Req {
    Text(String, Option<std::path::PathBuf>),
    Confirm,
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
enum Btn {
    Yes,
    No,
}

struct Msg {
    user: bool,
    kind: String,
    text: String,
    /// Pawline's own plain answers are drawn as Markdown (looks only; nothing is run, opened or fetched).
    md: bool,
    thumb: Option<Pixmap>,
    /// Short preview of the message this one replied to. Local only: never sent to the model or online.
    quote: Option<String>,
}

enum VState {
    Idle,
    Listening { child: std::process::Child, path: std::path::PathBuf, since: std::time::Instant },
    Working,
}

enum VEv {
    Text(u64, Result<String, String>),
}

#[cfg(unix)]
enum Surf {
    Layer(LayerSurface),
    Win(Window),
}

#[cfg(unix)]
impl Surf {
    fn wl(&self) -> &wl_surface::WlSurface {
        match self {
            Surf::Layer(l) => l.wl_surface(),
            Surf::Win(w) => w.wl_surface(),
        }
    }
    fn commit(&self) {
        self.wl().commit();
    }
}

struct App {
    #[cfg(unix)]
    registry: Option<RegistryState>,
    #[cfg(unix)]
    seat: Option<SeatState>,
    #[cfg(unix)]
    output: Option<OutputState>,
    #[cfg(unix)]
    shm: Option<Shm>,
    #[cfg(unix)]
    pool: Option<SlotPool>,
    #[cfg(unix)]
    surf: Option<Surf>,
    #[cfg(unix)]
    qh: Option<QueueHandle<App>>,
    /// X11 backend (XFCE and other X11 sessions). None on Wayland.
    xb: Option<Xb>,
    #[cfg(unix)]
    conn: Option<Connection>,
    #[cfg(unix)]
    ddm: Option<DataDeviceManagerState>,
    #[cfg(unix)]
    ddev: Option<DataDevice>,
    #[cfg(unix)]
    csrc: Option<CopyPasteSource>,
    #[cfg(unix)]
    clip_text: String,
    #[cfg(unix)]
    serial: u32,
    #[cfg(unix)]
    kb: Option<wl_keyboard::WlKeyboard>,
    /// Event-loop handle, used to install client-side key repeat (Wayland compositors do not repeat keys for clients).
    #[cfg(unix)]
    lh: Option<calloop::LoopHandle<'static, App>>,
    #[cfg(unix)]
    ptr: Option<wl_pointer::WlPointer>,
    w: u32,
    h: u32,
    expanded: bool,
    input: edit::Edit,
    ctrl: bool,
    shift: bool,
    msgs: Vec<Msg>,
    /// Plan text awaiting a decision.
    confirm: Option<String>,
    /// Set when `confirm` belongs to an AppAction rather than an engine plan.
    app_pending: Option<AppAction>,
    /// Small pictures shown above the card text (deck pictures only), decoded from the same bytes that go into the file.
    confirm_thumbs: Vec<Pixmap>,
    /// The microphone notice has been shown once this session.
    mic_told: bool,
    history_warned: bool,
    /// First message index the history file may hold: switching history ON mid-session starts from then, not from what was already on screen.
    hist_from: usize,
    /// Name of the conversation the window is in (item 19), mirrored in the data dir's
    /// current-conversation state file so it survives restarts. None = unnamed.
    conv_name: Option<String>,
    focus: Btn,
    /// Pixels scrolled up from the bottom of the chat (0 = latest).
    scroll: f32,
    /// Pixels scrolled down from the top of the plan panel.
    plan_scroll: f32,
    busy: bool,
    /// A Laya "thinking" line is on screen (experimental opt-in): the worker still
    /// holds the request, but typing and Esc stay live and the next reply replaces it.
    thinking: bool,
    menu_sel: usize,
    /// Folders from the last "zi" reply (inside the home area only); a click or Tab fills the input with "list <path>".
    zi_rows: Vec<String>,
    zi_sel: usize,
    shaper: shape::Shaper,
    /// Folder chip: full path of the folder requests mean when they name no place. Removable.
    pill: Option<std::path::PathBuf>,
    root: std::path::PathBuf,
    pill_off: bool,
    /// Rows (full paths) of the open /in folder chooser.
    pill_rows: Vec<std::path::PathBuf>,
    pill_sel: usize,
    pill_q: Option<String>,
    /// Selected skill from the "/" menu, shown as its own chip; the request is its starter text plus the draft.
    skill: Option<usize>,
    r_skill_x: (f32, f32, f32, f32),
    r_skill_name: (f32, f32, f32, f32),
    searcher: Option<fsearch::Searcher>,
    pill_gen: u64,
    stt_cmd: Option<voice::Cmd>,
    vjob: u64,
    vcancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    vnote: bool,
    vstate: VState,
    voice_tx: Option<channel::Sender<VEv>>,
    speaking: Option<std::process::Child>,
    r_share: (f32, f32, f32, f32),
    r_mic: (f32, f32, f32, f32),
    r_vstop: (f32, f32, f32, f32),
    r_vcancel: (f32, f32, f32, f32),
    pill_wait: bool,
    /// Show the chip's full path (inspect without sending anything).
    pill_show: bool,
    r_pill_name: (f32, f32, f32, f32),
    r_pill_x: (f32, f32, f32, f32),
    settings: theme::Settings,
    settings_open: bool,
    settings_sel: usize,
    settings_scroll: f32,
    /// Settings: the model file the user is typing a path for (Enter on those rows). Local only.
    model_prompt: Option<pawline_core::models::Kind>,
    /// The question the screen-share pill took out of the box. Held until the picture
    /// exists: if the share fails it goes back into the box instead of being sent blind.
    share_held: Option<String>,
    t0: std::time::Instant,
    /// Last frame's time spent on the background gradient, for the PAWLINE_PERF breakdown.
    bg_ms: std::cell::Cell<f64>,
    /// Background cache: (width, height, theme, drift phase). The gradient depends on nothing else,
    /// and evaluating it per pixel on every frame was the bulk of a frame's paint time (measured in
    /// the sandbox, debug build, 1024x768: 93.9 ms of 128.2 ms paint). The phase is quantised to
    /// 250 ms, which the slow drift cannot make visible.
    bg_cache: Option<(u32, u32, usize, u32, Pixmap)>,
    r_gear: (f32, f32, f32, f32),
    input_w: f32,
    tx: mpsc::Sender<Req>,
    exit: bool,
    /// Panel-only: no orb. The surface is unmapped until a panel widget (or Pawline's own key) opens the card.
    panel_only: bool,
    hidden: bool,
    state: ctl::Shared,
    layer_mode: bool,
    // hit rects (x, y, w, h), set by draw
    r_yes: (f32, f32, f32, f32),
    r_no: (f32, f32, f32, f32),
    r_collapse: (f32, f32, f32, f32),
    ptr_pos: (f64, f64),
    input_top: usize,
    input_extra: f32,
    input_box_top: f32,
    input_lines: Vec<(usize, usize)>,
    dragging: bool,
    /// Closed form is a slim talk-to-it strip instead of the orb (right-click toggles). In memory only.
    bar: bool,
    /// Orb drag: (pointer x, y at the last step, moved at all?). Compact orb on a layer surface only.
    orb_drag: Option<(f64, f64, bool, (i32, i32))>,
    /// Orb position as layer margins (top, right), kept in memory only.
    margin: (i32, i32),
    bubbles: Vec<((f32, f32, f32, f32), String)>,
    toast: Option<&'static str>,
    /// Message being replied to: (full text without the Took line, short preview). Local only.
    reply: Option<(String, String)>,
    /// Max plan_scroll for the current plan panel, set by draw.
    plan_max: f32,
    chat_max: f32,
}

fn inside(r: (f32, f32, f32, f32), p: (f64, f64)) -> bool {
    let (x, y) = (p.0 as f32, p.1 as f32);
    x >= r.0 && x <= r.0 + r.2 && y >= r.1 && y <= r.1 + r.3
}

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish().unwrap()
}

fn fill(pm: &mut Pixmap, path: &Path, c: (u8, u8, u8, u8)) {
    let mut p = Paint::default();
    p.set_color_rgba8(c.0, c.1, c.2, c.3);
    p.anti_alias = true;
    pm.fill_path(path, &p, FillRule::Winding, Transform::identity(), None);
}

fn stroke(pm: &mut Pixmap, path: &Path, c: (u8, u8, u8, u8), w: f32) {
    let mut p = Paint::default();
    p.set_color_rgba8(c.0, c.1, c.2, c.3);
    p.anti_alias = true;
    let s = Stroke { width: w, ..Default::default() };
    pm.stroke_path(path, &p, &s, Transform::identity(), None);
}

impl App {
    fn adv(&mut self, ch: char, px: f32) -> f32 {
        let mut b = [0u8; 4];
        self.shaper.measure(ch.encode_utf8(&mut b), px, shape::Mode::Auto)
    }

    fn measure(&mut self, text: &str, px: f32, mode: shape::Mode) -> f32 {
        self.shaper.measure(text, px, mode)
    }

    /// Word-wrap `text` to `maxw` pixels. Long words are split. Newlines kept.
    fn wrap(&mut self, text: &str, px: f32, maxw: f32) -> Vec<String> {
        let mut out = Vec::new();
        for para in text.split('\n') {
            let mut line = String::new();
            let mut lw = 0.0;
            for word in para.split(' ') {
                let ww: f32 = self.measure(word, px, shape::Mode::Auto);
                let sp = if line.is_empty() { 0.0 } else { self.adv(' ', px) };
                if !line.is_empty() && lw + sp + ww > maxw {
                    out.push(std::mem::take(&mut line));
                    lw = 0.0;
                }
                if ww > maxw {
                    // split an over-long word by characters
                    for c in word.chars() {
                        let cw = self.adv(c, px);
                        if lw + cw > maxw && !line.is_empty() {
                            out.push(std::mem::take(&mut line));
                            lw = 0.0;
                        }
                        line.push(c);
                        lw += cw;
                    }
                    continue;
                }
                if !line.is_empty() {
                    line.push(' ');
                    lw += self.adv(' ', px);
                }
                line.push_str(word);
                lw += ww;
            }
            out.push(line);
        }
        out
    }

    fn text(&mut self, pm: &mut Pixmap, s: &str, x: f32, base_y: f32, px: f32, c: (u8, u8, u8), clip: (f32, f32)) {
        self.text_m(pm, s, x, base_y, px, c, clip, shape::Mode::Auto);
    }

    /// A line of body text inside a box `w` wide: right-to-left lines are right-aligned, everything else left.
    /// Returns the x of the line's left edge (callers use it for carets and hit tests).
    #[allow(clippy::too_many_arguments)]
    fn para(&mut self, pm: &mut Pixmap, s: &str, x: f32, w: f32, base_y: f32, px: f32, c: (u8, u8, u8), clip: (f32, f32), mode: shape::Mode) -> f32 {
        let laid = self.shaper.layout(s, px, mode);
        let x0 = if laid.rtl { x + (w - laid.width).max(0.0) } else { x };
        self.text_m(pm, s, x0, base_y, px, c, clip, mode);
        x0
    }

    #[allow(clippy::too_many_arguments)]
    fn text_m(&mut self, pm: &mut Pixmap, s: &str, x: f32, base_y: f32, px: f32, c: (u8, u8, u8), clip: (f32, f32), mode: shape::Mode) {
        let laid = self.shaper.layout(s, px, mode);
        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
        // Borrow the pixel buffer once and take the glyph bitmap by reference, so a glyph pixel no
        // longer takes a fresh `data_mut()` slice and a glyph is no longer cloned per frame. Measured
        // honestly: this changed nothing a stopwatch can see in the debug build (33.5 -> 33.0 ms
        // paint, sandbox, PAWLINE_PERF), because text covers little area; kept because it removes the
        // per-glyph allocation, not because it was a win.
        let sc = [c.0 as u32, c.1 as u32, c.2 as u32];
        let d = pm.data_mut();
        for g in &laid.glyphs {
            let cx = x + g.x;
            let (m, bm) = {
                let r = self.shaper.glyph(g.font, g.gid, px);
                (r.0, &r.1)
            };
            let gx0 = cx.round() as i32 + m.xmin;
            let gy = base_y as i32 - m.height as i32 - m.ymin;
            for yy in 0..m.height as i32 {
                let Y = gy + yy;
                if Y < 0 || Y >= ph || (Y as f32) < clip.0 || (Y as f32) >= clip.1 {
                    continue;
                }
                let row = (yy as usize) * m.width;
                for xx in 0..m.width as i32 {
                    let a = bm[row + xx as usize] as u32;
                    if a == 0 {
                        continue;
                    }
                    let X = gx0 + xx;
                    if X < 0 || X >= pw {
                        continue;
                    }
                    let i = ((Y * pw + X) * 4) as usize;
                    for k in 0..3 {
                        d[i + k] = ((sc[k] * a + d[i + k] as u32 * (255 - a)) / 255) as u8;
                    }
                    d[i + 3] = 255;
                }
            }
        }
    }

    fn orb(&self, pm: &mut Pixmap, cx: f32, cy: f32, r: f32, glow: bool) {
        if glow {
            let mut pb = PathBuilder::new();
            pb.push_circle(cx, cy, r + 4.0);
            fill(pm, &pb.finish().unwrap(), (224, 98, 120, 60));
        }
        let mut pb = PathBuilder::new();
        pb.push_circle(cx, cy, r);
        let g = RadialGradient::new(
            Point::from_xy(cx - r * 0.3, cy - r * 0.3),
            Point::from_xy(cx, cy),
            r * 1.2,
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 214, 170, 255)),
                GradientStop::new(1.0, Color::from_rgba8(224, 98, 120, 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        let mut p = Paint::default();
        p.shader = g;
        p.anti_alias = true;
        pm.fill_path(&pb.finish().unwrap(), &p, FillRule::Winding, Transform::identity(), None);
    }

    /// With PAWLINE_PERF=1 every redraw prints its wall time (render + present) to stderr, one line each. Off otherwise.
    fn draw(&mut self) {
        if std::env::var_os("PAWLINE_PERF").is_none() {
            return self.draw_inner();
        }
        let t = std::time::Instant::now();
        self.draw_inner();
        eprintln!("PERF draw_ms={:.1} expanded={} settings={}", t.elapsed().as_secs_f64() * 1000.0, self.expanded, self.settings_open);
    }

    fn draw_inner(&mut self) {
        let st = if self.hidden { "hidden" } else if self.busy { "busy" } else if self.confirm.is_some() { "confirm" } else if self.expanded { "open" } else { "idle" };
        if let Ok(mut g) = self.state.lock() {
            *g = st;
        }
        if self.hidden {
            if let Some(x) = self.xb.as_mut() {
                x.hide();
            }
            #[cfg(unix)]
            if self.xb.is_none() {
                if let Some(sf) = &self.surf {
                    sf.wl().attach(None, 0, 0);
                    sf.commit();
                }
            }
            return;
        }
        let (w, h) = (self.w, self.h);
        let perf = std::env::var_os("PAWLINE_PERF").is_some();
        let t_paint = std::time::Instant::now();
        let mut pm = Pixmap::new(w, h).unwrap();
        if !self.expanded && self.bar {
            self.draw_bar(&mut pm);
        } else if !self.expanded {
            self.orb(&mut pm, w as f32 / 2.0, h as f32 / 2.0, 24.0, self.busy);
        } else {
            self.draw_card(&mut pm);
        }
        let paint_ms = t_paint.elapsed().as_secs_f64() * 1000.0;
        if self.xb.is_some() {
            let first = !self.xb.as_ref().unwrap().is_shown();
            self.x_place();
            let x = self.xb.as_mut().unwrap();
            x.show();
            let t_present = std::time::Instant::now();
            x.present(&pm);
            if perf {
                eprintln!(
                    "PERF paint_ms={paint_ms:.1} bg_ms={:.1} present_ms={:.1}",
                    self.bg_ms.get(),
                    t_present.elapsed().as_secs_f64() * 1000.0
                );
            }
            if first || self.expanded {
                x.focus();
            }
            return;
        }
        #[cfg(unix)]
        self.present_wl(&pm);
    }

    #[cfg(unix)]
    fn present_wl(&mut self, pm: &Pixmap) {
        let (w, h) = (self.w, self.h);
        let stride = w as i32 * 4;
        let (buffer, canvas) = self
            .pool
            .as_mut()
            .unwrap()
            .create_buffer(w as i32, h as i32, stride, wl_shm::Format::Argb8888)
            .unwrap();
        // tiny-skia: premultiplied RGBA; wl_shm Argb8888 (LE): B,G,R,A premultiplied
        for (d, s) in canvas.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
        let sf = self.surf.as_ref().unwrap();
        sf.wl().damage_buffer(0, 0, w as i32, h as i32);
        buffer.attach_to(sf.wl()).unwrap();
        sf.commit();
    }

    fn th(&self) -> &'static theme::Theme {
        &theme::THEMES[self.settings.theme.min(theme::THEMES.len() - 1)]
    }

    /// Panel background: a three-colour diagonal gradient whose colours fade into each other, drifting slowly.
    fn fill_bg(&mut self, pm: &mut Pixmap, w: f32, h: f32) {
        let t_bg = std::time::Instant::now();
        let th = self.th();
        let phase = if self.drift_on() { (self.t0.elapsed().as_millis() / 250) as u32 } else { 0 };
        let key = (pm.width(), pm.height(), self.settings.theme, phase);
        if let Some((cw, ch, ct, cp, cache)) = &self.bg_cache {
            if (*cw, *ch, *ct, *cp) == key && cache.width() == pm.width() && cache.height() == pm.height() {
                pm.data_mut().copy_from_slice(cache.data());
                self.bg_ms.set(t_bg.elapsed().as_secs_f64() * 1000.0);
                return;
            }
        }
        let off = theme::drift_offset(self.t0.elapsed().as_secs_f32(), w, self.drift_on());
        let c = |k: usize| Color::from_rgba8(th.bg[k].0, th.bg[k].1, th.bg[k].2, 245);
        let g = LinearGradient::new(
            Point::from_xy(off, 0.0),
            Point::from_xy(w + off, h),
            vec![GradientStop::new(0.0, c(0)), GradientStop::new(0.5, c(1)), GradientStop::new(1.0, c(2))],
            SpreadMode::Reflect,
            Transform::identity(),
        );
        let mut p = Paint::default();
        p.anti_alias = true;
        match g {
            Some(g) => p.shader = g,
            None => p.set_color_rgba8(th.bg[0].0, th.bg[0].1, th.bg[0].2, 245),
        }
        let mut built = Pixmap::new(pm.width(), pm.height()).unwrap();
        built.fill_path(&rrect(0.0, 0.0, w, h, 18.0), &p, FillRule::Winding, Transform::identity(), None);
        pm.data_mut().copy_from_slice(built.data());
        self.bg_cache = Some((key.0, key.1, key.2, key.3, built));
        self.bg_ms.set(t_bg.elapsed().as_secs_f64() * 1000.0);
    }

    fn settings_rows(&self) -> usize {
        THEME_ROWS + 13
    }

    /// The drift animation runs only when its own switch is on and reduced motion is off (item 13).
    fn drift_on(&self) -> bool {
        self.settings.drift && !self.settings.reduced_motion
    }

    fn apply_setting(&mut self, row: usize) {
        if row < THEME_ROWS {
            self.settings.theme = (self.settings.theme + 1) % theme::THEMES.len();
        } else if row == THEME_ROWS {
            self.settings.drift = !self.settings.drift;
        } else if row == THEME_ROWS + 1 {
            self.settings.reduced_motion = !self.settings.reduced_motion;
        } else if row == THEME_ROWS + 2 {
            self.settings.speak = !self.settings.speak;
            if !self.settings.speak {
                self.stop_speaking();
            }
        } else if row == THEME_ROWS + 7 {
            self.settings.assist = !self.settings.assist;
            bridge::set_assist_enabled(self.settings.assist);
        } else if row == THEME_ROWS + 8 {
            self.settings.speech_rate = (self.settings.speech_rate + 1) % theme::SPEECH_RATES.len();
        } else if row == THEME_ROWS + 6 {
            self.toggle_history();
        } else if row == THEME_ROWS + 5 {
            self.settings.mic_blocked = !self.settings.mic_blocked;
            if self.settings.mic_blocked {
                match self.vstate {
                    VState::Listening { .. } => self.cancel_listening(),
                    VState::Working => self.cancel_working(),
                    VState::Idle => {}
                }
            }
        } else if row == THEME_ROWS + 4 {
            self.settings.offline = !self.settings.offline;
            pawline_core::netgate::set_offline(self.settings.offline);
        } else if row == THEME_ROWS + 9 {
            self.settings.files_blocked = !self.settings.files_blocked;
            pawline_core::filesgate::set_read_only(self.settings.files_blocked);
        } else if row == THEME_ROWS + 10 {
            self.settings.voice = (self.settings.voice + 1) % theme::VOICES.len();
        } else if row == THEME_ROWS + 11 {
            self.open_model_prompt(pawline_core::models::Kind::Vision);
            return;
        } else if row == THEME_ROWS + 12 {
            self.open_model_prompt(pawline_core::models::Kind::Speech);
            return;
        } else {
            let i = theme::TEXT_SIZES.iter().position(|p| *p == self.settings.text_pct).unwrap_or(0);
            self.settings.text_pct = theme::TEXT_SIZES[(i + 1) % theme::TEXT_SIZES.len()];
            theme::set_text_pct(self.settings.text_pct);
            self.scroll = 0.0;
            self.plan_scroll = 0.0;
        }
        if let Some(p) = settings_path() {
            let _ = theme::save(&p, &self.settings);
        }
    }

    fn settings_geom(&self) -> (f32, f32) {
        (CHAT_TOP + 34.0, 26.0)
    }

    /// Top and bottom of the scrollable settings area: below the header line, above the window edge.
    fn settings_viewport(&self) -> (f32, f32) {
        (CHAT_TOP + 34.0, self.h as f32 - 12.0)
    }

    /// Privacy notes shown under the settings rows. Assembled in one place so the drawn text and the
    /// scrollable content height can never disagree.
    fn settings_notes(&self) -> Vec<String> {
        let mut notes = vec![
            "The two model rows take a file you already have: Enter, then type or paste its full path (an empty box means automatic). Pawline never downloads a model.".to_string(),
            "Offline mode stops Pawline's own requests only, not apps you open.".to_string(),
            history::NOTE.to_string(),
        ];
        // Offline mode covers Pawline's built-in requests only. Say when a custom speech command is configured.
        let custom: Vec<&str> = ["PAWLINE_STT_CMD", "PAWLINE_TTS_CMD", "PAWLINE_REC_CMD"].into_iter().filter(|k| std::env::var_os(k).is_some()).collect();
        if !custom.is_empty() {
            notes.push(format!("Custom command set ({}): Pawline cannot control whether it uses the network.", custom.join(", ")));
        }
        notes
    }

    /// Full height of the scrollable settings content (rows plus wrapped notes), in pixels.
    fn settings_content_h(&mut self, w: f32) -> f32 {
        let (_, rh) = self.settings_geom();
        let mut hgt = self.settings_rows() as f32 * (rh + 4.0) + 14.0 + 33.0;
        for n in self.settings_notes() {
            hgt += self.wrap(&n, 12.0, w - 2.0 * PAD - 8.0).len() as f32 * 15.0;
        }
        hgt
    }

    /// Keep the selected settings row inside the visible area (called after Up/Down). On the last
    /// row the notes below it count too, so a keyboard-only user can read the whole panel.
    fn settings_ensure_visible(&mut self) {
        let (_, rh) = self.settings_geom();
        let (top, bot) = self.settings_viewport();
        let row_top = self.settings_sel as f32 * (rh + 4.0);
        let item_bot = if self.settings_sel + 1 == self.settings_rows() {
            self.settings_content_h(self.w as f32)
        } else {
            row_top + rh
        };
        self.settings_scroll = scroll_to_visible(self.settings_scroll, row_top, item_bot, bot - top);
    }

    /// Fill a rounded rect clipped to the visible settings area.
    fn settings_fill(&self, pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, c: (u8, u8, u8, u8)) {
        let (top, bot) = self.settings_viewport();
        let (y0, y1) = (y.max(top), (y + h).min(bot));
        if y1 > y0 {
            fill(pm, &rrect(x, y0, w, y1 - y0, r), c);
        }
    }

    fn draw_settings(&mut self, pm: &mut Pixmap, w: f32, h: f32) {
        self.text(pm, "Settings", PAD + 4.0, CHAT_TOP + 18.0, 16.0, (235, 230, 250), (0.0, h));
        // Version display: local only, from the package version at build time. Right-aligned on the
        // header line so the settings layout grows by zero rows (no scroll layout yet).
        let ver = concat!("Pawline ", env!("CARGO_PKG_VERSION"));
        let vw = self.measure(ver, 12.0, shape::Mode::Auto);
        self.text(pm, ver, (w - PAD - 4.0 - vw).max(PAD + 90.0), CHAT_TOP + 18.0, 12.0, (150, 145, 175), (0.0, h));
        let (top, rh) = self.settings_geom();
        let (_, bot) = self.settings_viewport();
        let content = self.settings_content_h(w);
        self.settings_scroll = scroll_clamp(self.settings_scroll, content, bot - top);
        let scroll = self.settings_scroll;
        let clip = (top, bot);
        for k in 0..self.settings_rows() {
            let y = top + k as f32 * (rh + 4.0) - scroll;
            if y + rh < top || y > bot {
                continue;
            }
            let sel = k == self.settings_sel;
            self.settings_fill(pm, PAD - 2.0, y, w - 2.0 * PAD + 4.0, rh, 10.0, if sel { (70, 64, 110) } else { (44, 40, 64) }.rgba());
            if k < THEME_ROWS {
                let t = &theme::THEMES[self.settings.theme.min(theme::THEMES.len() - 1)];
                for (i, c) in t.bg.iter().enumerate() {
                    self.settings_fill(pm, PAD + 8.0 + i as f32 * 18.0, y + 4.0, 18.0, 18.0, 4.0, (c.0, c.1, c.2, 255));
                }
                self.settings_fill(pm, PAD + 66.0, y + 4.0, 18.0, 18.0, 9.0, (t.accent.0, t.accent.1, t.accent.2, 255));
                let label = format!("Theme: {} (Enter for next)", t.name);
                self.text(pm, &label, PAD + 96.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 12 {
                let label = format!("Voice model (whisper): {} - Enter to change", model_file_label(pawline_core::models::Kind::Speech));
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 11 {
                let label = format!("Screen model (SmolVLM): {} - Enter to change", model_file_label(pawline_core::models::Kind::Vision));
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 10 {
                let label = format!("Voice (espeak voices only): {} (Enter to change)", theme::VOICES[self.settings.voice.min(theme::VOICES.len() - 1)].0);
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 9 {
                let label = format!("File changes: {}", if self.settings.files_blocked { "BLOCKED (Pawline stays read-only)" } else { "allowed" });
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 8 {
                let label = format!("Speech rate: {} (Enter to change)", theme::SPEECH_RATES[self.settings.speech_rate.min(theme::SPEECH_RATES.len() - 1)].0);
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 7 {
                let label = format!("AI suggestions (local model): {}", if self.settings.assist { "on" } else { "off" });
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 6 {
                let label = format!("Keep conversation on this computer: {}", if self.settings.keep_history { "ON" } else { "off" });
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 5 {
                let label = format!("Microphone: {}", if self.settings.mic_blocked { "BLOCKED (voice input off)" } else { "allowed when you press the mic button" });
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 4 {
                let label = format!("Offline mode (Pawline's own online features): {}", if self.settings.offline { "ON" } else { "off" });
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 3 {
                let label = format!("Text size: {}% (Enter to change)", self.settings.text_pct);
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 2 {
                let label = format!("Speak replies aloud (local engine): {}", if self.settings.speak { "on" } else { "off" });
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else if k == THEME_ROWS + 1 {
                let label = format!("Reduced motion (pauses colour drift): {}", if self.settings.reduced_motion { "ON" } else { "off" });
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            } else {
                let label = if self.settings.reduced_motion && self.settings.drift {
                    "Colours drift slowly: paused (reduced motion is on)".to_string()
                } else {
                    format!("Colours drift slowly: {}", if self.settings.drift { "on" } else { "off" })
                };
                self.text(pm, &label, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), clip);
            }
        }
        let note_y = top + self.settings_rows() as f32 * (rh + 4.0) + 14.0 - scroll;
        self.text(pm, "Up/Down choose, Enter applies, Esc closes. The settings file", PAD + 4.0, note_y, 12.0, (190, 185, 215), clip);
        self.text(pm, "holds only these switches, no message text.", PAD + 4.0, note_y + 15.0, 12.0, (190, 185, 215), clip);
        let mut ny = note_y + 33.0;
        for n in self.settings_notes() {
            for l in self.wrap(&n, 12.0, w - 2.0 * PAD - 8.0) {
                self.text(pm, &l, PAD + 4.0, ny, 12.0, (190, 185, 215), clip);
                ny += 15.0;
            }
        }
        // Scrollbar, drawn only when the content is taller than the visible area.
        if content > bot - top {
            let vh = bot - top;
            fill(pm, &rrect(w - 7.0, top, 3.0, vh, 1.5), (60, 56, 84, 255));
            let thumb_h = (vh * vh / content).max(18.0);
            let thumb_y = top + (vh - thumb_h) * scroll / (content - vh);
            fill(pm, &rrect(w - 7.0, thumb_y, 3.0, thumb_h, 1.5), (140, 130, 190, 255));
        }
    }

    fn draw_card(&mut self, pm: &mut Pixmap) {
        let (w, h) = (self.w as f32, self.h as f32);
        self.fill_bg(pm, w, h);
        self.orb(pm, 34.0, 32.0, 17.0, self.busy);
        let title = if self.busy {
            "Pawline  (working, Esc cancels)"
        } else if bridge::ONLINE_CHAT_UI.load(std::sync::atomic::Ordering::Relaxed) {
            "Pawline  [online chat ON]"
        } else {
            "Pawline"
        };
        self.text(pm, title, 62.0, 38.0, 18.0, (235, 230, 250), (0.0, h));
        // settings button (three slider lines), left of the collapse button
        self.r_gear = (w - 80.0, 14.0, 30.0, 30.0);
        fill(pm, &rrect(self.r_gear.0, self.r_gear.1, 30.0, 30.0, 8.0), if self.settings_open { self.th().accent } else { (52, 48, 70) }.rgba());
        for (k, dx) in [8.0f32, 15.0, 10.0].iter().enumerate() {
            let ly = self.r_gear.1 + 9.0 + k as f32 * 6.0;
            fill(pm, &rrect(self.r_gear.0 + 6.0, ly, 18.0, 1.6, 0.8), (220, 215, 235, 255));
            fill(pm, &rrect(self.r_gear.0 + 4.0 + dx, ly - 2.0, 4.0, 5.6, 2.0), (255, 255, 255, 255));
        }
        // collapse button
        self.r_collapse = (w - 44.0, 14.0, 30.0, 30.0);
        fill(pm, &rrect(self.r_collapse.0, self.r_collapse.1, 30.0, 30.0, 8.0), (52, 48, 70, 255));
        self.text(pm, "-", w - 33.0, 36.0, 20.0, (220, 215, 235), (0.0, h));

        let inner_w = w - 2.0 * PAD;
        if self.confirm.is_some() {
            self.draw_confirm(pm, w, h, inner_w);
        } else if self.settings_open {
            self.draw_settings(pm, w, h);
        } else {
            self.draw_chat(pm, w, h, inner_w);
            // input box: wraps onto up to MAX_IN_LINES lines, then scrolls by line
            // Left inset leaves room for the screen-share pill, right keeps room for the mic.
            let wmax = inner_w - 30.0 - SHARE_INSET;
            let chars: Vec<char> = self.input.text().chars().collect();
            self.input_w = wmax;
            let full = self.shaper.layout(&self.input.text(), px(), shape::Mode::Auto);
            let widths: Vec<f32> = full.ext.iter().map(|e| (e.1 - e.0).max(0.0)).collect();
            let spaces: Vec<bool> = chars.iter().map(|c| *c == ' ').collect();
            let lines = wrap_ranges(&widths, wmax, &spaces);
            let nl = lines.len().clamp(1, MAX_IN_LINES);
            let caret = self.input.caret();
            let cl = line_of(&lines, caret);
            if cl < self.input_top {
                self.input_top = cl;
            }
            if cl >= self.input_top + nl {
                self.input_top = cl + 1 - nl;
            }
            self.input_top = self.input_top.min(lines.len().saturating_sub(nl));
            self.input_extra = (nl as f32 - 1.0) * lh() + self.chip_h();
            let bh = 40.0 + self.input_extra;
            let top = h - 12.0 - bh;
            self.input_box_top = top;
            if let Some((_, prev)) = &self.reply {
                let sy = top - REPLY_H;
                fill(pm, &rrect(PAD - 2.0, sy, w - 2.0 * PAD + 4.0, REPLY_H + 6.0, 8.0), (40, 36, 60, 255));
                fill(pm, &rrect(PAD + 4.0, sy + 4.0, 3.0, 14.0, 1.5), (34, 211, 238, 255));
                let label = format!("Reply (local, not sent): {prev}   [x]");
                self.text(pm, &label, PAD + 12.0, sy + 16.0, 12.0, (200, 195, 225), (0.0, h));
            }
            fill(pm, &rrect(PAD - 2.0, top, w - 2.0 * PAD + 4.0, bh, 12.0), self.th().input.rgba());
            let col = if self.busy { (150, 145, 165) } else { (255, 255, 255) };
            let sel = self.input.sel();
            for k in 0..nl {
                let li = self.input_top + k;
                let (ls, le) = lines[li];
                let ly = top + 6.0 + self.chip_h() + k as f32 * lh();
                let text: String = chars[ls..le].iter().collect();
                let laid = self.shaper.layout(&text, px(), shape::Mode::Auto);
                let x0 = PAD + 8.0 + SHARE_INSET + if laid.rtl { (wmax - laid.width).max(0.0) } else { 0.0 };
                if let Some((sa, sb)) = sel {
                    let (a, b) = (sa.max(ls), sb.min(le));
                    if b > a {
                        for (l, r) in laid.sel_rects(a - ls, b - ls) {
                            fill(pm, &rrect(x0 + l, ly, r - l, lh(), 3.0), self.th().accent.rgba());
                        }
                    }
                }
                self.text(pm, &text, x0, ly + 15.0, px(), col, (0.0, h));
                if li == cl {
                    let cx = laid.caret_x(caret.min(le) - ls);
                    fill(pm, &rrect(x0 + cx, ly + 1.0, 2.0, lh() - 2.0, 1.0), (255, 255, 255, 255));
                }
            }
            self.input_lines = lines;
            if let Some(t) = self.toast {
                let tw = self.measure(t, 12.0, shape::Mode::Auto);
                self.text(pm, t, (w - PAD - 36.0 - tw).max(PAD), top - 6.0, 12.0, (170, 165, 195), (0.0, h));
            }
            self.draw_menu(pm, w, h);
            self.pill_refresh();
            self.draw_zi(pm, w, h);
            self.draw_pill_rows(pm, w, h);
            self.draw_pill(pm, h);
            self.draw_voice(pm, w, h);
        }
    }

    fn draw_chat(&mut self, pm: &mut Pixmap, w: f32, h: f32, inner_w: f32) {
        // Scroll hints get their own reserved rows (only while scrolled), so they never cover text.
        let hint_top = self.chat_max > 0.0 && self.scroll < self.chat_max - 1.0;
        let hint_bot = self.scroll > 1.0;
        let top0 = CHAT_TOP;
        let voice_bar = !matches!(self.vstate, VState::Idle) || self.speaking.is_some() || self.vnote;
        // The zi chooser (pick rows) is an overlay above the input box: shrink the
        // message view while it is up so the last bubble is never hidden under it.
        let zi_h = if self.zi_active() { self.zi_rows.len() as f32 * 26.0 + 22.0 + 8.0 + 8.0 } else { 0.0 };
        let bot0 = h - BOTTOM - self.input_extra + 4.0 - if self.reply.is_some() { REPLY_H } else { 0.0 } - if voice_bar { 34.0 } else { 0.0 } - zi_h;
        let top = top0 + if hint_top { 20.0 } else { 0.0 };
        let bot = bot0 - if hint_bot { 20.0 } else { 0.0 };
        // layout all messages
        let bub_w = inner_w - 40.0;
        let mut items: Vec<(bool, String, Vec<String>, f32, Option<Pixmap>, Option<String>, Option<Vec<md::VLine>>)> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        self.bubbles.clear();
        let mut total = 0.0;
        let msgs: Vec<(bool, String, String, Option<Pixmap>, Option<String>, bool)> = self.msgs.iter().map(|m| (m.user, m.kind.clone(), m.text.clone(), m.thumb.clone(), m.quote.clone(), m.md)).collect();
        for (user, kind, text, thumb, quote, is_md) in msgs {
            let mdl = if is_md {
                let spaced = match text.rsplit_once("\nTook ") {
                    Some((b, t)) => format!("{b}\n\nTook {t}"),
                    None => text.clone(),
                };
                let blocks = md::parse(&spaced);
                let sh = &mut self.shaper;
                Some(md::layout(&blocks, bub_w - 20.0, &mut |c, px| {
                    let mut b = [0u8; 4];
                    sh.measure(c.encode_utf8(&mut b), px, shape::Mode::Auto)
                }))
            } else {
                None
            };
            let lines = if mdl.is_some() { vec![] } else { self.wrap(&text, px(), bub_w - 20.0) };
            let body_h = match &mdl {
                Some(m) => md::height(m),
                None => lines.len() as f32 * lh(),
            };
            let bh = body_h + 14.0 + quote.as_ref().map_or(0.0, |_| 18.0) + thumb.as_ref().map_or(0.0, |t| t.height() as f32 + 6.0);
            total += bh + 8.0;
            texts.push(text.clone());
            items.push((user, kind, lines, bh, thumb, quote, mdl));
        }
        let view = bot - top;
        self.chat_max = (total - view).max(0.0);
        if self.scroll > self.chat_max {
            self.scroll = self.chat_max;
        }
        // y of content start so that the bottom aligns with `bot` + scroll
        let mut cp = Pixmap::new(w as u32, view as u32).unwrap();
        let mut y = view - total + self.scroll;
        for (idx, (user, kind, lines, bh, thumb, quote, mdl)) in items.into_iter().enumerate() {
            let mut bw0 = 0.0f32;
            for l in &lines {
                bw0 = bw0.max(self.measure(l, px(), line_mode(l)));
            }
            let qw = match &quote {
                Some(q) => (self.measure(q, 12.0, shape::Mode::Auto) + 8.0).min(bub_w - 20.0),
                None => 0.0,
            };
            if let Some(m) = &mdl {
                for vl in m {
                    let t: String = vl.runs.iter().map(|r| r.text.as_str()).collect();
                    bw0 = bw0.max(vl.indent + self.measure(&t, vl.px, line_mode(&t)) + if vl.marker.is_some() { 0.0 } else { 0.0 });
                }
            }
            let bw = bw0.max(qw).max(thumb.as_ref().map_or(0.0, |t| t.width() as f32)) + 20.0;
            let bx = if user { w - PAD - bw } else { PAD };
            if y + bh > 0.0 && y < view {
                self.bubbles.push(((bx, top + y.max(0.0), bw, (bh).min(view - y.max(0.0)).min(y + bh)), texts[idx].clone()));
                let col = if user {
                    self.th().user.rgba()
                } else if kind == "error" || kind == "failed" {
                    (92, 40, 52, 255)
                } else {
                    (46, 42, 64, 255)
                };
                fill(&mut cp, &rrect(bx, y, bw, bh, 12.0), col);
                let qh = quote.as_ref().map_or(0.0, |_| 18.0);
                if let Some(q) = &quote {
                    fill(&mut cp, &rrect(bx + 8.0, y + 7.0, 3.0, 14.0, 1.5), (34, 211, 238, 255));
                    self.text(&mut cp, q, bx + 16.0, y + 18.0, 12.0, (170, 165, 195), (0.0, view));
                }
                if let Some(m) = &mdl {
                    let mut yy = y + qh + 7.0;
                    for vl in m {
                        self.draw_vline(&mut cp, vl, bx + 10.0, bw - 20.0, yy, (0.0, view));
                        yy += vl.h;
                    }
                }
                for (i, l) in lines.iter().enumerate() {
                    self.para(&mut cp, l, bx + 10.0, bw - 20.0, y + qh + 7.0 + (i as f32 + 1.0) * lh() - 5.0, px(), (235, 232, 245), (0.0, view), line_mode(l));
                }
                if let Some(t) = &thumb {
                    let body_h = mdl.as_ref().map_or(lines.len() as f32 * lh(), |m| md::height(m));
                    let ty = y + qh + 7.0 + body_h + 2.0;
                    cp.draw_pixmap((bx + 10.0) as i32, ty as i32, t.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
                }
            }
            y += bh + 8.0;
        }
        pm.draw_pixmap(0, top as i32, cp.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        if hint_top {
            self.text(pm, "^ older (PageUp / wheel)", PAD + 6.0, top0 + 14.0, 12.0, (170, 165, 195), (0.0, h));
        }
        if hint_bot {
            self.text(pm, "v newer (PageDown)", PAD + 6.0, bot0 - 5.0, 12.0, (170, 165, 195), (0.0, h));
        }
    }

    /// One Markdown line: heading size, bold (drawn twice, 0.7 px apart), code on a darker pad, links underlined
    /// with their address visible, quote bar, bullet markers. Text only; nothing here is clickable.
    fn draw_vline(&mut self, pm: &mut Pixmap, vl: &md::VLine, x: f32, w: f32, top: f32, clip: (f32, f32)) {
        let base = top + vl.h - 5.0 - if matches!(vl.kind, md::Kind::Heading) { 3.0 } else { 0.0 };
        match vl.kind {
            md::Kind::Rule => {
                fill(pm, &rrect(x, top + vl.h / 2.0, w, 1.5, 0.7), (110, 104, 140, 255));
                return;
            }
            md::Kind::Quote => fill(pm, &rrect(x, top, 3.0, vl.h, 1.5), (34, 211, 238, 255)),
            md::Kind::Code => {
                let tw: f32 = vl.runs.iter().map(|r| r.text.as_str()).collect::<String>().chars().count() as f32;
                let _ = tw;
                fill(pm, &rrect(x, top, w, vl.h, 4.0), (28, 25, 42, 255));
            }
            _ => {}
        }
        if let Some(m) = &vl.marker {
            self.text(pm, m, x + vl.indent - 16.0, base, vl.px, (190, 185, 215), clip);
        }
        let all: String = vl.runs.iter().map(|r| r.text.as_str()).collect();
        if shape::has_rtl(&all) {
            // right-to-left lines are drawn as one piece (bold/code styling is dropped on those lines)
            self.para(pm, &all, x + vl.indent, w - vl.indent, base, vl.px, (235, 232, 245), clip, line_mode(&all));
            return;
        }
        let mut cx = x + vl.indent + if matches!(vl.kind, md::Kind::Code) { 0.0 } else { 0.0 };
        for r in &vl.runs {
            let wdt = self.measure(&r.text, vl.px, line_mode(&r.text));
            let (col, boldish) = match (r.style, &vl.kind) {
                (md::Style::Bold, _) | (_, md::Kind::Heading) => ((255, 255, 255), true),
                (md::Style::Code, _) | (_, md::Kind::Code) => ((150, 230, 220), false),
                (md::Style::Link, _) => ((120, 190, 255), false),
                (_, md::Kind::Quote) => ((190, 185, 215), false),
                _ => ((235, 232, 245), false),
            };
            if matches!(r.style, md::Style::Code) && !matches!(vl.kind, md::Kind::Code) {
                fill(pm, &rrect(cx - 2.0, top + 1.0, wdt + 4.0, vl.h - 2.0, 4.0), (28, 25, 42, 255));
            }
            self.text_m(pm, &r.text, cx, base, vl.px, col, clip, line_mode(&r.text));
            if boldish {
                self.text_m(pm, &r.text, cx + 0.7, base, vl.px, col, clip, line_mode(&r.text));
            }
            if matches!(r.style, md::Style::Link) {
                fill(pm, &rrect(cx, base + 2.0, wdt, 1.2, 0.5), (120, 190, 255, 255));
            }
            cx += wdt;
        }
    }

    fn draw_confirm(&mut self, pm: &mut Pixmap, w: f32, h: f32, inner_w: f32) {
        let text = self.confirm.clone().unwrap();
        let top = CHAT_TOP;
        let bot = h - BOTTOM - 8.0;
        let panel = rrect(PAD - 4.0, top, w - 2.0 * PAD + 8.0, bot - top, 14.0);
        fill(pm, &panel, (29, 20, 64, 255));
        stroke(pm, &panel, (124, 58, 237, 255), 1.5);
        let text = if shape::has_bidi_control(&text) {
            format!("WARNING: a name below contains hidden text-direction characters (shown as a replacement mark). Check the full path carefully.\n{text}")
        } else {
            text
        };
        let lines = self.wrap(&text, px(), inner_w - 16.0);
        // Deck pictures: a labelled strip above the text. It scrolls with the text, so the card text is never covered.
        const PREVIEW_NOTE: &str = "Picture preview, decoded here from the bytes that go into the file. Not a PowerPoint render.";
        let note_lines = if self.confirm_thumbs.is_empty() { vec![] } else { self.wrap(PREVIEW_NOTE, px(), inner_w - 16.0) };
        let strip = if self.confirm_thumbs.is_empty() { 0.0 } else { THUMB_H as f32 + 8.0 + lh() * note_lines.len() as f32 };
        let total = lines.len() as f32 * lh() + 16.0 + strip;
        let view = bot - top - 6.0;
        self.plan_max = (total - view).max(0.0);
        if self.plan_scroll > self.plan_max {
            self.plan_scroll = self.plan_max;
        }
        if strip > 0.0 {
            for (k, nl) in note_lines.iter().enumerate() {
                let ly = top + 8.0 + (k as f32 + 1.0) * lh() - 5.0 - self.plan_scroll;
                self.text_m(pm, nl, PAD + 4.0, ly, px(), (190, 185, 215), (top + 3.0, bot - 3.0), shape::Mode::Strict);
            }
            let mut x = PAD + 4.0;
            let ty = top + 8.0 + lh() * note_lines.len() as f32 - self.plan_scroll;
            // Clip to the card panel so a scrolled picture never paints over the header or the buttons.
            let mut clip = tiny_skia::Mask::new(pm.width(), pm.height());
            if let (Some(c), Some(r)) = (clip.as_mut(), tiny_skia::Rect::from_xywh(PAD, top + 3.0, w - 2.0 * PAD, (bot - 3.0) - (top + 3.0))) {
                c.fill_path(&tiny_skia::PathBuilder::from_rect(r), tiny_skia::FillRule::Winding, false, Transform::identity());
            }
            for t in &self.confirm_thumbs {
                pm.draw_pixmap(x as i32, ty as i32, t.as_ref(), &PixmapPaint::default(), Transform::identity(), clip.as_ref());
                x += t.width() as f32 + 8.0;
            }
        }
        for (i, l) in lines.iter().enumerate() {
            let y = top + 8.0 + strip + (i as f32 + 1.0) * lh() - 5.0 - self.plan_scroll;
            self.text_m(pm, l, PAD + 4.0, y, px(), (235, 230, 255), (top + 3.0, bot - 3.0), shape::Mode::Strict);
        }
        let can_yes = self.can_approve();
        if self.plan_max > 0.0 && !can_yes {
            self.text(pm, "scroll down to read the whole plan (Down / PageDown / wheel)", PAD + 2.0, bot + 12.0, 12.0, (250, 200, 120), (0.0, h));
        }
        // buttons
        let by = h - 46.0;
        self.r_yes = (PAD, by, 120.0, 34.0);
        self.r_no = (PAD + 136.0, by, 120.0, 34.0);
        let (yes_bg, yes_fg) = if can_yes { ((46, 125, 80, 255), (255, 255, 255)) } else { ((60, 60, 66, 255), theme::DISABLED_FG) };
        fill(pm, &rrect(self.r_yes.0, by, 120.0, 34.0, 10.0), yes_bg);
        fill(pm, &rrect(self.r_no.0, by, 120.0, 34.0, 10.0), (110, 60, 70, 255));
        self.text(pm, "Do it", self.r_yes.0 + 36.0, by + 23.0, 15.0, yes_fg, (0.0, h));
        self.text(pm, "Cancel", self.r_no.0 + 30.0, by + 23.0, 15.0, (255, 255, 255), (0.0, h));
        let fr = if self.focus == Btn::Yes { self.r_yes } else { self.r_no };
        stroke(pm, &rrect(fr.0 - 2.0, fr.1 - 2.0, fr.2 + 4.0, fr.3 + 4.0, 12.0), (34, 211, 238, 255), 2.5);
        self.text(pm, "Left/Right, Enter", PAD + 280.0, by + 21.0, 12.0, theme::HINT, (0.0, h));
    }

    /// "Do it" is enabled only when the entire plan has been seen.
    fn can_approve(&self) -> bool {
        self.confirm.is_some() && !self.busy && self.plan_scroll >= self.plan_max - 1.0
    }

    fn on_ctl(&mut self, c: ctl::Ctl) {
        match c {
            ctl::Ctl::Show => self.set_expanded(true),
            ctl::Ctl::Hide => {
                self.hidden = true;
                self.expanded = false;
                self.draw();
            }
            ctl::Ctl::Stop => {
                // Kill switch from a desktop bind ("pawline --ctl stop"): the running request is
                // abandoned and speech stops. An open card is deliberately left alone - it still
                // needs a click, so there is nothing there to cancel.
                self.cancel_working();
                self.stop_speaking();
                self.toast = Some("Stopped");
                self.draw();
            }
            ctl::Ctl::Toggle => {
                if self.hidden || !self.expanded {
                    self.set_expanded(true);
                } else {
                    self.set_expanded(false);
                }
            }
        }
    }

    fn set_expanded(&mut self, exp: bool) {
        self.expanded = exp;
        self.hidden = !exp && self.panel_only;
        if exp {
            self.w = W;
            self.h = H;
        } else {
            (self.w, self.h) = if self.bar { (BAR_W, BAR_H) } else { (COMPACT, COMPACT) };
        }
        #[cfg(unix)]
        match self.surf.as_ref() {
            None => {}
            Some(Surf::Layer(l)) => {
                // The open card docks in the corner so it always fits the screen; the orb returns to where it was left.
                let m = if exp { (12, 12) } else { self.margin };
                l.set_margin(m.0, m.1, 0, 0);
                l.set_size(self.w, self.h)
            }
            Some(Surf::Win(win)) => {
                win.set_min_size(Some((self.w, self.h)));
                win.set_max_size(Some((self.w, self.h)));
            }
        }
        self.draw();
    }

    /// Closed form: orb <-> slim strip you can type into.
    fn toggle_bar(&mut self) {
        if self.expanded {
            return;
        }
        self.bar = !self.bar;
        self.set_expanded(false);
    }

    fn draw_bar(&mut self, pm: &mut Pixmap) {
        let (w, h) = (self.w as f32, self.h as f32);
        fill(pm, &rrect(0.0, 0.0, w, h, 14.0), (30, 28, 40, 245));
        self.orb(pm, 20.0, h / 2.0, 11.0, self.busy);
        let chars: Vec<char> = self.input.text().chars().collect();
        if chars.is_empty() {
            self.text(pm, "Ask Pawline...", 40.0, h / 2.0 + 5.0, px(), theme::HINT, (0.0, w));
            return;
        }
        let full = self.shaper.layout(&self.input.text(), px(), shape::Mode::Auto);
        let widths: Vec<f32> = full.ext.iter().map(|e| (e.1 - e.0).max(0.0)).collect();
        let avail = w - 40.0 - 12.0;
        let caret = self.input.caret().min(chars.len());
        let mut start = 0;
        while start < caret && widths[start..caret].iter().sum::<f32>() > avail - 4.0 {
            start += 1;
        }
        let mut end = start;
        let mut used = 0.0;
        while end < chars.len() && used + widths[end] <= avail {
            used += widths[end];
            end += 1;
        }
        let shown: String = chars[start..end].iter().collect();
        let laid = self.shaper.layout(&shown, px(), shape::Mode::Auto);
        let x0 = 40.0 + if laid.rtl { (avail - laid.width).max(0.0) } else { 0.0 };
        self.text(pm, &shown, x0, h / 2.0 + 5.0, px(), (255, 255, 255), (0.0, w));
        let cx = laid.caret_x(caret.min(end) - start);
        fill(pm, &rrect(x0 + cx, h / 2.0 - 9.0, 2.0, 18.0, 1.0), (255, 255, 255, 255));
    }

    /// Archived copies made by "new conversation", oldest first.
    /// "search history for X": read-only search of the saved conversation and archived copies.
    /// Never creates or changes anything; the unsaved lines on screen are not searched.
    fn reply_history_search(&mut self, query: &str) {
        let q = query.trim();
        if q.is_empty() {
            self.push(false, "message", "Say what to search for, for example: search history for cmake".into(), None);
            return;
        }
        let Some(dir) = history_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) else {
            self.push(false, "message", "There is no data folder to search.".into(), None);
            return;
        };
        let (hits, total) = history::search_dir(&dir, q);
        if total == 0 {
            let has_files = !history::list_dir(&dir).is_empty();
            let text = if has_files {
                format!("No saved line contains \"{q}\". Searched the saved conversation and archived copies; the unsaved lines on this screen were not searched.")
            } else {
                format!("No saved conversation to search for \"{q}\": history keeping is off and nothing is saved. Turn it on in Settings first. Nothing was written.")
            };
            self.push(false, "message", text, None);
            return;
        }
        let mut text = if total == 1 {
            format!("1 saved line contains \"{q}\":")
        } else {
            format!("{total} saved lines contain \"{q}\":")
        };
        for h in &hits {
            let who = if h.user { "You" } else { "Pawline" };
            let where_ = match &h.source {
                history::Src::Current => String::new(),
                history::Src::Named(slug) => format!(" (conversation \"{slug}\")"),
                history::Src::Archived => " (archived copy)".to_string(),
            };
            text.push_str(&format!("\n{who}{where_}: {}", h.text));
        }
        if total > hits.len() {
            text.push_str(&format!("\n{} more not shown.", total - hits.len()));
        }
        text.push_str("\nSearched saved files only, nothing was written or sent.");
        self.push(false, "message", text, None);
    }

    fn history_archives() -> Vec<std::path::PathBuf> {
        let Some(dir) = history_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) else { return vec![] };
        let mut v: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with("history-archived-")).unwrap_or(false))
            .collect();
        v.sort();
        v
    }

    /// Named-conversation files (history-named-*.txt), sorted (item 19).
    fn history_named_files() -> Vec<std::path::PathBuf> {
        let Some(dir) = history_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) else { return vec![] };
        let mut v: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with("history-named-") && n.ends_with(".txt")).unwrap_or(false))
            .collect();
        v.sort();
        v
    }

    /// Turn conversation keeping on or off. On saves from now; off deletes the saved file AND every
    /// archived copy (they are the same retained chat text). If anything cannot be deleted it stays
    /// on and says so.
    fn toggle_history(&mut self) {
        let Some(p) = history_path() else {
            self.push(false, "error", "No place to keep a conversation file was found, so nothing is saved.".into(), None);
            return;
        };
        if self.settings.keep_history {
            let archives = Self::history_archives();
            let named = Self::history_named_files();
            let mut failed: Vec<String> = Vec::new();
            if let Err(e) = history::delete(&p) {
                failed.push(format!("history.txt: {e}"));
            }
            for a in archives.iter().chain(named.iter()) {
                if let Err(e) = std::fs::remove_file(a) {
                    failed.push(format!("{}: {e}", a.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
                }
            }
            if let Some(d) = p.parent() {
                if let Err(e) = std::fs::remove_file(d.join("current-conversation")) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        failed.push(format!("current-conversation: {e}"));
                    }
                }
            }
            if failed.is_empty() {
                self.settings.keep_history = false;
                self.conv_name = None;
                let extra = archives.len() + named.len();
                if extra > 0 {
                    self.push(false, "message", format!("Also deleted {extra} archived or named conversation file(s) and the current conversation's name."), None);
                }
            } else {
                self.push(false, "error", format!("Could not delete everything ({}), so saving stays ON.", failed.join(", ")), None);
            }
        } else {
            self.hist_from = self.msgs.len();
            self.settings.keep_history = true;
            self.persist_history();
        }
    }

    /// Shared gate for the named-conversation commands (item 19): they keep things on disk, so
    /// they need history keeping. Returns the data dir when usable; otherwise says so honestly.
    fn named_conv_gate(&mut self) -> Option<std::path::PathBuf> {
        if !self.settings.keep_history {
            self.push(false, "message", "Naming and switching conversations keeps them on disk, so history keeping has to be on: turn it on in Settings first. Nothing was changed.".into(), None);
            self.draw();
            return None;
        }
        let Some(dir) = history_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) else {
            self.push(false, "error", "No place to keep conversation files was found, so nothing was changed.".into(), None);
            self.draw();
            return None;
        };
        Some(dir)
    }

    /// "name this conversation X" (item 19). Reversible and nothing is written but the tiny
    /// state file, so no confirm card; the reply says exactly what the name changes.
    fn name_conversation(&mut self, name: &str) {
        let name = name.trim();
        let Some(dir) = self.named_conv_gate() else { return };
        let Some(slug) = history::slugify(name) else {
            self.push(false, "error", "That name has no letters or numbers I can use in a file name. Try adding Latin letters or digits. Nothing was changed.".into(), None);
            self.draw();
            return;
        };
        if self.conv_name.as_deref().and_then(history::slugify).as_deref() == Some(slug.as_str()) {
            self.push(false, "message", format!("This conversation is already called \"{name}\". Nothing was changed."), None);
            self.draw();
            return;
        }
        if history::named_path(&dir, &slug).exists() {
            self.push(false, "error", format!("A saved conversation called \"{name}\" already exists. Say \"switch to conversation {name}\" to open it, or pick another name. Nothing was changed."), None);
            self.draw();
            return;
        }
        match history::write_current_name(&dir, Some(name)) {
            Ok(()) => {
                self.conv_name = Some(name.to_string());
                self.push(false, "message", format!("This conversation is now called \"{name}\". Its lines keep saving as you go; when you switch away or start another conversation, they are kept as history-named-{slug}.txt. Nothing was sent."), None);
            }
            Err(e) => self.push(false, "error", format!("Could not write the name ({e}). Nothing was changed."), None),
        }
        self.draw();
    }

    /// "new conversation called X" (item 19): same no-card flow as "new conversation" - the
    /// current one is stashed with its disclosure note, the fresh one gets the name.
    fn new_named_conversation(&mut self, name: &str) {
        let name = name.trim();
        let Some(dir) = self.named_conv_gate() else { return };
        let Some(slug) = history::slugify(name) else {
            self.push(false, "error", "That name has no letters or numbers I can use in a file name. Try adding Latin letters or digits. Nothing was changed.".into(), None);
            self.draw();
            return;
        };
        if history::named_path(&dir, &slug).exists() {
            self.push(false, "error", format!("A saved conversation called \"{name}\" already exists. Say \"switch to conversation {name}\" to open it. Nothing was changed."), None);
            self.draw();
            return;
        }
        if self.conv_name.as_deref().and_then(history::slugify).as_deref() == Some(slug.as_str()) {
            self.push(false, "message", format!("You are already in this conversation, and it is already called \"{name}\". Nothing was changed."), None);
            self.draw();
            return;
        }
        let (_, note) = self.stash_current_conversation();
        self.conv_name = Some(name.to_string());
        let saved_name = history::write_current_name(&dir, Some(name));
        self.hist_from = 1;
        self.msgs.clear();
        self.msgs.push(Msg { user: false, kind: "welcome".into(), md: true, text: "Hi, I am Pawline. Try: make a folder called kitten paws. Ctrl+, opens Settings, Ctrl+C copies my last reply (clicking a reply copies it), Ctrl+R replies to a message.".into(), thumb: None, quote: None });
        if let Some(n) = note {
            self.msgs.push(Msg { user: false, kind: "restored".into(), md: false, text: n, thumb: None, quote: None });
        }
        match saved_name {
            Ok(()) => self.msgs.push(Msg { user: false, kind: "message".into(), md: false, text: format!("New conversation \"{name}\" started. I remember none of the earlier lines, and none of them can trigger anything now. Nothing was sent or deleted."), thumb: None, quote: None }),
            Err(e) => self.msgs.push(Msg { user: false, kind: "error".into(), md: false, text: format!("New conversation started, but its name could not be saved ({e}); it is unnamed. Nothing else was changed."), thumb: None, quote: None }),
        }
        self.scroll = 0.0;
        self.draw();
    }

    /// "switch to conversation X" (item 19): the card names exactly what loads and where the
    /// current one goes; the decide arm does the file swap with rollback on failure.
    fn ask_switch_conversation(&mut self, name: &str) {
        let name = name.trim();
        let Some(dir) = self.named_conv_gate() else { return };
        let Some(slug) = history::slugify(name) else {
            self.push(false, "error", "That name has no letters or numbers I can use in a file name. Say \"list conversations\" to see the saved ones. Nothing was changed.".into(), None);
            self.draw();
            return;
        };
        if self.conv_name.as_deref().and_then(history::slugify).as_deref() == Some(slug.as_str()) {
            self.push(false, "message", format!("You are already in conversation \"{name}\". Nothing was changed."), None);
            self.draw();
            return;
        }
        let target = history::named_path(&dir, &slug);
        if !target.is_file() {
            self.push(false, "error", format!("There is no saved conversation called \"{name}\". Say \"list conversations\" to see them. Nothing was changed."), None);
            self.draw();
            return;
        }
        let k = history::load(&target).len();
        let cur_desc = match &self.conv_name {
            Some(n) => format!(" \"{n}\""),
            None => String::new(),
        };
        let kept = if self.conv_name.is_some() {
            " as its own named file".to_string()
        } else if history_path().map(|p| p.exists()).unwrap_or(false) {
            " as an archived copy".to_string()
        } else {
            String::new()
        };
        self.confirm = Some(format!("Switch to conversation \"{name}\" ({k} saved lines)? They load into this window. The current conversation{cur_desc} is kept first{kept}. Nothing is deleted and nothing is sent."));
        self.app_pending = Some(AppAction::SwitchConversation { target, name: name.to_string() });
        self.focus = Btn::No;
        self.plan_scroll = 0.0;
        self.draw();
    }

    /// "list conversations" (item 19): read-only numbered listing of the current saved
    /// conversation and every archived copy, with real line counts.
    fn reply_list_conversations(&mut self) {
        let Some(dir) = history_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) else {
            self.push(false, "message", "No place to keep a conversation file was found, so nothing is saved or listed.".into(), None);
            self.draw();
            return;
        };
        let entries = history::list_dir(&dir);
        if entries.is_empty() {
            let on = self.settings.keep_history;
            self.push(false, "message", if on {
                "There are no saved conversations yet: keeping is on, so lines from now on are saved. Nothing was written.".into()
            } else {
                "There are no saved conversations: history keeping is off and nothing is saved. Turn it on in Settings first. Nothing was written.".into()
            }, None);
            self.draw();
            return;
        }
        let total = entries.len();
        let mut text = String::from("Saved conversations (nothing was written or deleted):");
        for (i, e) in entries.iter().take(20).enumerate() {
            let label = if e.current {
                match &self.conv_name {
                    Some(n) => format!("current saved conversation \"{n}\""),
                    None => e.label.clone(),
                }
            } else {
                e.label.clone()
            };
            text.push_str(&format!("\n{}. {} - {} saved lines", i + 1, label, e.lines));
        }
        if total > 20 {
            text.push_str(&format!("\n... and {} more archived copies", total - 20));
        }
        text.push_str("\nSay \"delete conversation 2\" to remove one (a card asks first), \"export history\" to write them to one readable text file, or \"delete saved history\" to remove everything.");
        self.push(false, "message", text, None);
        self.draw();
    }

    /// "delete conversation N" (item 19): resolve N against a FRESH listing and show the exact
    /// file in a confirm card. A stale or wrong number deletes nothing.
    fn ask_delete_conversation(&mut self, num: &str) {
        let Some(dir) = history_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) else {
            self.push(false, "error", "No place to keep a conversation file was found, so there is nothing to delete.".into(), None);
            self.draw();
            return;
        };
        let entries = history::list_dir(&dir);
        let n: usize = num.trim().parse().unwrap_or(0);
        if n == 0 || n > entries.len() {
            self.push(false, "error", format!("There is no saved conversation number {n}: {} exist(s). Say \"list conversations\" to see them. Nothing was deleted.", entries.len()), None);
            self.draw();
            return;
        }
        let e = &entries[n - 1];
        let card = if e.current {
            format!("Delete conversation {n} - {} ({} saved lines)? This cannot be undone. The on-screen conversation stays and keeping stays ON, so lines from now on are saved fresh. Nothing else is touched.", e.label, e.lines)
        } else {
            format!("Delete conversation {n} - {} ({} saved lines)? This cannot be undone. Only that file is removed from the Pawline data folder. Nothing else is touched.", e.label, e.lines)
        };
        self.confirm = Some(card);
        self.app_pending = Some(AppAction::DeleteConversation { path: e.path.clone(), label: format!("conversation {n} ({})", e.label), current: e.current, lines: e.lines });
        self.focus = Btn::No;
        self.plan_scroll = 0.0;
        self.draw();
    }

    /// Preview + confirm card for "delete saved history": lists exactly what will go.
    fn ask_delete_history(&mut self) {
        let mut targets: Vec<std::path::PathBuf> = Vec::new();
        let mut lines = 0usize;
        if let Some(p) = history_path() {
            if p.exists() {
                lines = history::load(&p).len();
                targets.push(p);
            }
        }
        let archives = Self::history_archives();
        let na = archives.len();
        targets.extend(archives);
        let named = Self::history_named_files();
        let nn = named.len();
        targets.extend(named);
        if let Some(d) = history_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            if d.join("current-conversation").exists() {
                targets.push(d.join("current-conversation"));
            }
        }
        if targets.is_empty() {
            self.push(false, "message", "There is no saved conversation to delete: no history file and no archived or named copies exist. Nothing was done.".into(), None);
            self.draw();
            return;
        }
        let mut text = format!("Delete your saved conversation? This cannot be undone.
- history.txt ({lines} saved lines)");
        if na > 0 {
            text.push_str(&format!("\n- {na} archived conversation file(s) (history-archived-*.txt)"));
        }
        if nn > 0 {
            text.push_str(&format!("\n- {nn} named conversation file(s) (history-named-*.txt)"));
        }
        text.push_str("\nHistory keeping will also turn OFF, and the current conversation's name (if any) is forgotten. Nothing else is touched.");
        self.confirm = Some(text);
        self.app_pending = Some(AppAction::DeleteHistory(targets));
        self.focus = Btn::No;
        self.plan_scroll = 0.0;
        self.draw();
    }

    /// "remove llama server" (item 20, model management). The card names exactly the folder Pawline
    /// installed and its size; only Approve deletes anything, and nothing else on the computer is
    /// touched. Pawline's own model files, settings and conversations stay where they are.
    fn ask_remove_llama(&mut self) {
        let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
            self.push(false, "error", "I could not find your home folder, so I cannot say where the llama-server is. Nothing was removed.".into(), None);
            self.draw();
            return;
        };
        let dir = pawline_core::llamainstall::dest_dir(&home, pawline_core::llamainstall::TAG);
        if !dir.exists() {
            self.push(false, "message", format!("Pawline has not installed a llama-server here: there is nothing at {}. Nothing was removed.", dir.display()), None);
            self.draw();
            return;
        }
        let size = App::dir_size(&dir);
        let text = format!(
            "Remove the llama-server Pawline installed?\nThis deletes exactly one folder:\n- {} ({})\nYour own model files, settings and conversations are not touched. This cannot be undone, but the install card can download it again.",
            dir.display(),
            pawline_core::models::size_text(size)
        );
        self.confirm = Some(text);
        self.app_pending = Some(AppAction::RemoveLlama { dir, size });
        self.focus = Btn::No;
        self.plan_scroll = 0.0;
        self.draw();
    }

    /// "export history": write the saved conversation and archived copies to ONE readable text file
    /// in Documents (or home), after a card showing the exact path. Never overwrites (item 19).
    fn ask_export_history(&mut self) {
        let Some(dir) = history_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) else {
            self.push(false, "message", "There is no data folder to export from.".into(), None);
            self.draw();
            return;
        };
        let (text, total) = history::render_export(&dir);
        if total == 0 {
            self.push(false, "message", "There is no saved conversation to export: history keeping is off or nothing is saved. Turn it on in Settings first. Nothing was written.".into(), None);
            self.draw();
            return;
        }
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from("/"));
        let docs = home.join("Documents");
        let base = if docs.is_dir() { docs } else { home };
        let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let mut target = base.join(format!("pawline-history-{epoch}.txt"));
        for i in 1..10 {
            if !target.exists() {
                break;
            }
            target = base.join(format!("pawline-history-{epoch}-{i}.txt"));
        }
        if target.exists() {
            self.push(false, "error", "Every export name tried already exists; nothing was written. Rename or move the older exports first.".into(), None);
            self.draw();
            return;
        }
        let archives = Self::history_archives().len();
        let mut card = format!("Export your saved conversation to:\n{}", target.display());
        card.push_str(&format!("\n- {total} saved lines in total"));
        if archives > 0 {
            card.push_str(&format!("\n- includes {archives} archived conversation file(s), labelled in the export"));
        }
        card.push_str("\nThe file is plain readable text. A new file is written; existing files are never overwritten, and the originals stay as they are.");
        self.confirm = Some(card);
        self.app_pending = Some(AppAction::ExportHistory { target, text });
        self.focus = Btn::No;
        self.plan_scroll = 0.0;
        self.draw();
    }

    /// "New conversation": drop every bubble but the welcome line. The saved history file is NOT
    /// erased silently: with history ON its earlier lines are moved aside to a dated archive name
    /// first, so nothing the user chose to keep is lost (item 19).
    /// Move the saved current conversation aside for a new or switched conversation (item 19):
    /// to its own named file when it has a name (latest state wins there), else to a dated
    /// archived copy. Returns (where history.txt went, the note for the view).
    fn stash_current_conversation(&mut self) -> (Option<std::path::PathBuf>, Option<String>) {
        if !self.settings.keep_history {
            return (None, None);
        }
        let Some(p) = history_path() else { return (None, None) };
        if !p.exists() {
            return (None, None);
        }
        if let Some(slug) = self.conv_name.as_deref().and_then(history::slugify) {
            let dest = history::named_path(p.parent().unwrap_or(std::path::Path::new(".")), &slug);
            let fname = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return match std::fs::rename(&p, &dest) {
                Ok(()) => (Some(dest), Some(format!("Your saved conversation was kept as conversation \"{}\" ({fname}) in the Pawline data folder; say \"switch to conversation {}\" to bring it back.", self.conv_name.as_deref().unwrap_or(&slug), self.conv_name.as_deref().unwrap_or(&slug)))),
                Err(e) => (None, Some(format!("Could not move the saved conversation aside ({e}); it stays as it was and will still load next time."))),
            };
        }
        let stamp = {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            format!("history-archived-{t}.txt")
        };
        let dest = p.with_file_name(stamp.clone());
        match std::fs::rename(&p, &dest) {
            Ok(()) => (Some(dest), Some(format!("Your saved conversation was kept as {stamp} in the Pawline data folder; it is not loaded again. Delete it there if you don't want it."))),
            Err(e) => (None, Some(format!("Could not move the saved conversation aside ({e}); it stays as it was and will still load next time."))),
        }
    }

    fn clear_conversation_view(&mut self) {
        let (_, note) = self.stash_current_conversation();
        if self.settings.keep_history {
            self.hist_from = 1; // only the welcome line remains, and it is never saved
        } else {
            self.hist_from = 1;
        }
        // A plain "new conversation" starts unnamed.
        self.conv_name = None;
        if let Some(d) = history_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            let _ = history::write_current_name(&d, None);
        }
        self.msgs.clear();
        self.msgs.push(Msg { user: false, kind: "welcome".into(), md: true, text: "Hi, I am Pawline. Try: make a folder called kitten paws. Ctrl+, opens Settings, Ctrl+C copies my last reply (clicking a reply copies it), Ctrl+R replies to a message.".into(), thumb: None, quote: None });
        if let Some(n) = note {
            self.msgs.push(Msg { user: false, kind: "restored".into(), md: false, text: n, thumb: None, quote: None });
        }
        self.scroll = 0.0;
    }

    fn persist_history(&mut self) {
        if !self.settings.keep_history {
            return;
        }
        let lines = Self::hist_lines(&self.msgs, self.hist_from);
        if let Some(p) = history_path() {
            if history::save(&p, &lines).is_err() && !self.history_warned {
                self.history_warned = true;
                self.msgs.push(Msg { user: false, kind: "restored".into(), text: "Could not save the conversation file. It is only kept in memory.".into(), md: false, thumb: None, quote: None });
            }
        }
    }

/// The visible bubble list is the one unbounded conversation structure (item 19): a long session
/// would grow it forever. Cap it well above the history file's own newest-100 policy, so dropping
/// old VIEW bubbles can never lose anything the saved file would have kept (persist_history saves
/// from the same list and history::save keeps at most MAX_MSGS). The welcome line always stays,
/// and each drop says what happened in the view itself.
const MAX_VIEW: usize = 200;

/// Total size of the regular files under a folder, for naming what a card will delete. Read-only;
/// unreadable entries count as zero rather than failing the whole answer.
fn dir_size(dir: &std::path::Path) -> u64 {
    let mut total = 0u64;
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    for e in rd.flatten() {
        let p = e.path();
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.is_dir() => total += Self::dir_size(&p),
            Ok(m) if m.is_file() => total += m.len(),
            _ => {}
        }
    }
    total
}

fn cap_view(msgs: &mut Vec<Msg>, hist_from: &mut usize) {
    if msgs.len() <= App::MAX_VIEW {
        return;
    }
    let drop = msgs.len() - App::MAX_VIEW;
    // Never eat the welcome line (index 0); drop the oldest after it.
    let end = (1 + drop).min(msgs.len());
    // At the cap the only thing left to drop can be the previous marker itself. Counting it as a
    // dropped bubble would say "Dropped 1 older bubbles" when no bubble went (found 2026-11-28).
    let old_note = msgs[1..end].iter().find(|m| m.kind == "restored").map(|m| m.text.clone());
    let gone = msgs[1..end].iter().filter(|m| m.kind != "restored").count();
    msgs.drain(1..end);
    if *hist_from > 0 {
        *hist_from = hist_from.saturating_sub(end - 1).max(1);
    }
    let text = match (gone, old_note) {
        (0, Some(old)) => old,
        (0, None) => return,
        (n, _) => format!(
            "Dropped {n} older bubble{} from this view to keep Pawline responsive. Nothing was deleted: the saved conversation file (when on) keeps the newest lines, and this only trims what you see.",
            if n == 1 { "" } else { "s" }
        ),
    };
    msgs.insert(1, Msg {
        user: false,
        kind: "restored".into(),
        text,
        md: false,
        thumb: None,
        quote: None,
    });
    // The marker added one back; the watermark moved one down with the drain, so balance it.
    if *hist_from > 0 {
        *hist_from += 1;
    }
}

/// Messages the history file may hold, from index `from` on. The welcome line, cards, errors and
/// anything before a mid-session ON are left out.
fn hist_lines(msgs: &[Msg], from: usize) -> Vec<history::Line> {
    msgs.iter().skip(from).filter(|m| m.kind != "welcome" && history::keep_kind(m.user, &m.kind)).map(|m| history::Line { user: m.user, text: m.text.clone() }).collect()
}

    fn push(&mut self, user: bool, kind: &str, text: String, quote: Option<String>) {
        let thumb = if user { None } else { saved_picture(&text).and_then(|p| thumb::load(&p, THUMB_W, THUMB_H)) };
        self.msgs.push(Msg { user, kind: kind.into(), text, md: false, thumb, quote });
        self.scroll = 0.0;
        self.persist_history();
        Self::cap_view(&mut self.msgs, &mut self.hist_from);
    }

    /// Skill-menu rows matching what is typed (only a bare "/word", nothing else on screen).
    fn menu_rows(&self) -> Vec<usize> {
        let t = self.input.text();
        if self.busy || self.confirm.is_some() || !t.starts_with('/') || t.contains(' ') {
            return vec![];
        }
        menu_filter(&t)
    }

    /// Fill the input from the highlighted menu row. Returns true if the key was used.
    fn menu_pick(&mut self) -> bool {
        let rows = self.menu_rows();
        if rows.is_empty() {
            return false;
        }
        let i = rows[self.menu_sel.min(rows.len() - 1)];
        // the skill becomes its own chip (a second pick replaces it); the draft stays in the box
        self.input.clear();
        self.skill = Some(i);
        self.menu_sel = 0;
        true
    }

    fn vcmds(&self) -> Result<(voice::Cmd, voice::Cmd, std::path::PathBuf), String> {
        let wav = voice::temp_wav();
        let home = pawline_core::platform::home_dir().unwrap_or_default();
        let has = &voice::has_in_path;
        let rec = voice::recorder(std::env::var("PAWLINE_REC_CMD").ok().as_deref(), has, &wav)?;
        // A speech model the user pointed Pawline at wins over auto-detection.
        let pointed = pawline_core::models::store_path()
            .map(|p| pawline_core::models::load(&p))
            .and_then(|m| pawline_core::models::configured(pawline_core::models::Kind::Speech, &m, &|k| std::env::var(k).ok(), Some(&home)));
        let setup = voice::find_stt_at(&home, &|b| voice::has_in_path(b), pointed.as_deref());
        let st = voice::stt(std::env::var("PAWLINE_STT_CMD").ok().as_deref(), has, &setup, &wav)?;
        Ok((rec, st, wav))
    }

    /// Microphone button: start listening. Everything needed is checked first; nothing records if something is missing.
    fn start_listening(&mut self) {
        if !matches!(self.vstate, VState::Idle) || self.busy {
            return;
        }
        if let Err(e) = voice::mic_gate(self.settings.mic_blocked) {
            self.push(false, "message", e, None);
            self.draw();
            return;
        }
        if !self.mic_told {
            self.mic_told = true;
            self.push(false, "message", voice::mic_notice(std::env::var_os("PAWLINE_REC_CMD").is_some(), std::env::var_os("PAWLINE_STT_CMD").is_some()), None);
        }
        match self.vcmds().and_then(|(rec, st, wav)| voice::start_recording(&rec, &wav).map(|c| (c, st, wav))) {
            Ok((child, st, wav)) => {
                self.stt_cmd = Some(st);
                self.vstate = VState::Listening { child, path: wav, since: std::time::Instant::now() };
            }
            Err(e) => self.push(false, "error", format!("Voice input is not available: {e}"), None),
        }
        self.draw();
    }

    /// Stop recording and turn the audio into text on this computer (off the UI thread). The text goes into the draft.
    fn stop_listening(&mut self) {
        let VState::Listening { child, path, .. } = std::mem::replace(&mut self.vstate, VState::Working) else {
            return;
        };
        let (Some(st), Some(tx)) = (self.stt_cmd.clone(), self.voice_tx.clone()) else {
            voice::cancel_recording(child, &path);
            self.vstate = VState::Idle;
            return;
        };
        self.vjob += 1;
        let job = self.vjob;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.vcancel = cancel.clone();
        std::thread::spawn(move || {
            voice::stop_recording(child);
            let r = voice::transcribe(&st, &path, voice::STT_TIMEOUT, &cancel);
            let _ = tx.send(VEv::Text(job, r));
        });
        self.draw();
    }

    /// Cancel: the recorder is killed and the audio file deleted; nothing is transcribed or added.
    fn cancel_listening(&mut self) {
        if let VState::Listening { child, path, .. } = std::mem::replace(&mut self.vstate, VState::Idle) {
            voice::cancel_recording(child, &path);
            self.toast = Some("Recording discarded");
        }
        self.draw();
    }

    /// Cancel while the text is being made: the engine is killed and whatever it returns is dropped.
    fn cancel_working(&mut self) {
        if matches!(self.vstate, VState::Working) {
            self.vcancel.store(true, std::sync::atomic::Ordering::SeqCst);
            self.vstate = VState::Idle;
            self.toast = Some("Cancelled. Your draft is unchanged");
        }
        self.draw();
    }

    fn on_voice(&mut self, ev: VEv) {
        let VEv::Text(job, _) = &ev;
        if !voice::accept_transcript(*job, self.vjob, matches!(self.vstate, VState::Working), self.settings.mic_blocked) {
            return; // cancelled or stale: drop it
        }
        self.vstate = VState::Idle;
        match ev {
            VEv::Text(_, Ok(t)) => {
                let cur = self.input.text();
                if !cur.is_empty() && !cur.ends_with(' ') {
                    self.input.insert(" ");
                }
                self.input.insert(&t);
                self.vnote = true;
            }
            VEv::Text(_, Err(e)) => self.push(false, "error", e, None),
        }
        self.draw();
    }

    fn stop_speaking(&mut self) {
        if let Some(mut c) = self.speaking.take() {
            voice::kill_group(&mut c);
        }
    }

    fn speak_reply(&mut self, text: &str) {
        self.stop_speaking();
        let t = voice::clean_for_speech(text);
        if t.is_empty() {
            return;
        }
        let wpm = theme::SPEECH_RATES[self.settings.speech_rate.min(theme::SPEECH_RATES.len() - 1)].1;
        let vname = theme::VOICES[self.settings.voice.min(theme::VOICES.len() - 1)].1;
        match voice::tts(std::env::var("PAWLINE_TTS_CMD").ok().as_deref(), &voice::has_in_path, wpm, vname).and_then(|c| voice::speak(&c, &t)) {
            Ok(ch) => self.speaking = Some(ch),
            Err(e) => self.push(false, "error", format!("Spoken replies are on but: {e}"), None),
        }
    }

    /// Once a second: update the timer, stop a recording at the time limit, notice that speech finished.
    fn voice_tick(&mut self) {
        let mut redraw = false;
        if let VState::Listening { since, .. } = &self.vstate {
            redraw = true;
            if since.elapsed() >= voice::MAX_RECORD {
                self.stop_listening();
            }
        }
        if let Some(c) = self.speaking.as_mut() {
            if matches!(c.try_wait(), Ok(Some(_)) | Err(_)) {
                self.speaking = None;
            }
            redraw = true;
        }
        if redraw {
            self.draw();
        }
    }

    /// The screen-share pill, on the left of the prompt box, mirroring the microphone on the
    /// right. A screen icon: pressing it takes whatever is typed as the question and starts the
    /// screen share, so the question can never go out without the picture.
    fn draw_share(&mut self, pm: &mut Pixmap, w: f32, h: f32) {
        let (sx, sy) = (PAD + 6.0, self.input_box_top + 9.0);
        self.r_share = (sx, sy, 22.0, 22.0);
        let armed = self.share_held.is_some();
        fill(pm, &rrect(sx, sy, 22.0, 22.0, 11.0), if armed { (46, 125, 80) } else { self.th().accent }.rgba());
        // a small screen: an outline with a stand
        fill(pm, &rrect(sx + 5.0, sy + 6.0, 12.0, 8.0, 1.5), (255, 255, 255, 255));
        fill(pm, &rrect(sx + 7.0, sy + 8.0, 8.0, 4.0, 1.0), if armed { (46, 125, 80) } else { self.th().accent }.rgba());
        fill(pm, &rrect(sx + 9.5, sy + 15.0, 3.0, 2.0, 0.5), (255, 255, 255, 255));
        let _ = (pm, w, h);
    }

    fn draw_voice(&mut self, pm: &mut Pixmap, w: f32, h: f32) {
        self.draw_share(pm, w, h);
        let mx = w - PAD - 26.0;
        let my = self.input_box_top + 9.0;
        self.r_mic = (mx, my, 22.0, 22.0);
        let listening = matches!(self.vstate, VState::Listening { .. });
        fill(pm, &rrect(mx, my, 22.0, 22.0, 11.0), if listening { (200, 50, 60) } else { self.th().accent }.rgba());
        fill(pm, &rrect(mx + 8.0, my + 4.0, 6.0, 9.0, 3.0), (255, 255, 255, 255));
        fill(pm, &rrect(mx + 10.5, my + 14.0, 1.2, 4.0, 0.5), (255, 255, 255, 255));
        fill(pm, &rrect(mx + 7.0, my + 17.5, 8.0, 1.2, 0.5), (255, 255, 255, 255));
        self.r_vstop = (0.0, 0.0, 0.0, 0.0);
        self.r_vcancel = (0.0, 0.0, 0.0, 0.0);
        let bar_y = self.input_box_top - 34.0;
        let bw = w - 2.0 * PAD + 4.0;
        let label = match &self.vstate {
            VState::Listening { since, .. } => Some(voice::listening_label(since.elapsed().as_secs(), std::env::var_os("PAWLINE_REC_CMD").is_some())),
            VState::Working => Some(voice::working_label(std::env::var_os("PAWLINE_STT_CMD").is_some()).to_string()),
            VState::Idle if self.speaking.is_some() => Some("Speaking...".to_string()),
            VState::Idle => None,
        };
        let Some(label) = label else {
            if self.vnote {
                // Safety text: the transcript can be wrong. Own rows, wrapped, never clipped; stays until a key press.
                let msg = "Check this text before Enter: speech-to-text can be wrong.";
                fill(pm, &rrect(PAD - 2.0, bar_y, bw, 28.0, 10.0), (70, 52, 14, 255));
                self.text(pm, msg, PAD + 8.0, bar_y + 19.0, 12.0, (255, 235, 180), (0.0, h));
            }
            return;
        };
        fill(pm, &rrect(PAD - 2.0, bar_y, bw, 28.0, 10.0), (60, 24, 32, 255));
        fill(pm, &rrect(PAD + 6.0, bar_y + 10.0, 8.0, 8.0, 4.0), (240, 70, 80, 255));
        self.text(pm, &label, PAD + 20.0, bar_y + 19.0, 12.0, (255, 255, 255), (0.0, h));
        let (sx, cx) = (w - PAD - 130.0, w - PAD - 64.0);
        if listening {
            fill(pm, &rrect(sx, bar_y + 4.0, 60.0, 20.0, 8.0), (46, 125, 80, 255));
            self.text(pm, "Stop", sx + 15.0, bar_y + 18.0, 12.0, (255, 255, 255), (0.0, h));
            self.r_vstop = (sx, bar_y + 4.0, 60.0, 20.0);
        }
        let working = matches!(self.vstate, VState::Working);
        if listening || working || self.speaking.is_some() {
            fill(pm, &rrect(cx, bar_y + 4.0, 60.0, 20.0, 8.0), (110, 50, 60, 255));
            self.text(pm, if listening || working { "Cancel" } else { "Stop" }, cx + 12.0, bar_y + 18.0, 12.0, (255, 255, 255), (0.0, h));
            self.r_vcancel = (cx, bar_y + 4.0, 60.0, 20.0);
        }
    }

    fn chip_h(&self) -> f32 {
        if self.pill.is_some() || self.skill.is_some() {
            28.0
        } else {
            0.0
        }
    }

    /// "/in" as its own word: (draft before it, search words after it).
    fn in_query(&self) -> Option<(String, String)> {
        let t = self.input.text();
        let (idx, _) = t.rmatch_indices("/in").find(|(i, _)| {
            let before_ok = *i == 0 || t[..*i].ends_with(' ');
            let after = &t[*i + 3..];
            before_ok && (after.is_empty() || after.starts_with(' '))
        })?;
        Some((t[..idx].to_string(), t[idx + 3..].trim_start().to_string()))
    }

    fn pill_active(&self) -> bool {
        self.in_query().is_some() && !self.pill_off && !self.busy && self.confirm.is_none() && self.expanded
    }

    /// Typing "/in" (and words after it) opens and filters the chooser; called after every edit.
    fn pill_refresh(&mut self) {
        match self.in_query() {
            None => {
                self.pill_off = false;
                self.pill_rows.clear();
                self.pill_q = None;
                if self.pill_wait {
                    self.pill_wait = false;
                    if let Some(s) = &self.searcher {
                        s.cancel();
                    }
                }
            }
            Some((_, q)) => {
                if self.pill_active() && self.pill_q.as_deref() != Some(q.as_str()) {
                    self.pill_q = Some(q.clone());
                    self.start_search(q);
                }
            }
        }
    }

    /// Search off the UI thread: a new generation cancels the old walk; the worker waits 120 ms first (debounce)
    /// and sends nothing back if it was superseded. Results come back through the event loop.
    fn start_search(&mut self, q: String) {
        self.pill_rows.clear();
        self.pill_sel = 0;
        match &self.searcher {
            Some(s) => {
                self.pill_wait = true;
                self.pill_gen = s.request(&q);
            }
            None => self.pill_rows = bridge::folder_candidates(&self.root, &q, &|| false),
        }
    }

    fn on_search(&mut self, gen: u64, q: String, rows: Vec<std::path::PathBuf>) {
        if !fsearch::accept_result(self.pill_gen, self.pill_q.as_deref(), gen, &q) {
            return; // stale result
        }
        self.pill_wait = false;
        self.pill_rows = rows;
        self.pill_sel = 0;
        self.draw();
    }

    /// Pick the highlighted folder: the "/in ..." words leave the draft, the rest of the draft stays, a chip appears.
    fn pill_pick(&mut self) {
        if !fsearch::can_pick(self.pill_wait, self.pill_rows.len()) {
            return;
        }
        if let (Some(p), Some((before, _))) = (self.pill_rows.get(self.pill_sel.min(self.pill_rows.len().saturating_sub(1))).cloned(), self.in_query()) {
            self.input.clear();
            self.input.insert(&before);
            self.pill = Some(p);
            self.pill_show = false;
        }
        self.pill_rows.clear();
        self.pill_q = None;
    }

    const PILL_VIS: usize = 8;

    fn pill_window(&self) -> usize {
        let n = self.pill_rows.len();
        let sel = self.pill_sel.min(n.saturating_sub(1));
        sel.saturating_sub(Self::PILL_VIS - 1).min(n.saturating_sub(Self::PILL_VIS))
    }

    fn pill_geom(&self) -> (f32, f32) {
        let rows_h = self.pill_rows.len().clamp(1, Self::PILL_VIS) as f32 * 26.0;
        (self.input_box_top - 6.0 - rows_h - 30.0, rows_h)
    }

    fn draw_pill_rows(&mut self, pm: &mut Pixmap, w: f32, h: f32) {
        if !self.pill_active() {
            return;
        }
        let (top, rows_h) = self.pill_geom();
        fill(pm, &rrect(PAD - 2.0, top, w - 2.0 * PAD + 4.0, rows_h + 26.0, 10.0), (36, 33, 58, 255));
        if self.pill_rows.is_empty() && self.pill_wait {
            self.text(pm, "Searching...", PAD + 10.0, top + 20.0, 13.0, (200, 200, 230), (0.0, h));
        } else if self.pill_rows.is_empty() {
            self.text(pm, "No folder matches. Keep typing, or Esc.", PAD + 10.0, top + 20.0, 13.0, (230, 200, 200), (0.0, h));
        }
        let n = self.pill_rows.len();
        let start = self.pill_window();
        let sel = self.pill_sel.min(n.saturating_sub(1));
        let rows: Vec<std::path::PathBuf> = self.pill_rows.iter().skip(start).take(Self::PILL_VIS).cloned().collect();
        for (k, p) in rows.iter().enumerate() {
            let y = top + 4.0 + k as f32 * 26.0;
            if start + k == sel {
                fill(pm, &rrect(PAD + 2.0, y, w - 2.0 * PAD - 4.0, 24.0, 6.0), self.th().accent.rgba());
            }
            let full = p.to_string_lossy().to_string();
            let shown = if full.chars().count() > 44 { format!("...{}", full.chars().rev().take(41).collect::<Vec<_>>().into_iter().rev().collect::<String>()) } else { full };
            self.text_m(pm, &shown, PAD + 10.0, y + 18.0, 13.0, (255, 255, 255), (0.0, h), shape::Mode::Strict);
        }
        let hint = format!("{} of {}  Up/Down, Enter or click picks, type to search, Esc", if n == 0 { 0 } else { sel + 1 }, n);
        self.text(pm, &hint, PAD + 10.0, top + 4.0 + rows_h + 15.0, 11.0, (190, 185, 215), (0.0, h));
    }

    /// The chip lives inside the composer (top row of the input box): "/in" skill label, last folder name, x to remove.
    /// A click on the name shows or hides the full path above the box. Nothing is sent.
    fn draw_pill(&mut self, pm: &mut Pixmap, h: f32) {
        self.r_pill_x = (0.0, 0.0, 0.0, 0.0);
        self.r_pill_name = (0.0, 0.0, 0.0, 0.0);
        self.r_skill_x = (0.0, 0.0, 0.0, 0.0);
        self.r_skill_name = (0.0, 0.0, 0.0, 0.0);
        let (mut x, y, ph) = (PAD + 4.0, self.input_box_top + 5.0, 22.0);
        if let Some(s) = self.skill.and_then(|i| SKILL_MENU.get(i)) {
            let tw = self.measure(s.0, 13.0, shape::Mode::Strict);
            let pw = tw + 12.0 + 26.0;
            fill(pm, &rrect(x, y, pw, ph, 11.0), (34, 120, 140, 255));
            self.text(pm, s.0, x + 8.0, y + 16.0, 13.0, (255, 255, 255), (0.0, h));
            self.text(pm, "x", x + pw - 18.0, y + 16.0, 13.0, (235, 245, 250), (0.0, h));
            self.r_skill_x = (x + pw - 26.0, y, 26.0, ph);
            self.r_skill_name = (x, y, pw - 26.0, ph);
            x += pw + 6.0;
        }
        let Some(p) = self.pill.clone() else {
            return;
        };
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "/".into());
        let shown = if name.chars().count() > 24 { format!("{}...", name.chars().take(21).collect::<String>()) } else { name };
        let label = "/in";
        let lw = self.measure(label, 12.0, shape::Mode::Strict);
        let tw = self.measure(&shown, 13.0, shape::Mode::Strict);
        let pw = lw + tw + 12.0 + 8.0 + 26.0;
        fill(pm, &rrect(x, y, pw, ph, 11.0), self.th().accent.rgba());
        self.text(pm, label, x + 8.0, y + 16.0, 12.0, (220, 215, 245), (0.0, h));
        self.text_m(pm, &shown, x + 8.0 + lw + 6.0, y + 16.0, 13.0, (255, 255, 255), (0.0, h), shape::Mode::Strict);
        self.text(pm, "x", x + pw - 18.0, y + 16.0, 13.0, (235, 230, 250), (0.0, h));
        self.r_pill_x = (x + pw - 26.0, y, 26.0, ph);
        self.r_pill_name = (x, y, pw - 26.0, ph);
        if self.pill_show {
            let full = p.to_string_lossy().to_string();
            let ty = self.input_box_top - 28.0;
            let wd = self.w as f32 - 2.0 * PAD + 4.0;
            fill(pm, &rrect(PAD - 2.0, ty, wd, 22.0, 8.0), (20, 18, 32, 255));
            let shown = if self.measure(&full, 12.0, shape::Mode::Strict) > wd - 16.0 {
                format!("...{}", full.chars().rev().take(46).collect::<Vec<_>>().into_iter().rev().collect::<String>())
            } else {
                full
            };
            self.text_m(pm, &shown, PAD + 6.0, ty + 16.0, 12.0, (200, 240, 220), (0.0, h), shape::Mode::Strict);
        }
    }

    /// The "zi" chooser is on screen: rows from the last zi reply, nothing typed, nothing else open.
    fn zi_active(&self) -> bool {
        !self.zi_rows.is_empty() && self.input.text().is_empty() && !self.busy && self.confirm.is_none() && self.expanded
    }

    fn zi_pick(&mut self) {
        if let Some(p) = self.zi_rows.get(self.zi_sel.min(self.zi_rows.len().saturating_sub(1))).cloned() {
            self.input.clear();
            match p.split_once('\t') {
                Some((_, cmd)) => self.input.insert(cmd),
                None => self.input.insert(&format!("list {p}")),
            }
        }
        self.zi_rows.clear();
        self.zi_sel = 0;
    }

    /// (top, rows_height, total_height) of the zi chooser: rows plus one hint line.
    fn zi_geom(&self) -> (f32, f32, f32) {
        let rows_h = self.zi_rows.len() as f32 * 26.0;
        let total = rows_h + 22.0 + 8.0;
        (self.input_box_top - 6.0 - total - 8.0, rows_h, total)
    }

    fn draw_zi(&mut self, pm: &mut Pixmap, w: f32, h: f32) {
        if !self.zi_active() {
            return;
        }
        let rh = 26.0;
        let (top, rows_h, total) = self.zi_geom();
        fill(pm, &rrect(PAD - 2.0, top, w - 2.0 * PAD + 4.0, total, 10.0), (36, 33, 58, 255));
        let sel = self.zi_sel.min(self.zi_rows.len() - 1);
        let rows = self.zi_rows.clone();
        for (k, p) in rows.iter().map(|r| r.split('\t').next().unwrap_or("").to_string()).enumerate() {
            let y = top + 4.0 + k as f32 * rh;
            if k == sel {
                fill(pm, &rrect(PAD + 2.0, y, w - 2.0 * PAD - 4.0, rh - 2.0, 6.0), (92, 80, 170, 255));
            }
            let shown = if p.chars().count() > 44 { format!("...{}", p.chars().rev().take(41).collect::<Vec<_>>().into_iter().rev().collect::<String>()) } else { p.clone() };
            self.text_m(pm, &shown, PAD + 10.0, y + 18.0, 13.0, (255, 255, 255), (0.0, h), shape::Mode::Strict);
        }
        self.text(pm, "Up/Down choose, Tab fills, Esc closes, Enter runs", PAD + 10.0, top + 4.0 + rows_h + 15.0, 11.0, (190, 185, 215), (0.0, h));
    }

    fn draw_menu(&mut self, pm: &mut Pixmap, w: f32, h: f32) {
        let rows = self.menu_rows();
        if rows.is_empty() {
            return;
        }
        let rh = 26.0;
        let n = rows.len() as f32;
        let top = self.input_box_top - 6.0 - n * rh - 8.0;
        fill(pm, &rrect(PAD - 2.0, top, w - 2.0 * PAD + 4.0, n * rh + 8.0, 10.0), (36, 33, 58, 255));
        let sel = self.menu_sel.min(rows.len() - 1);
        for (k, i) in rows.iter().enumerate() {
            let y = top + 4.0 + k as f32 * rh;
            if k == sel {
                fill(pm, &rrect(PAD + 2.0, y, w - 2.0 * PAD - 4.0, rh - 2.0, 6.0), (92, 80, 170, 255));
            }
            let (name, desc, _) = SKILL_MENU[*i];
            self.text(pm, name, PAD + 10.0, y + 18.0, 14.0, (255, 255, 255), (0.0, h));
            self.text(pm, desc, PAD + 100.0, y + 18.0, 12.0, (190, 185, 215), (0.0, h));
        }
    }

    fn submit(&mut self) {
        let draft = self.input.text().trim().to_string();
        if self.busy {
            return;
        }
        // a skill whose starter ends in a space still needs words from the user
        if let Some(s) = self.skill.and_then(|i| SKILL_MENU.get(i)) {
            if draft.is_empty() && s.2.ends_with(' ') {
                self.toast = Some("Add the details for this skill first");
                return;
            }
        }
        let t = compose_request(self.skill, &draft);
        if t.is_empty() {
            return;
        }
        self.input.clear();
        self.skill = None;
        self.zi_rows.clear();
        let rep = self.reply.take();
        let quote = rep.as_ref().map(|r| r.1.clone());
        // Local follow-up that really uses the reply: "copy" copies the quoted message. Nothing is sent anywhere.
        if let Some((full, _)) = &rep {
            if matches!(t.to_lowercase().trim_end_matches(['.', '!']), "copy" | "copy this" | "copy that" | "copy it") {
                self.push(true, "user", t.clone(), quote);
                let ok = self.clip_copy(full.clone());
                self.push(false, "message", if ok { "Copied that message.".into() } else { "No clipboard here, nothing copied.".into() }, None);
                self.draw();
                return;
            }
        }
        // Copy the conversation (all of it or the last few messages) to the clipboard. Local only.
        if let Some(count) = copy_conversation_count(&t) {
            let (body, n_shown) = {
                let view: Vec<&Msg> = match count {
                    None => self.msgs.iter().collect(),
                    Some(k) => self.msgs.iter().rev().take(k).collect::<Vec<_>>().into_iter().rev().collect(),
                };
                let body = view
                    .iter()
                    .map(|m| format!("{}: {}", if m.user { "You" } else { "Pawline" }, m.text))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                (body, view.len())
            };
            self.push(true, "user", t.clone(), quote.clone());
            let note = if n_shown == 0 {
                "Nothing to copy yet.".to_string()
            } else if self.clip_copy(body) {
                match count {
                    Some(_) => format!("Copied the last {n_shown} message{} to the clipboard.", if n_shown == 1 { "" } else { "s" }),
                    None => format!("Copied the whole conversation ({n_shown} message{}) to the clipboard.", if n_shown == 1 { "" } else { "s" }),
                }
            } else {
                "No clipboard here, nothing copied.".to_string()
            };
            self.push(false, "message", note, None);
            self.draw();
            return;
        }
        self.push(true, "user", t.clone(), quote.clone());
        if matches!(t.to_lowercase().trim_end_matches(['.', '!']), "reset settings" | "restore default settings" | "restore defaults" | "reset to defaults") {
            theme::reset_look(&mut self.settings);
            theme::set_text_pct(self.settings.text_pct);
            if !self.settings.speak {
                self.stop_speaking();
            }
            self.scroll = 0.0;
            self.plan_scroll = 0.0;
            if let Some(p) = settings_path() {
                let _ = theme::save(&p, &self.settings);
            }
            self.push(false, "message", "Text size, theme, drifting colours and spoken replies are back to their defaults. Offline mode, the microphone block, the saved-conversation switch, reduced motion and the file-changes block were not changed, and no file or conversation was deleted.".into(), None);
            self.draw();
            return;
        }
        self.busy = true;
        let _ = self.tx.send(Req::Text(t, self.pill.clone()));
    }

    fn set_reply(&mut self, text: &str) {
        let full = strip_took(text);
        let one: String = full.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut prev: String = one.chars().take(60).collect();
        if one.chars().count() > 60 {
            prev.push_str("...");
        }
        self.reply = Some((full, prev));
        self.draw();
    }

    fn decide(&mut self, yes: bool) {
        if self.busy || self.confirm.is_none() {
            return;
        }
        if yes && !self.can_approve() {
            return;
        }
        self.confirm = None;
        self.confirm_thumbs.clear();
        self.plan_scroll = 0.0;
        if let Some(act) = self.app_pending.take() {
            // App-level action: runs here, never reaches the engine.
            if !yes {
                let msg = match &act {
                    AppAction::ExportHistory { .. } => "Cancelled. Nothing was written.",
                    AppAction::DeleteHistory(_) | AppAction::DeleteConversation { .. } => "Cancelled. Nothing was deleted.",
                    AppAction::RemoveLlama { .. } => "Cancelled. Nothing was removed.",
                    AppAction::SwitchConversation { .. } => "Cancelled. Nothing was changed.",
                };
                self.push(false, "message", msg.into(), None);
                self.draw();
                return;
            }
            match act {
                AppAction::ExportHistory { target, text, .. } => {
                    match history::write_no_replace(&target, &text) {
                        Ok(true) => {
                            let n = text.lines().filter(|l| l.starts_with("You: ") || l.starts_with("Pawline: ")).count();
                            self.push(false, "message", format!("Exported {n} saved lines to {}. The originals are untouched.", target.display()), None);
                        }
                        Ok(false) => self.push(false, "error", format!("Nothing was written: {} already exists (it appeared after the card was shown). Ask again for a fresh name.", target.display()), None),
                        Err(e) => self.push(false, "error", format!("The export could not be written ({e}). Nothing was changed."), None),
                    }
                    self.draw();
                }
                AppAction::RemoveLlama { dir, size } => {
                    match std::fs::remove_dir_all(&dir) {
                        Ok(()) if !dir.exists() => self.push(
                            false,
                            "message",
                            format!(
                                "Removed {} ({}). The llama-server is gone; your model files, settings and conversations were not touched. The install card can download it again.",
                                dir.display(),
                                pawline_core::models::size_text(size)
                            ),
                            None,
                        ),
                        Ok(()) => self.push(false, "error", format!("I asked to remove {} but it is still there. Nothing else was changed.", dir.display()), None),
                        Err(e) => self.push(false, "error", format!("Could not remove {} ({e}). Nothing else was changed.", dir.display()), None),
                    }
                    self.draw();
                }
                AppAction::DeleteHistory(paths) => {
                    let mut gone = 0usize;
                    let mut failed: Vec<String> = Vec::new();
                    for p in &paths {
                        match std::fs::remove_file(p) {
                            Ok(()) => gone += 1,
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                            Err(e) => failed.push(format!("{}: {e}", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())),
                        }
                    }
                    if failed.is_empty() {
                        self.settings.keep_history = false;
                        self.conv_name = None;
                        if let Some(p) = settings_path() {
                            let _ = theme::save(&p, &self.settings);
                        }
                        self.push(false, "message", format!("Deleted the saved conversation and archived copies ({gone} files). History keeping is now OFF; turn it back on in Settings if you want it. Nothing else was touched."), None);
                    } else {
                        self.push(false, "error", format!("Deleted {gone} files, but these could not be deleted: {}. History keeping stays as it was.", failed.join(", ")), None);
                    }
                    self.draw();
                }
                AppAction::SwitchConversation { target, name } => {
                    // Stash the current conversation first; if the swap itself fails, put it
                    // back so the on-screen conversation and its file never disagree.
                    let (stashed, note) = self.stash_current_conversation();
                    let Some(cur) = history_path() else {
                        self.push(false, "error", "No place for the conversation file was found. Nothing was changed.".into(), None);
                        self.draw();
                        return;
                    };
                    match std::fs::rename(&target, &cur) {
                        Ok(()) => {
                            let lines = history::load(&cur);
                            let dir = cur.parent().map(|d| d.to_path_buf());
                            if let Some(d) = &dir {
                                let _ = history::write_current_name(d, Some(&name));
                            }
                            self.conv_name = Some(name.clone());
                            self.hist_from = 1;
                            self.msgs.clear();
                            self.msgs.push(Msg { user: false, kind: "welcome".into(), md: true, text: "Hi, I am Pawline. Try: make a folder called kitten paws. Ctrl+, opens Settings, Ctrl+C copies my last reply (clicking a reply copies it), Ctrl+R replies to a message.".into(), thumb: None, quote: None });
                            let mut head = format!("Switched to conversation \"{name}\": {} saved lines loaded. None of them can trigger anything by themselves.", lines.len());
                            if let Some(n) = note {
                                head.push(' ');
                                head.push_str(&n);
                            }
                            self.msgs.push(Msg { user: false, kind: "restored".into(), md: false, text: head, thumb: None, quote: None });
                            for l in lines {
                                self.msgs.push(Msg { user: l.user, kind: if l.user { "user".into() } else { "message".into() }, md: false, thumb: None, quote: None, text: l.text });
                            }
                            self.scroll = 0.0;
                        }
                        Err(e) => {
                            if let Some(back) = stashed {
                                let _ = std::fs::rename(&back, &cur);
                            }
                            self.push(false, "error", format!("Could not switch ({e}). The current conversation is back as it was; nothing was changed."), None);
                        }
                    }
                    self.draw();
                }
                AppAction::DeleteConversation { path, label, current, lines } => {
                    match std::fs::remove_file(&path) {
                        Ok(()) => {
                            if current {
                                // Keeping stays ON: without this the next save would rewrite the
                                // lines just deleted. From now on only new lines are saved.
                                self.hist_from = self.msgs.len();
                            }
                            let extra = if current { " The on-screen conversation stays and keeping stays ON, so lines from now on are saved fresh." } else { "" };
                            self.push(false, "message", format!("Deleted {label} ({lines} saved lines).{extra} Nothing else was touched."), None);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            self.push(false, "message", format!("{label} was already gone. Nothing was deleted."), None);
                        }
                        Err(e) => self.push(false, "error", format!("Could not delete {label} ({e}). Nothing was changed."), None),
                    }
                    self.draw();
                }
            }
            return;
        }
        self.busy = true;
        let _ = self.tx.send(if yes { Req::Confirm } else { Req::Cancel });
    }

    fn on_reply(&mut self, r: UiReply, preview: Vec<Vec<u8>>) {
        // The experimental Laya wait posts an interim line so the wait is visible;
        // the real reply replaces that line instead of adding a second one.
        if r.kind == "thinking" {
            if let Some(m) = self.msgs.iter_mut().rev().find(|m| !m.user && m.kind == "thinking") {
                m.text = r.text.clone();
            } else {
                self.push(false, "thinking", r.text.clone(), None);
            }
            self.thinking = true;
            self.draw();
            return;
        }
        self.busy = false;
        let replaced_thinking = if self.thinking {
            self.thinking = false;
            if let Some(pos) = self.msgs.iter().rposition(|m| !m.user && m.kind == "thinking") {
                self.msgs[pos].kind = r.kind.clone();
                self.msgs[pos].text = r.text.clone();
                true
            } else {
                false
            }
        } else {
            false
        };
        if r.kind == "clearchat" {
            self.clear_conversation_view();
        }
        if r.kind == "rmllama" {
            self.ask_remove_llama();
            return;
        }
        if r.kind == "delhist" {
            self.ask_delete_history();
            return;
        }
        if r.kind == "histsearch" {
            self.reply_history_search(r.plan.as_deref().unwrap_or(""));
            return;
        }
        if r.kind == "exphist" {
            self.ask_export_history();
            return;
        }
        if r.kind == "nameconv" {
            let n = r.plan.clone().unwrap_or_default();
            self.name_conversation(&n);
            return;
        }
        if r.kind == "newconv" {
            let n = r.plan.clone().unwrap_or_default();
            self.new_named_conversation(&n);
            return;
        }
        if r.kind == "switchconv" {
            let n = r.plan.clone().unwrap_or_default();
            self.ask_switch_conversation(&n);
            return;
        }
        if r.kind == "listconv" {
            self.reply_list_conversations();
            return;
        }
        if r.kind == "delconv" {
            self.ask_delete_conversation(r.plan.as_deref().unwrap_or(""));
            return;
        }
        if !replaced_thinking {
            self.push(false, &r.kind, r.text.clone(), None);
        } else {
            self.persist_history();
        }
        // The screen-share pill held a question: if the share failed, the question goes back
        // into the box (never sent blind, even when the failure replaced the thinking line);
        // once an answer arrives the hold is done.
        if let Some(q) = self.share_held.clone() {
            // A screen share can fail as an ordinary message ("Execution failed: ... Nothing was
            // captured"), so the text decides too: a question is never silently lost.
            let failed = matches!(r.kind.as_str(), "failed" | "error")
                || r.text.starts_with("Execution failed")
                || r.text.contains("Nothing was captured");
            if failed {
                self.share_held = None;
                if !q.is_empty() && self.input.is_blank() {
                    self.input.insert(&q);
                    self.toast = Some("Screen share failed, your question is still in the box");
                }
            } else if r.kind == "message" {
                self.share_held = None;
            }
        }
        if r.kind == "md" {
            if let Some(m) = self.msgs.last_mut() {
                m.md = true;
            }
        }
        if voice::should_speak(self.settings.speak, &r.kind) {
            let t = r.text.clone();
            self.speak_reply(&t);
        }
        self.zi_rows = if r.kind == "message" { r.plan.as_deref().map(|p| p.lines().map(String::from).collect()).unwrap_or_default() } else { vec![] };
        self.zi_sel = 0;
        if r.kind == "confirm" {
            self.confirm_thumbs = preview.iter().filter_map(|b| thumb::from_bytes(b, THUMB_W, THUMB_H)).collect();
            self.confirm = Some(r.text);
            self.focus = Btn::No; // Cancel is focused by default
            self.plan_scroll = 0.0;
        }
        self.draw();
    }

    /// The screen-share pill: take the question out of the box, hand it to the screen path,
    /// and keep a copy. The picture is captured before the question is asked (the screen route
    /// sends the image part first), so the two can never be separated; if the share fails the
    /// question comes back into the box instead of being sent blind.
    fn start_screen_share(&mut self) {
        if self.busy || self.confirm.is_some() {
            return;
        }
        let q = self.input.text().trim().to_string();
        self.input.clear();
        self.share_held = Some(q.clone());
        let request = if q.is_empty() {
            "what is on my screen".to_string()
        } else {
            format!("on my screen, {q}")
        };
        self.input.insert(&request);
        self.submit();
    }

    /// Enter on a model row: the normal input box becomes the path box, prefilled with
    /// the file in use so a small edit is enough. Nothing is loaded here.
    fn open_model_prompt(&mut self, kind: pawline_core::models::Kind) {
        self.settings_open = false;
        self.model_prompt = Some(kind);
        let current = model_paths().get(kind).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
        self.input.clear();
        if !current.is_empty() {
            self.input.insert(&current);
        }
        self.toast = Some("Type or paste the model file path, Enter saves, Esc cancels");
        self.set_expanded(true);
    }

    /// Enter in the path box: check the file, save the setting, and say what happens next.
    /// A path that is not there is refused with the reason and the setting stays as it was.
    fn commit_model_prompt(&mut self) {
        let Some(kind) = self.model_prompt.take() else { return };
        self.toast = None;
        let raw = self.input.text().trim().to_string();
        self.input.clear();
        let home = pawline_core::platform::home_dir();
        let Some(store) = pawline_core::models::store_path() else {
            self.push(false, "message", "I could not work out where to save that setting on this computer, so nothing changed.".into(), None);
            self.draw();
            return;
        };
        let mut paths = pawline_core::models::load(&store);
        if raw.is_empty() {
            // empty box: back to automatic, the same as saying "off"
            paths.set(kind, None);
            let saved = pawline_core::models::save(&store, &paths);
            let msg = match saved {
                Ok(()) => format!("{} is back to automatic: Pawline looks for it in its own models folder and the usual download spots. Nothing was loaded.", kind.label()),
                Err(e) => format!("Could not save that setting: {e}. Nothing changed."),
            };
            self.push(false, "message", msg, None);
            self.draw();
            return;
        }
        match pawline_core::models::check(kind, &raw, home.as_deref()) {
            Err(msg) => self.push(false, "message", msg, None),
            Ok(p) => {
                paths.set(kind, Some(p.clone()));
                match pawline_core::models::save(&store, &paths) {
                    Err(e) => self.push(false, "message", format!("Could not save that setting: {e}. Nothing changed."), None),
                    Ok(()) => {
                        let size = std::fs::metadata(&p).map(|m| pawline_core::models::size_text(m.len())).unwrap_or_default();
                        let next = match kind {
                            pawline_core::models::Kind::Speech => " Voice input will use it with whisper.cpp.".to_string(),
                            pawline_core::models::Kind::Vision => " Your llama-server still loads the file; Pawline will use it when it runs the model itself.".to_string(),
                            pawline_core::models::Kind::Mmproj => String::new(),
                        };
                        self.push(false, "message", format!("Saved: {} = {} ({}, owner-only in {}).{}", kind.label(), p.display(), size, store.display(), next), None);
                    }
                }
            }
        }
        self.draw();
    }

    fn key(&mut self, e: KeyEvent) {
        // Typing a model file path for the Settings rows: Enter saves, Esc cancels, other keys
        // type into the normal box. Nothing is loaded and nothing is captured.
        if self.model_prompt.is_some() {
            match e.keysym {
                Keysym::Escape => {
                    self.model_prompt = None;
                    self.input.clear();
                    self.toast = Some("Model setting cancelled, nothing changed");
                }
                Keysym::Return | Keysym::KP_Enter => self.commit_model_prompt(),
                Keysym::BackSpace => self.input.backspace(),
                Keysym::Delete => self.input.delete(),
                Keysym::v | Keysym::V | Keysym::Insert if self.ctrl => {
                    if let Some(t) = self.clip_paste() {
                        self.input.insert(&t);
                    }
                }
                _ => {
                    if !self.ctrl {
                        if let Some(t) = e.utf8 {
                            if !t.is_empty() && !t.chars().any(|c| c.is_control()) {
                                self.input.insert(&t);
                            }
                        }
                    }
                }
            }
            self.draw();
            return;
        }
        self.toast = None;
        if !matches!(self.vstate, VState::Working) {
            self.vnote = false;
        }
        if matches!(self.vstate, VState::Working) {
            if e.keysym == Keysym::Escape {
                self.cancel_working();
            }
            return;
        }
        if !self.expanded && !self.bar {
            if matches!(e.keysym, Keysym::Return | Keysym::KP_Enter | Keysym::space) {
                self.set_expanded(true);
            }
            return;
        }
        if matches!(self.vstate, VState::Listening { .. }) {
            match e.keysym {
                Keysym::Escape => self.cancel_listening(),
                // Enter or F2 both stop and transcribe (F2 mirrors the mic button toggle).
                Keysym::Return | Keysym::KP_Enter | Keysym::F2 => self.stop_listening(),
                _ => {}
            }
            return;
        }
        if self.speaking.is_some() && e.keysym == Keysym::Escape {
            self.stop_speaking();
            self.draw();
            return;
        }
        let page = 200.0;
        if self.confirm.is_some() {
            // Typing never approves. Only Left/Right/Tab, Enter on the
            // focused button, `y` while Do it is focused, `n`, Esc.
            match e.keysym {
                Keysym::Left | Keysym::Right | Keysym::Tab => {
                    self.focus = if self.focus == Btn::Yes { Btn::No } else { Btn::Yes };
                }
                Keysym::Down => self.plan_scroll = (self.plan_scroll + lh()).min(self.plan_max),
                Keysym::Up => self.plan_scroll = (self.plan_scroll - lh()).max(0.0),
                Keysym::Page_Down => self.plan_scroll = (self.plan_scroll + page).min(self.plan_max),
                Keysym::Page_Up => self.plan_scroll = (self.plan_scroll - page).max(0.0),
                Keysym::Return | Keysym::KP_Enter => {
                    let yes = self.focus == Btn::Yes;
                    self.decide(yes);
                }
                Keysym::Escape => self.decide(false),
                _ => match e.utf8.as_deref() {
                    Some("y") if self.focus == Btn::Yes => self.decide(true),
                    Some("n") => self.decide(false),
                    _ => {}
                },
            }
            self.draw();
            return;
        }
        if self.settings_open {
            let n = self.settings_rows();
            match e.keysym {
                Keysym::Escape => self.settings_open = false,
                Keysym::comma if self.ctrl => self.settings_open = false,
                Keysym::Up => {
                    self.settings_sel = (self.settings_sel + n - 1) % n;
                    self.settings_ensure_visible();
                }
                Keysym::Down | Keysym::Tab => {
                    self.settings_sel = (self.settings_sel + 1) % n;
                    self.settings_ensure_visible();
                }
                Keysym::Return | Keysym::KP_Enter => self.apply_setting(self.settings_sel),
                _ => {}
            }
            self.draw();
            return;
        }
        match e.keysym {
            // F2 does what the mic button does: start or stop voice input (item 13 keyboard pass).
            Keysym::F2 if self.confirm.is_none() => match self.vstate {
                VState::Idle => self.start_listening(),
                VState::Listening { .. } => self.stop_listening(),
                VState::Working => {}
            },
            Keysym::comma if self.ctrl && self.confirm.is_none() && !self.busy => {
                self.settings_open = true;
                self.settings_scroll = 0.0;
                self.settings_sel = 0;
            }
            Keysym::r | Keysym::R if self.ctrl && !self.busy => {
                if let Some(t) = self.msgs.last().map(|m| m.text.clone()) {
                    self.set_reply(&t);
                }
            }
            Keysym::Escape if self.pill_active() => {
                self.pill_rows.clear();
                self.pill_off = true;
                self.draw();
            }
            Keysym::Return | Keysym::KP_Enter | Keysym::Tab if self.pill_active() => {
                if !fsearch::can_pick(self.pill_wait, self.pill_rows.len()) {
                    return;
                }
                self.pill_pick();
                self.draw();
            }
            Keysym::Up | Keysym::Down if self.pill_active() => {
                let n = self.pill_rows.len().max(1);
                self.pill_sel = if e.keysym == Keysym::Up { (self.pill_sel + n - 1) % n } else { (self.pill_sel + 1) % n };
                self.draw();
            }
            Keysym::BackSpace if (self.pill.is_some() || self.skill.is_some()) && self.input.caret() == 0 && self.input.sel().is_none() && !self.busy => {
                // chips come off from the right: folder first, then the skill
                if self.pill.take().is_none() {
                    self.skill = None;
                }
                self.pill_show = false;
                self.draw();
            }
            Keysym::Escape if self.zi_active() => {
                self.zi_rows.clear();
                self.draw();
            }
            Keysym::Tab if self.zi_active() => {
                self.zi_pick();
                self.draw();
            }
            Keysym::Up | Keysym::Down if self.zi_active() => {
                let n = self.zi_rows.len();
                self.zi_sel = if e.keysym == Keysym::Up { (self.zi_sel + n - 1) % n } else { (self.zi_sel + 1) % n };
                self.draw();
            }
            Keysym::Escape if bridge::weather_pick_cancel() => {
                self.toast = Some("Cancelled. No forecast was fetched");
                self.draw();
            }
            Keysym::Escape if self.reply.is_some() && !self.busy && self.menu_rows().is_empty() => {
                self.reply = None;
                self.draw();
            }
            Keysym::Escape if self.busy => {
                bridge::request_cancel();
            }
            Keysym::Escape if !self.menu_rows().is_empty() => {
                self.input.clear();
                self.menu_sel = 0;
                self.draw();
            }
            Keysym::Escape => self.set_expanded(false),
            Keysym::Tab if !self.menu_rows().is_empty() => {
                self.menu_pick();
                self.draw();
            }
            Keysym::Up | Keysym::Down if !self.menu_rows().is_empty() => {
                let n = self.menu_rows().len();
                self.menu_sel = if e.keysym == Keysym::Up { (self.menu_sel + n - 1) % n } else { (self.menu_sel + 1) % n };
                self.draw();
            }
            Keysym::Return | Keysym::KP_Enter => {
                // a complete "/skills" runs; a partial "/fi" is completed from the highlighted row first
                let complete = SKILL_MENU.iter().any(|m| m.0 == "/skills" && self.input.text().eq_ignore_ascii_case(m.0));
                if !complete && self.menu_pick() {
                } else if !self.expanded && self.input.text().trim().is_empty() {
                    self.set_expanded(true);
                } else {
                    self.submit();
                    if !self.expanded {
                        // asked from the strip: open the card so the answer and any confirm card are seen
                        self.set_expanded(true);
                    }
                }
                self.draw();
            }
            Keysym::BackSpace => {
                self.input.backspace();
                self.draw();
            }
            Keysym::Delete => {
                self.input.delete();
                self.draw();
            }
            Keysym::Left | Keysym::Right | Keysym::Home | Keysym::End => {
                let (sh, word) = (self.shift, self.ctrl);
                match (e.keysym, word) {
                    (Keysym::Left, false) => self.step_visual(true, sh),
                    (Keysym::Right, false) => self.step_visual(false, sh),
                    (Keysym::Left, true) => self.input.word_left(sh),
                    (Keysym::Right, true) => self.input.word_right(sh),
                    (Keysym::Home, _) => self.input.home(sh),
                    _ => self.input.end(sh),
                }
                self.draw();
            }
            Keysym::c | Keysym::C if self.ctrl => {
                // Ctrl+C: selected input text; with nothing typed or selected (or Shift held), the last result.
                let text = if self.shift || self.input.is_blank() {
                    self.last_result_text().unwrap_or_default()
                } else {
                    self.input.copy_text()
                };
                if !text.is_empty() {
                    self.clip_copy(text);
                }
            }
            Keysym::x | Keysym::X if self.ctrl => {
                if !self.input.is_blank() {
                    let t = self.input.cut();
                    self.clip_copy(t);
                    self.draw();
                }
            }
            Keysym::v | Keysym::V | Keysym::Insert if self.ctrl || (self.shift && e.keysym == Keysym::Insert) => {
                if !self.busy || self.thinking {
                    if let Some(t) = self.clip_paste() {
                        // inserted as sanitised text only; never submits anything
                        self.input.insert(&t);
                    }
                }
                self.draw();
            }
            Keysym::a | Keysym::A if self.ctrl => {
                self.input.select_all();
                self.draw();
            }
            Keysym::Up | Keysym::Down if self.input_lines.len() > 1 => {
                let cl = line_of(&self.input_lines, self.input.caret());
                let to = if e.keysym == Keysym::Up { cl.saturating_sub(1) } else { (cl + 1).min(self.input_lines.len() - 1) };
                let col = self.input.caret() - self.input_lines[cl].0;
                let (ls, le) = self.input_lines[to];
                let sh = self.shift;
                self.input.set_caret((ls + col).min(le), sh);
                self.draw();
            }
            Keysym::Page_Up | Keysym::Up => {
                self.scroll = (self.scroll + page).min(self.chat_max);
                self.draw();
            }
            Keysym::Page_Down | Keysym::Down => {
                self.scroll = (self.scroll - page).max(0.0);
                self.draw();
            }
            _ => {
                if (!self.busy || self.thinking) && !self.ctrl {
                    if let Some(t) = e.utf8 {
                        if !t.is_empty() && !t.chars().any(|c| c.is_control()) {
                            self.input.insert(&t);
                            self.draw();
                        }
                    }
                }
            }
        }
    }

    /// Character index in the input for a pointer position (line from y, then x within the line).
    fn idx_at(&mut self, x: f32, y: f32) -> usize {
        let target = x - (PAD + 8.0);
        let chars: Vec<char> = self.input.text().chars().collect();
        let n = self.input_lines.len().max(1);
        let vis = n.min(MAX_IN_LINES);
        let k = (((y - self.input_box_top - 6.0 - self.chip_h()) / lh()).floor().max(0.0) as usize).min(vis - 1);
        let (ls, le) = self.input_lines.get(self.input_top + k).copied().unwrap_or((0, chars.len()));
        let (ls, le) = (ls.min(chars.len()), le.min(chars.len()));
        let text: String = chars[ls..le].iter().collect();
        let laid = self.shaper.layout(&text, px(), shape::Mode::Auto);
        let off = if laid.rtl { (self.input_w - laid.width).max(0.0) } else { 0.0 };
        ls + laid.index_at(target - off).min(le - ls)
    }

    /// Left/Right move the caret the way the text looks, so inside Arabic text Left goes to the next letter.
    fn step_visual(&mut self, left: bool, extend: bool) {
        if !extend && self.input.sel().is_some() {
            return if left { self.input.left(false) } else { self.input.right(false) };
        }
        let chars: Vec<char> = self.input.text().chars().collect();
        let caret = self.input.caret();
        let k = line_of(&self.input_lines, caret).min(self.input_lines.len().saturating_sub(1));
        let (ls, le) = self.input_lines.get(k).copied().unwrap_or((0, chars.len()));
        let (ls, le) = (ls.min(chars.len()), le.min(chars.len()));
        let text: String = chars[ls..le].iter().collect();
        let laid = self.shaper.layout(&text, px(), shape::Mode::Auto);
        match laid.step(caret.clamp(ls, le) - ls, left) {
            Some(i) => self.input.set_caret(ls + i, extend),
            None => {
                // edge of the visual line: continue into the neighbouring line. The left edge of a right-to-left
                // line is its END, so there Left goes forward in the text and Right goes back.
                let back = left != laid.rtl;
                if back { self.input.left(extend) } else { self.input.right(extend) }
            }
        }
    }

    fn right_click(&mut self) {
        if !self.expanded || self.confirm.is_some() || self.busy {
            return;
        }
        let pos = self.ptr_pos;
        if let Some(t) = self.bubbles.iter().find(|(r, _)| inside(*r, pos)).map(|(_, t)| t.clone()) {
            self.set_reply(&t);
        }
    }

    fn click(&mut self) {
        if !self.expanded {
            self.set_expanded(true);
            return;
        }
        if inside(self.r_collapse, self.ptr_pos) {
            self.set_expanded(false);
            return;
        }
        if self.confirm.is_none() && inside(self.r_gear, self.ptr_pos) {
            self.settings_open = !self.settings_open;
            if self.settings_open {
                self.settings_scroll = 0.0;
            }
            self.draw();
            return;
        }
        if self.settings_open && self.confirm.is_none() {
            let (top, rh) = self.settings_geom();
            let (_, bot) = self.settings_viewport();
            let (px, py) = self.ptr_pos;
            if py >= top as f64 && py < bot as f64 {
                let w = self.w as f32;
                for k in 0..self.settings_rows() {
                    let y = top + k as f32 * (rh + 4.0) - self.settings_scroll;
                    if inside((PAD - 2.0, y, w - 2.0 * PAD + 4.0, rh), (px, py)) {
                        self.settings_sel = k;
                        self.apply_setting(k);
                    }
                }
            }
            self.draw();
            return;
        }
        if self.confirm.is_none() {
            let (px, py) = self.ptr_pos;
            let w = self.w as f32;
            if inside(self.r_vstop, self.ptr_pos) && matches!(self.vstate, VState::Listening { .. }) {
                self.stop_listening();
                return;
            }
            if inside(self.r_vcancel, self.ptr_pos) {
                if matches!(self.vstate, VState::Working) {
                    self.cancel_working();
                } else if matches!(self.vstate, VState::Listening { .. }) {
                    self.cancel_listening();
                } else {
                    self.stop_speaking();
                    self.draw();
                }
                return;
            }
            if inside(self.r_share, self.ptr_pos) {
                self.start_screen_share();
                return;
            }
            if inside(self.r_mic, self.ptr_pos) {
                match self.vstate {
                    VState::Idle => self.start_listening(),
                    VState::Listening { .. } => self.stop_listening(),
                    VState::Working => {}
                }
                return;
            }
            if self.skill.is_some() && !self.busy && inside(self.r_skill_x, self.ptr_pos) {
                self.skill = None;
                self.draw();
                return;
            }
            if self.pill.is_some() && inside(self.r_pill_name, self.ptr_pos) {
                self.pill_show = !self.pill_show;
                self.draw();
                return;
            }
            if self.pill.is_some() && !self.busy && inside(self.r_pill_x, self.ptr_pos) {
                self.pill_show = false;
                self.pill = None;
                self.draw();
                return;
            }
            if self.pill_active() {
                let (top, rows_h) = self.pill_geom();
                if inside((PAD - 2.0, top, w - 2.0 * PAD + 4.0, rows_h + 8.0), self.ptr_pos) {
                    self.pill_sel = (self.pill_window() + (((py as f32 - top - 4.0) / 26.0).floor().max(0.0) as usize)).min(self.pill_rows.len().saturating_sub(1));
                    self.pill_pick();
                    self.draw();
                    return;
                }
            }
            if self.zi_active() {
                let rh = 26.0;
                let (top, rows_h, _) = self.zi_geom();
                if inside((PAD - 2.0, top, w - 2.0 * PAD + 4.0, rows_h + 8.0), self.ptr_pos) {
                    self.zi_sel = (((py as f32 - top - 4.0) / rh).floor().max(0.0) as usize).min(self.zi_rows.len() - 1);
                    self.zi_pick();
                    self.draw();
                    return;
                }
            }
            // a click on a "/" menu row fills the input with that skill (same as Tab)
            let rows = self.menu_rows();
            if !rows.is_empty() {
                let (rh, n) = (26.0, rows.len() as f32);
                let top = self.input_box_top - 6.0 - n * rh - 8.0;
                if inside((PAD - 2.0, top, w - 2.0 * PAD + 4.0, n * rh + 8.0), self.ptr_pos) {
                    let k = (((py as f32 - top - 4.0) / rh).floor().max(0.0) as usize).min(rows.len() - 1);
                    self.menu_sel = k;
                    self.menu_pick();
                    self.draw();
                    return;
                }
            }
            if inside((PAD - 2.0, self.input_box_top, w - 2.0 * PAD + 4.0, 40.0 + self.input_extra), self.ptr_pos) {
                let i = self.idx_at(px as f32, py as f32);
                self.input.set_caret(i, self.shift);
                self.dragging = true;
                self.toast = None;
                self.draw();
                return;
            }
            if self.reply.is_some() && inside((PAD - 2.0, self.input_box_top - REPLY_H, w - 2.0 * PAD + 4.0, REPLY_H), self.ptr_pos) {
                self.reply = None;
                self.draw();
                return;
            }
            // click a message bubble to copy its text (without the "Took" line)
            let hit = self.bubbles.iter().find(|(r, _)| inside(*r, (px, py))).map(|(_, t)| t.clone());
            if let Some(t) = hit {
                let t = strip_took(&t);
                self.toast = Some(if self.clip_copy(t) { "Copied" } else { "No clipboard" });
                self.draw();
                return;
            }
        }
        if self.confirm.is_some() {
            if inside(self.r_yes, self.ptr_pos) {
                self.focus = Btn::Yes;
                self.decide(true);
            } else if inside(self.r_no, self.ptr_pos) {
                self.focus = Btn::No;
                self.decide(false);
            }
            self.draw();
        }
    }

    fn wheel(&mut self, dy: f32) {
        if !self.expanded {
            return;
        }
        if self.confirm.is_some() {
            self.plan_scroll = (self.plan_scroll + dy).clamp(0.0, self.plan_max);
        } else if self.settings_open {
            let (top, bot) = self.settings_viewport();
            let content = self.settings_content_h(self.w as f32);
            self.settings_scroll = scroll_clamp(self.settings_scroll + dy, content, bot - top);
        } else {
            self.scroll = (self.scroll - dy).clamp(0.0, self.chat_max);
        }
        self.draw();
    }
}

#[cfg(unix)]
impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}
#[cfg(unix)]
impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        self.output.as_mut().unwrap()
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}
#[cfg(unix)]
impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.exit = true;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface, _: LayerSurfaceConfigure, _: u32) {
        self.draw();
    }
}
#[cfg(unix)]
impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.exit = true;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, _: WindowConfigure, _: u32) {
        self.draw();
    }
}
#[cfg(unix)]
impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        self.seat.as_mut().unwrap()
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Keyboard && self.kb.is_none() {
            self.kb = match self.lh.clone() {
                // with client-side repeat: a held key repeats at the rate the compositor announces
                Some(lh) => self
                    .seat
                    .as_mut()
                    .unwrap()
                    .get_keyboard_with_repeat(qh, &seat, None, lh, Box::new(|app: &mut App, _, e| app.key(e)))
                    .ok(),
                None => self.seat.as_mut().unwrap().get_keyboard(qh, &seat, None).ok(),
            };
            if let (Some(m), None) = (&self.ddm, &self.ddev) {
                self.ddev = Some(m.get_data_device(qh, &seat));
            }
        }
        if cap == Capability::Pointer && self.ptr.is_none() {
            self.ptr = self.seat.as_mut().unwrap().get_pointer(qh, &seat).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        // Devices can be unplugged and re-plugged: drop the dead object so
        // new_capability binds a fresh one.
        if cap == Capability::Keyboard {
            self.kb = None;
        }
        if cap == Capability::Pointer {
            self.ptr = None;
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}
#[cfg(unix)]
impl KeyboardHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, serial: u32, _: &[u32], _: &[Keysym]) {
        self.serial = serial;
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, serial: u32, e: KeyEvent) {
        self.serial = serial;
        self.key(e);
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, serial: u32, e: KeyEvent) {
        // same handling as a press: held keys repeat (0.19 delivered repeats through press_key)
        self.serial = serial;
        self.key(e);
    }
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, m: Modifiers, _: smithay_client_toolkit::seat::keyboard::RawModifiers, _: u32) {
        self.ctrl = m.ctrl;
        self.shift = m.shift;
    }
}
#[cfg(unix)]
impl PointerHandler for App {
    fn pointer_frame(&mut self, conn: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, evs: &[PointerEvent]) {
        for e in evs {
            self.ptr_pos = e.position;
            match e.kind {
                PointerEventKind::Press { button, .. } => self.ptr_press(button, e.position),
                PointerEventKind::Release { .. } => self.ptr_release(),
                PointerEventKind::Motion { .. } => {
                    if self.ptr_motion(e.position, e.position) {
                        let _ = conn.flush();
                    }
                }
                PointerEventKind::Axis { vertical, .. } => {
                    let d = if vertical.discrete != 0 { vertical.discrete as f32 * 40.0 } else { vertical.absolute as f32 };
                    self.wheel(d);
                }
                _ => {}
            }
        }
    }
}

impl App {
    #[cfg(unix)]
    fn can_drag(&self) -> bool {
        self.xb.is_some() || matches!(self.surf, Some(Surf::Layer(_)))
    }
    #[cfg(windows)]
    fn can_drag(&self) -> bool {
        self.xb.is_some()
    }

    /// Move the orb to the current margins (Wayland layer margins, or the X11 window position).
    fn apply_margin(&mut self) {
        #[cfg(unix)]
        if let Some(Surf::Layer(l)) = &self.surf {
            l.set_margin(self.margin.0, self.margin.1, 0, 0);
        }
        if self.xb.is_some() {
            self.x_place();
        }
    }

    /// X11: window position from the margins (top, right) of the whole screen; the open card docks in the corner.
    fn x_place(&self) {
        if let Some(x) = &self.xb {
            let m = if self.expanded { (12, 12) } else { self.margin };
            let (wx, wy, ww, _wh) = x.workarea();
            x.place(wx + ww - self.w as i32 - m.1, wy + m.0, self.w, self.h);
        }
    }

    /// Shared by Wayland and X11. `button`: 272 left, 273 right, 274 middle.
    fn ptr_press(&mut self, button: u32, pos: (f64, f64)) {
        match button {
            274 if !self.expanded => {
                // middle click on the orb: back to the corner
                self.margin = (12, 12);
                self.apply_margin();
                self.draw();
            }
            273 if !self.expanded => self.toggle_bar(),
            273 => self.right_click(),
            _ if !self.expanded && self.can_drag() => {
                self.orb_drag = Some((pos.0, pos.1, false, self.margin));
            }
            _ => self.click(),
        }
    }

    fn ptr_release(&mut self) {
        if self.orb_drag.is_some() {
            let moved = self.orb_drag.take().is_some_and(|d| d.2);
            // in the strip only the orb end opens the card; the rest just takes typing
            if !moved && (!self.bar || self.ptr_pos.0 < 40.0) {
                self.set_expanded(true);
            }
        } else {
            self.dragging = false;
        }
    }

    /// `pos` is relative to the window; `abs` is what the drag maths uses (Wayland: same as pos, because sway keeps
    /// reporting positions relative to the surface's place at the press; X11: root coordinates).
    fn ptr_motion(&mut self, pos: (f64, f64), abs: (f64, f64)) -> bool {
        self.ptr_pos = pos;
        if let Some((px, py, moved, m0)) = self.orb_drag {
            let (dx, dy) = (abs.0 - px, abs.1 - py);
            if moved || dx.abs() + dy.abs() >= 6.0 {
                self.margin = ((m0.0 + dy.round() as i32).max(0), (m0.1 - dx.round() as i32).max(0));
                self.apply_margin();
                self.draw();
                self.orb_drag = Some((px, py, true, m0));
                return true;
            }
        } else if self.dragging {
            let i = self.idx_at(pos.0 as f32, pos.1 as f32);
            self.input.set_caret(i, true);
            self.draw();
        }
        false
    }

    fn x_event(&mut self, ev: XEv) {
        use XEv;
        if std::env::var_os("PAWLINE_DEBUG").is_some() {
            eprintln!("xev {}", match &ev { XEv::Key { .. } => "key (symbol not logged)".to_string(), XEv::Press { button, x, y, .. } => format!("press {button} {x} {y}"), XEv::Release { .. } => "release".into(), #[cfg(windows)] XEv::Text { .. } => "text".into(), XEv::Motion { .. } => "motion".into(), XEv::Expose => "expose".into() });
        }
        match ev {
            XEv::Expose => self.draw(),
            XEv::Key { sym, state } => {
                self.shift = state & 1 != 0;
                self.ctrl = state & 4 != 0;
                let ks = Keysym::new(sym);
                // plain text only: Ctrl/Alt chords and control characters carry no text. (Windows sends typed text as
                // XEv::Text, so a Windows key event never carries text.)
                #[cfg(unix)]
                let utf8 = if self.ctrl || state & 8 != 0 { None } else { ks.key_char().filter(|c| !c.is_control()).map(|c| c.to_string()) };
                #[cfg(windows)]
                let utf8 = None;
                self.key(KeyEvent { time: 0, raw_code: 0, keysym: ks, utf8 });
            }
            XEv::Press { button, x, y, rx, ry, state } => {
                self.shift = state & 1 != 0;
                self.ctrl = state & 4 != 0;
                self.ptr_pos = (x, y);
                if let Some(xb) = &self.xb {
                    xb.focus();
                }
                match button {
                    1 => self.ptr_press(272, (rx, ry)),
                    2 => self.ptr_press(274, (rx, ry)),
                    3 => self.ptr_press(273, (rx, ry)),
                    4 => self.wheel(-40.0),
                    5 => self.wheel(40.0),
                    _ => {}
                }
            }
            #[cfg(windows)]
            XEv::Text { sym, text } => {
                self.key(KeyEvent { time: 0, raw_code: 0, keysym: Keysym(sym), utf8: Some(text) });
            }
            XEv::Release { x, y } => {
                self.ptr_pos = (x, y);
                self.ptr_release();
            }
            XEv::Motion { x, y, rx, ry, state } => {
                self.shift = state & 1 != 0;
                self.ptr_motion((x, y), (rx, ry));
            }
        }
    }
}
fn strip_took(t: &str) -> String {
    match t.rsplit_once("\nTook ") {
        Some((a, b)) if b.ends_with('s') && b.len() < 8 => a.to_string(),
        _ => t.to_string(),
    }
}
const CLIP_MIMES: [&str; 5] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "TEXT", "STRING"];
const CLIP_MAX: u64 = 64 * 1024;

#[cfg(unix)]
impl DataDeviceHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _dev: &wl_data_device::WlDataDevice, _: f64, _: f64, _: &wl_surface::WlSurface) {
        // Tell the source we take text or file paths, copied (never moved).
        if let Some(offer) = self.ddev.as_ref().and_then(|d| d.data().drag_offer()) {
            let mime = offer.with_mime_types(|ms| dropin::PASTE_MIMES.iter().find(|m| ms.iter().any(|x| x == **m)).map(|m| m.to_string()));
            offer.accept_mime_type(offer.serial, mime);
        }
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_device::WlDataDevice) {}
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_device::WlDataDevice, _: f64, _: f64) {}
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_device::WlDataDevice) {}
    fn drop_performed(&mut self, conn: &Connection, _: &QueueHandle<Self>, _dev: &wl_data_device::WlDataDevice) {
        let Some(offer) = self.ddev.as_ref().and_then(|d| d.data().drag_offer()) else { return };
        let Some(mime) = offer.with_mime_types(|ms| dropin::PASTE_MIMES.iter().find(|m| ms.iter().any(|x| x == **m)).map(|m| m.to_string())) else { return };
        let Ok(pipe) = offer.receive(mime.clone()) else { return };
        // Flush before waiting on the pipe: without this the source never learns it may send.
        let _ = conn.flush();
        offer.finish();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = Vec::new();
            let _ = pipe.take(CLIP_MAX).read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
        if let Ok(buf) = rx.recv_timeout(std::time::Duration::from_millis(500)) {
            if let Some(t) = dropin::offered_to_text(&mime, &buf) {
                // inserted as sanitised text only; dropping never submits anything
                self.input.insert(&t);
                self.draw();
            }
        }
    }
}
#[cfg(unix)]
impl DataOfferHandler for App {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, offer: &mut DragOffer, _: wl_data_device_manager::DndAction) {
        offer.set_actions(wl_data_device_manager::DndAction::Copy, wl_data_device_manager::DndAction::Copy);
    }
    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: wl_data_device_manager::DndAction) {}
}
#[cfg(unix)]
impl DataSourceHandler for App {
    fn accept_mime(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource, _: Option<String>) {}
    fn send_request(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource, mime: String, fd: WritePipe) {
        if !CLIP_MIMES.contains(&mime.as_str()) {
            return;
        }
        let text = self.clip_text.clone();
        // write off the UI thread so a slow reader can never freeze the window
        std::thread::spawn(move || {
            use std::io::Write;
            let mut fd = fd;
            let _ = fd.write_all(text.as_bytes());
        });
    }
    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource) {
        self.csrc = None;
    }
    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource) {}
    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource) {}
    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_data_source::WlDataSource, _: wl_data_device_manager::DndAction) {}
}

impl App {
    /// Put text on the system clipboard (CLIPBOARD selection).
    fn clip_copy(&mut self, text: String) -> bool {
        if let Some(x) = &self.xb {
            return x.clip_copy(text);
        }
        #[cfg(unix)]
        {
            self.clip_copy_wl(text)
        }
        #[cfg(windows)]
        {
            false
        }
    }
    #[cfg(unix)]
    fn clip_copy_wl(&mut self, text: String) -> bool {
        let (Some(m), Some(dev)) = (&self.ddm, &self.ddev) else { return false };
        let src = m.create_copy_paste_source(self.qh.as_ref().unwrap(), CLIP_MIMES);
        src.set_selection(dev, self.serial);
        self.csrc = Some(src);
        self.clip_text = text;
        true
    }
    /// Read text from the system clipboard. Never blocks the UI for more than half a second.
    fn clip_paste(&mut self) -> Option<String> {
        if let Some(x) = &self.xb {
            return x.clip_paste();
        }
        #[cfg(unix)]
        {
            self.clip_paste_wl()
        }
        #[cfg(windows)]
        {
            None
        }
    }
    #[cfg(unix)]
    fn clip_paste_wl(&mut self) -> Option<String> {
        if self.csrc.is_some() {
            // we own the selection: a self-read would wait on our own event loop
            return Some(self.clip_text.clone());
        }
        let dev = self.ddev.as_ref()?;
        let offer = dev.data().selection_offer()?;
        let mime = offer.with_mime_types(|ms| dropin::PASTE_MIMES.iter().find(|m| ms.iter().any(|x| x == **m)).map(|m| m.to_string()))?;
        let pipe = offer.receive(mime.clone()).ok()?;
        // The receive request must reach the compositor before the source can write; the event
        // loop only flushes after this callback returns, so flush here or the read always times out.
        if let Some(c) = &self.conn {
            let _ = c.flush();
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = Vec::new();
            let _ = pipe.take(CLIP_MAX).read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
        let buf = rx.recv_timeout(std::time::Duration::from_millis(500)).ok()?;
        dropin::offered_to_text(&mime, &buf)
    }
    /// Text of the latest reply, without the "Took" line.
    fn last_result_text(&self) -> Option<String> {
        let m = self.msgs.iter().rev().find(|m| !m.user)?;
        let t = match m.text.rsplit_once("\nTook ") {
            Some((a, b)) if b.ends_with('s') && b.len() < 8 => a.to_string(),
            _ => m.text.clone(),
        };
        Some(t)
    }
}

#[cfg(unix)]
impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        self.shm.as_mut().unwrap()
    }
}
#[cfg(unix)]
delegate_dispatch2!(App);
#[cfg(unix)]
delegate_registry!(App);
#[cfg(unix)]
impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        self.registry.as_mut().unwrap()
    }
    registry_handlers![OutputState, SeatState];
}

/// The folder Pawline works inside: PAWLINE_ROOT if set, else the home folder.
fn work_root() -> std::path::PathBuf {
    let root = std::env::var_os("PAWLINE_ROOT")
        .map(std::path::PathBuf::from)
        .or_else(pawline_core::platform::home_dir)
        .filter(|p| p.is_absolute() && p.is_dir());
    match root {
        Some(r) => r,
        None => {
            eprintln!("Pawline needs a home folder: HOME (or PAWLINE_ROOT) is not set to an existing absolute folder. Nothing was started.");
            std::process::exit(2);
        }
    }
}

/// Terminal mode (--no-ui). Same engine, same validation, same confirmation
/// rules. Only a typed "yes" at a real terminal approves a plan; piped or
/// closed input never approves anything.
fn run_terminal() {
    use std::io::{BufRead, IsTerminal, Write};
    let tty = std::io::stdin().is_terminal();
    // Honour the persisted offline switch, the same as the GUI at startup: without this the terminal
    // ignored a "yes" to offline mode and let online requests reach a disclosure card.
    if let Some(p) = settings_path() {
        let s = theme::load(&p);
        pawline_core::netgate::set_offline(s.offline);
        pawline_core::filesgate::set_read_only(s.files_blocked);
    }
    let mut st = bridge::new_state(work_root());
    println!("Pawline (terminal mode). Type a command, or 'quit' to leave.");
    if !st.notes.is_empty() {
        let n = st.notes.drain(..).collect::<Vec<_>>().join("\n");
        println!("After an interrupted run I checked the undo journal:\n{n}");
    }
    // A confirm card that was showing when Pawline closed is offered again (fingerprint-checked).
    if let Some(r) = bridge::restore_pending_confirm(&mut st) {
        println!("{}", r.text);
        if r.kind == "confirm" {
            let tty = std::io::stdin().is_terminal();
            let mut lines0 = std::io::stdin().lock().lines();
            if !tty {
                let _ = bridge::cancel(&mut st);
                println!("Not approved: confirmation needs a person typing at a terminal. Nothing was done.");
            } else {
                print!("Type yes to do this, anything else cancels: ");
                let _ = std::io::stdout().flush();
                let ans = lines0.next().and_then(|l| l.ok()).unwrap_or_default();
                let r2 = if ans.trim() == "yes" { let r = bridge::confirm_inner(&mut st); bridge::with_notes(&mut st, r) } else { bridge::cancel(&mut st) };
                println!("{}", r2.text);
            }
        }
    }
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    // A download with no visible progress looks like a hang in a terminal.
    bridge::set_install_progress(Some(Box::new(|text: &str| println!("{text}"))));
    loop {
        print!("> ");
        let _ = std::io::stdout().flush();
        let line = match lines.next() {
            Some(Ok(l)) => l,
            _ => break,
        };
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t == "quit" || t == "exit" {
            break;
        }
        st.pending = None;
        st.pending_request = None;
        pawline_core::pending::clear(&st.root);
        #[cfg(all(feature = "laya", not(windows)))]
        {
            st.laya_setup_pending = false;
        }
        st.llama_setup_pending = false;
        let r = bridge::handle_text(&mut st, t);
        let r = bridge::with_notes(&mut st, r);
        println!("{}", r.text);
        if r.kind == "confirm" {
            if !tty {
                let _ = bridge::cancel(&mut st);
                println!("Not approved: confirmation needs a person typing at a terminal. Nothing was done.");
                continue;
            }
            print!("Type yes to do this, anything else cancels: ");
            let _ = std::io::stdout().flush();
            let ans = match lines.next() {
                Some(Ok(l)) => l,
                _ => String::new(),
            };
            let r2 = if ans.trim() == "yes" {
                let r = bridge::confirm_inner(&mut st);
                bridge::with_notes(&mut st, r)
            } else {
                bridge::cancel(&mut st)
            };
            println!("{}", r2.text);
        }
    }
}

fn worker(rx: mpsc::Receiver<Req>, back: channel::Sender<(UiReply, Vec<Vec<u8>>)>) {
    let root = work_root();
    let mut st = bridge::new_state(root);
    // llama-server install progress (download, unpack, start check) gets a visible line.
    {
        let install_tx = back.clone();
        bridge::set_install_progress(Some(Box::new(move |text: &str| {
            let _ = install_tx.send((bridge::reply("thinking", text.to_string()), Vec::new()));
        })));
    }
    // Experimental Laya: the wait for the local model gets a visible line; the reply replaces it.
    #[cfg(all(feature = "laya", not(windows)))]
    {
        let thinking_tx = back.clone();
        bridge::set_laya_thinking_notifier(Some(Box::new(move |text: &str| {
            let _ = thinking_tx.send((bridge::reply("thinking", text.to_string()), Vec::new()));
        })));
    }
    // Recovery notes from the previous run are shown first.
    if !st.notes.is_empty() {
        let n = st.notes.drain(..).collect::<Vec<_>>().join("\n");
        let _ = back.send((bridge::reply("error", format!("After an interrupted run I checked the undo journal:\n{n}")), Vec::new()));
    }
    // A confirm card that was showing when Pawline closed is offered again (fingerprint-checked).
    if let Some(r) = bridge::restore_pending_confirm(&mut st) {
        let _ = back.send((r, Vec::new()));
    }
    while let Ok(req) = rx.recv() {
        let r = match req {
            Req::Text(t, dir) => {
                st.pending = None;
                st.pending_request = None;
                pawline_core::pending::clear(&st.root);
        #[cfg(all(feature = "laya", not(windows)))]
        {
            st.laya_setup_pending = false;
        }
                st.llama_setup_pending = false;
                let r = bridge::handle_text_in(&mut st, &t, dir.as_deref());
                bridge::with_notes(&mut st, r)
            }
            Req::Confirm => {
                st.confirm_preview.clear();
                let r = bridge::confirm_inner(&mut st);
                bridge::with_notes(&mut st, r)
            }
            Req::Cancel => {
                st.confirm_preview.clear();
                bridge::cancel(&mut st)
            }
        };
        bridge::ONLINE_CHAT_UI.store(st.online_chat, std::sync::atomic::Ordering::Relaxed);
        // Pictures only travel with the confirm card they belong to.
        let pv = if r.kind == "confirm" { std::mem::take(&mut st.confirm_preview) } else { st.confirm_preview.clear(); Vec::new() };
        if back.send((r, pv)).is_err() {
            break;
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("pawline [--no-ui] [--panel-only]\n  (no flag)  floating orb and chat (Wayland, or X11 when there is no Wayland display; PAWLINE_BACKEND=x11 forces X11)\n  --no-ui    terminal mode, same commands and confirmations\n  --panel-only  no orb: Pawline stays hidden until a panel widget opens it\n  --ctl toggle|show|hide|status  talk to a running Pawline (toggle/show start it if it is not running)\n  --waybar | --polybar | --genmon  print the panel widget text (see integrations/)\nPAWLINE_NO_LAYER=1 uses a normal window. PAWLINE_ROOT sets the working folder (default: home).");
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--ctl") {
        let word = args.get(i + 1).map(|s| s.as_str()).unwrap_or("");
        if !matches!(word, "toggle" | "show" | "hide" | "status") {
            eprintln!("usage: pawline --ctl toggle|show|hide|status");
            std::process::exit(2);
        }
        match ctl::ask(word) {
            Ok(r) => println!("{r}"),
            Err(_) if matches!(word, "toggle" | "show") => {
                // not running yet: a panel click starts Pawline with its card open, in panel-only mode
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new(exe)
                        .args(["--panel-only", "--open"])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn();
                }
            }
            Err(_) => println!("off"),
        }
        return;
    }
    if let Some(fmt) = args.iter().find(|a| matches!(a.as_str(), "--waybar" | "--polybar" | "--genmon")) {
        let st = ctl::ask("status").unwrap_or_else(|_| "off".into());
        println!(
            "{}",
            match fmt.as_str() {
                "--waybar" => ctl::waybar(&st),
                "--polybar" => ctl::polybar(&st),
                _ => ctl::genmon(&st),
            }
        );
        return;
    }
    if args.iter().any(|a| a == "--no-ui") {
        run_terminal();
        return;
    }
    #[cfg(unix)]
    let x_mode = std::env::var("PAWLINE_BACKEND").is_ok_and(|v| v == "x11") || std::env::var_os("WAYLAND_DISPLAY").is_none();
    #[cfg(windows)]
    let x_mode = true; // the Windows window backend plays the role of the X11 one (see winb.rs)
    #[cfg(unix)]
    let no_display = x_mode && std::env::var_os("DISPLAY").is_none();
    #[cfg(windows)]
    let no_display = false;
    if no_display {
        eprintln!("No Wayland or X11 display found, so the window can't open. Starting terminal mode (same commands, same confirmations). Use --no-ui to choose this directly.");
        run_terminal();
        return;
    }
    if ctl::running() {
        eprintln!("Pawline is already running. Use: pawline --ctl show");
        return;
    }
    let panel_only = args.iter().any(|a| a == "--panel-only");
    let state: ctl::Shared = std::sync::Arc::new(std::sync::Mutex::new("idle"));
    #[cfg(unix)]
    struct Wl {
        conn: Connection,
        queue: smithay_client_toolkit::reexports::client::EventQueue<App>,
        globals: smithay_client_toolkit::reexports::client::globals::GlobalList,
        shm: Shm,
        pool: SlotPool,
        surf: Surf,
        layer_mode: bool,
    }
    #[cfg(unix)]
    let wl: Option<Wl> = if x_mode {
        None
    } else {
        let conn = Connection::connect_to_env().expect("no Wayland compositor found (WAYLAND_DISPLAY)");
        let (globals, queue) = registry_queue_init(&conn).unwrap();
        let qh = queue.handle();
        let compositor = CompositorState::bind(&globals, &qh).expect("wl_compositor missing");
        let shm = Shm::bind(&globals, &qh).expect("wl_shm missing");
        let force_window = std::env::var("PAWLINE_NO_LAYER").is_ok();
        let layer_shell = if force_window { None } else { LayerShell::bind(&globals, &qh).ok() };
        let surface = compositor.create_surface(&qh);
        let (surf, layer_mode) = match layer_shell {
            Some(ls) => {
                let l = ls.create_layer_surface(&qh, surface, Layer::Top, Some("pawline"), None);
                l.set_anchor(Anchor::TOP | Anchor::RIGHT);
                l.set_margin(12, 12, 0, 0);
                l.set_size(COMPACT, COMPACT);
                l.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
                l.commit();
                (Surf::Layer(l), true)
            }
            None => {
                let xdg = XdgShell::bind(&globals, &qh).expect("neither wlr-layer-shell nor xdg-shell is available");
                let win = xdg.create_window(surface, WindowDecorations::RequestServer, &qh);
                win.set_title("Pawline");
                win.set_app_id("pawline");
                win.set_min_size(Some((COMPACT, COMPACT)));
                win.set_max_size(Some((COMPACT, COMPACT)));
                win.commit();
                (Surf::Win(win), false)
            }
        };
        let pool = SlotPool::new((W * H * 4) as usize, &shm).unwrap();
        Some(Wl { conn, queue, globals, shm, pool, surf, layer_mode })
    };
    let (x_tx, x_rx) = channel::channel::<XEv>();
    let xb = if x_mode {
        match Xb::open(COMPACT as u16, COMPACT as u16, x_tx) {
            Ok(x) => Some(x),
            Err(e) => {
                eprintln!("Could not open the X11 display ({e}). Starting terminal mode (same commands, same confirmations).");
                run_terminal();
                return;
            }
        }
    } else {
        None
    };

    let (req_tx, req_rx) = mpsc::channel::<Req>();
    let (back_tx, back_rx) = channel::channel::<(UiReply, Vec<Vec<u8>>)>();
    let (voice_tx, voice_rx) = channel::channel::<VEv>();
    let (search_tx, search_rx) = channel::channel::<(u64, String, Vec<std::path::PathBuf>)>();
    std::thread::spawn(move || worker(req_rx, back_tx));

    #[cfg(unix)]
    let (conn_opt, queue_opt, mut wl_rest) = match wl {
        Some(w) => (Some(w.conn), Some(w.queue), Some((w.globals, w.shm, w.pool, w.surf, w.layer_mode))),
        None => (None, None, None),
    };
    #[cfg(unix)]
    let layer_mode = wl_rest.as_ref().is_some_and(|r| r.4);
    #[cfg(windows)]
    let layer_mode = false;
    #[cfg(unix)]
    let qh0 = queue_opt.as_ref().map(|q| q.handle());
    let mut app = App {
        #[cfg(unix)]
        registry: wl_rest.as_ref().map(|r| RegistryState::new(&r.0)),
        #[cfg(unix)]
        seat: wl_rest.as_ref().zip(qh0.as_ref()).map(|(r, q)| SeatState::new(&r.0, q)),
        #[cfg(unix)]
        output: wl_rest.as_ref().zip(qh0.as_ref()).map(|(r, q)| OutputState::new(&r.0, q)),
        #[cfg(unix)]
        shm: None,
        #[cfg(unix)]
        pool: None,
        #[cfg(unix)]
        surf: None,
        #[cfg(unix)]
        qh: qh0.clone(),
        xb,
        #[cfg(unix)]
        conn: conn_opt.clone(),
        #[cfg(unix)]
        ddm: wl_rest.as_ref().zip(qh0.as_ref()).and_then(|(r, q)| DataDeviceManagerState::bind(&r.0, q).ok()),
        #[cfg(unix)]
        ddev: None,
        #[cfg(unix)]
        csrc: None,
        #[cfg(unix)]
        clip_text: String::new(),
        #[cfg(unix)]
        serial: 0,
        #[cfg(unix)]
        kb: None,
        #[cfg(unix)]
        lh: None,
        #[cfg(unix)]
        ptr: None,
        w: COMPACT,
        h: COMPACT,
        expanded: false,
        input: edit::Edit::default(),
        ctrl: false,
        shift: false,
        input_top: 0,
        input_extra: 0.0,
        input_box_top: 0.0,
        input_lines: vec![(0, 0)],
        dragging: false,
        bar: false,
        orb_drag: None,
        margin: (12, 12),
        bubbles: Vec::new(),
        toast: None,
        reply: None,
        msgs: {
            let mut v = vec![Msg { user: false, kind: "welcome".into(), md: true, text: "Hi, I am Pawline. Try: make a folder called kitten paws. Ctrl+, opens Settings, Ctrl+C copies my last reply (clicking a reply copies it), Ctrl+R replies to a message.".into(), thumb: None, quote: None }];
            let keep = settings_path().map(|p| theme::load(&p).keep_history).unwrap_or(false);
            if keep {
                let old = history_path().map(|p| history::load(&p)).unwrap_or_default();
                if !old.is_empty() {
                    v.push(Msg { user: false, kind: "restored".into(), md: false, thumb: None, quote: None, text: format!("Restored {} earlier messages from the file you chose to keep on this computer. Pending tasks and confirm cards are not restored.", old.len()) });
                    for l in old {
                        v.push(Msg { user: l.user, kind: if l.user { "user".into() } else { "message".into() }, md: false, thumb: None, quote: None, text: l.text });
                    }
                }
            }
            v
        },
        confirm: None,
        app_pending: None,
        confirm_thumbs: Vec::new(),
        mic_told: false,
        history_warned: false,
        hist_from: 0,
        conv_name: history_path().and_then(|p| p.parent().map(|d| d.to_path_buf())).and_then(|d| history::read_current_name(&d)),
        focus: Btn::No,
        scroll: 0.0,
        plan_scroll: 0.0,
        busy: false,
        thinking: false,
        menu_sel: 0,
        zi_rows: vec![],
        zi_sel: 0,
        shaper: shape::Shaper::new(),
        pill: None,
        root: work_root(),
        pill_off: false,
        pill_rows: vec![],
        pill_sel: 0,
        pill_q: None,
        skill: None,
        r_skill_x: (0.0, 0.0, 0.0, 0.0),
        r_skill_name: (0.0, 0.0, 0.0, 0.0),
        pill_gen: 0,
        stt_cmd: None,
        vjob: 0,
        vcancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        vnote: false,
        vstate: VState::Idle,
        speaking: None,
        r_share: (0.0, 0.0, 0.0, 0.0),
        r_mic: (0.0, 0.0, 0.0, 0.0),
        r_vstop: (0.0, 0.0, 0.0, 0.0),
        r_vcancel: (0.0, 0.0, 0.0, 0.0),
        pill_wait: false,
        pill_show: false,
        r_pill_name: (0.0, 0.0, 0.0, 0.0),
        r_pill_x: (0.0, 0.0, 0.0, 0.0),
        settings: {
            let s = settings_path().map(|p| theme::load(&p)).unwrap_or_default();
            theme::set_text_pct(s.text_pct);
            pawline_core::netgate::set_offline(s.offline);
            pawline_core::filesgate::set_read_only(s.files_blocked);
            bridge::set_assist_enabled(s.assist);
            s
        },
        settings_open: false,
        settings_sel: 0,
        settings_scroll: 0.0,
        model_prompt: None,
        share_held: None,
        t0: std::time::Instant::now(),
        bg_ms: std::cell::Cell::new(0.0),
        bg_cache: None,
        r_gear: (0.0, 0.0, 0.0, 0.0),
        input_w: 300.0,
        tx: req_tx,
        voice_tx: Some(voice_tx),
        searcher: {
            let root = work_root();
            let tx = search_tx.clone();
            let finder: fsearch::Finder = std::sync::Arc::new(move |q, cancel| bridge::folder_candidates(&root, q, cancel));
            let deliver: fsearch::Deliver = std::sync::Arc::new(move |g, q, rows| {
                let _ = tx.send((g, q, rows));
            });
            Some(fsearch::Searcher::new(finder, deliver, std::time::Duration::from_millis(120)))
        },
        exit: false,
        panel_only,
        hidden: panel_only,
        state: state.clone(),
        layer_mode,
        r_yes: (0.0, 0.0, 0.0, 0.0),
        r_no: (0.0, 0.0, 0.0, 0.0),
        r_collapse: (0.0, 0.0, 0.0, 0.0),
        ptr_pos: (0.0, 0.0),
        plan_max: 0.0,
        chat_max: 0.0,
    };
    #[cfg(unix)]
    if let Some(r) = wl_rest.take() {
        app.shm = Some(r.1);
        app.pool = Some(r.2);
        app.surf = Some(r.3);
    }
    let (ctl_tx, ctl_rx) = channel::channel::<ctl::Ctl>();
    if !ctl::serve(ctl_tx, state.clone()) {
        eprintln!("(panel control socket not available; panel widgets will show Pawline as off)");
    }
    if args.iter().any(|a| a == "--open") {
        app.expanded = true;
        app.hidden = false;
        app.w = W;
        app.h = H;
        #[cfg(unix)]
        if let Some(Surf::Layer(l)) = &app.surf {
            l.set_size(W, H);
        }
    }
    if std::env::var("PAWLINE_START_EXPANDED").is_ok() {
        app.expanded = true;
        app.w = W;
        app.h = H;
        #[cfg(unix)]
        if let Some(Surf::Layer(l)) = &app.surf {
            l.set_size(W, H);
        }
    }

    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new().unwrap();
    let handle = event_loop.handle();
    #[cfg(unix)]
    {
        app.lh = Some(handle.clone());
    }
    #[cfg(unix)]
    if let (Some(c), Some(q)) = (conn_opt.clone(), queue_opt) {
        WaylandSource::new(c, q).insert(handle.clone()).unwrap();
    }
    handle
        .insert_source(x_rx, |ev, _, app: &mut App| {
            if let channel::Event::Msg(e) = ev {
                app.x_event(e);
            }
        })
        .unwrap();
    handle
        .insert_source(voice_rx, |ev, _, app: &mut App| {
            if let channel::Event::Msg(e) = ev {
                app.on_voice(e);
            }
        })
        .unwrap();
    handle
        .insert_source(search_rx, |ev, _, app: &mut App| {
            if let channel::Event::Msg((g, q, rows)) = ev {
                app.on_search(g, q, rows);
            }
        })
        .unwrap();
    handle
        .insert_source(back_rx, |ev, _, app: &mut App| {
            if let channel::Event::Msg((r, pv)) = ev {
                app.on_reply(r, pv);
            }
        })
        .unwrap();
    handle
        .insert_source(ctl_rx, |ev, _, app: &mut App| {
            if let channel::Event::Msg(c) = ev {
                app.on_ctl(c);
            }
        })
        .unwrap();
    // the background colours drift slowly: redraw about once a second, only while the card is open and drift is on
    handle
        .insert_source(
            calloop::timer::Timer::from_duration(std::time::Duration::from_millis(1000)),
            |_, _, app: &mut App| {
                if app.drift_on() && app.expanded && !app.hidden && app.confirm.is_none() {
                    app.draw();
                }
                app.voice_tick();
                calloop::timer::TimeoutAction::ToDuration(std::time::Duration::from_millis(1000))
            },
        )
        .unwrap();
    // debug builds only: show a Markdown sample file as a reply (for screenshots)
    #[cfg(debug_assertions)]
    if let Some(f) = std::env::var_os("PAWLINE_DEMO_MD") {
        if let Ok(t) = std::fs::read_to_string(f) {
            app.push(false, "md", t, None);
            if let Some(m) = app.msgs.last_mut() {
                m.md = true;
            }
        }
    }
    if app.xb.is_some() {
        app.draw();
    }
    while !app.exit {
        event_loop.dispatch(None, &mut app).unwrap();
    }
}

#[cfg(test)]
mod wrap_tests {
    use super::*;
    #[test]
    fn history_file_starts_at_switch_on() {
        let m = |user: bool, kind: &str, text: &str| Msg { user, kind: kind.into(), text: text.into(), md: false, thumb: None, quote: None };
        let msgs = vec![
            m(false, "welcome", "hi"),
            m(true, "user", "private while off"),
            m(false, "message", "reply while off"),
            m(true, "user", "after on"),
            m(false, "md", "answer after on"),
            m(false, "error", "boom"),
        ];
        // from 0: welcome and error kinds are never kept, conversation lines are
        assert_eq!(App::hist_lines(&msgs, 0).len(), 4);
        // mid-session ON: nothing from before the switch is written
        assert_eq!(
            App::hist_lines(&msgs, 3),
            vec![history::Line { user: true, text: "after on".into() }, history::Line { user: false, text: "answer after on".into() }]
        );
    }

    #[test]
    fn path_lines_are_laid_out_strictly_and_prose_is_not() {
        assert_eq!(line_mode("1. Move /tmp/ah/Downloads/\u{62a}\u{642}.txt to"), shape::Mode::Strict);
        assert_eq!(line_mode("~/Documents/\u{62a}"), shape::Mode::Strict);
        assert_eq!(line_mode("/home/u/x"), shape::Mode::Strict);
        assert_eq!(line_mode("\u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}"), shape::Mode::Auto);
        assert_eq!(line_mode("open Downloads"), shape::Mode::Auto);
    }

    #[test]
    fn wraps_by_width_and_places_caret() {
        let w = vec![10.0; 25];
        let no = vec![false; 25];
        let l = wrap_ranges(&w, 100.0, &no);
        assert_eq!(l, vec![(0, 10), (10, 20), (20, 25)]);
        assert_eq!(wrap_ranges(&[], 100.0, &[]), vec![(0, 0)]);
        assert_eq!(line_of(&l, 0), 0);
        assert_eq!(line_of(&l, 10), 1); // boundary belongs to the next line
        assert_eq!(line_of(&l, 25), 2); // end of text stays on the last line
        // a glyph wider than the box still advances
        assert_eq!(wrap_ranges(&[500.0, 5.0], 100.0, &[false, false]), vec![(0, 1), (1, 2)]);
    }

    #[test]
    fn click_x_maps_to_nearest_glyph_boundary() {
        let w = vec![10.0; 5];
        assert_eq!(pick_in_line(&w, -5.0), 0);
        assert_eq!(pick_in_line(&w, 4.0), 0);
        assert_eq!(pick_in_line(&w, 6.0), 1);
        assert_eq!(pick_in_line(&w, 24.0), 2);
        assert_eq!(pick_in_line(&w, 500.0), 5);
    }

    #[test]
    fn breaks_after_a_space_when_there_is_one() {
        // "aaa bbbbbbb" at 10 px per char, 80 px wide: break after the space, not inside the word
        let t: Vec<char> = "aaa bbbbbbb".chars().collect();
        let w = vec![10.0; t.len()];
        let sp: Vec<bool> = t.iter().map(|c| *c == ' ').collect();
        assert_eq!(wrap_ranges(&w, 80.0, &sp), vec![(0, 4), (4, 11)]);
        // ranges always cover every char exactly once
        let l = wrap_ranges(&w, 30.0, &sp);
        assert_eq!(l.first().unwrap().0, 0);
        assert_eq!(l.last().unwrap().1, t.len());
        assert!(l.windows(2).all(|p| p[0].1 == p[1].0));
    }
}

#[cfg(test)]
mod saved_tests {
    use super::*;
    #[test]
    fn only_pictures_pawline_files_get_a_preview() {
        let ok = "Done:\nMake a picture\nSaved /home/u/Pictures/Pawline/pawline-1-pollinations.png\nTook 0.6s";
        assert!(saved_picture(ok).is_some());
        assert!(saved_picture("Saved /etc/passwd").is_none());
        assert!(saved_picture("Saved /home/u/Pictures/other/a.png").is_none());
        assert!(saved_picture("Saved Pictures/Pawline/a.png").is_none());
        assert!(saved_picture("no path here").is_none());
    }
}

#[cfg(test)]
mod settings_scroll_tests {
    use super::*;

    #[test]
    fn scroll_clamp_stays_within_the_scrollable_range() {
        assert_eq!(scroll_clamp(-5.0, 100.0, 50.0), 0.0, "never below 0");
        assert_eq!(scroll_clamp(80.0, 100.0, 50.0), 50.0, "never past the end");
        assert_eq!(scroll_clamp(20.0, 100.0, 50.0), 20.0, "inside: unchanged");
        assert_eq!(scroll_clamp(20.0, 40.0, 50.0), 0.0, "content shorter than the viewport: no scroll");
    }

    #[test]
    fn scroll_to_visible_moves_only_as_much_as_needed() {
        assert_eq!(scroll_to_visible(0.0, 10.0, 36.0, 50.0), 0.0, "already visible: unchanged");
        assert_eq!(scroll_to_visible(30.0, 0.0, 26.0, 50.0), 0.0, "above the viewport: scroll up to its top");
        assert_eq!(scroll_to_visible(0.0, 180.0, 206.0, 50.0), 156.0, "below the viewport: scroll down just enough");
        assert_eq!(scroll_to_visible(100.0, 110.0, 136.0, 50.0), 100.0, "visible lower down: unchanged");
        assert_eq!(scroll_to_visible(0.0, 0.0, 60.0, 50.0), 10.0, "taller than the viewport: its bottom decides");
    }
}
