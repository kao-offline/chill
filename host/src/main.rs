//! chill-chromium-host
//!
//! The Chromium core of the Chill browser. Zen (Gecko) spawns one of these per
//! browser window and talks to it over stdin/stdout using JSON lines. Hosts
//! started with the same profile and browser arguments share one WebView2
//! browser process, so extra windows cost little.
//!
//! The host owns a borderless popup window that is *owned* by the Zen window
//! (stays above it, minimizes with it, no taskbar entry). Inside it lives one
//! WebView2 (Chromium) view per Chill tab on the Chromium core; only the active
//! one is visible. The popup is glued to Zen's content area: Zen reports the
//! area relative to its client origin and a WinEvent hook follows the window.
//!
//! Memory: hidden views drop to WebView2's low memory target at once, are
//! suspended after `suspendMinutes` and unloaded after `unloadMinutes` (Zen
//! recreates them from the last URL when the tab is selected again). Views
//! playing audio are never suspended or unloaded.
//!
//! Protocol (stdin, one JSON object per line):
//!   {"cmd":"init","owner":"0x1234","shortcut":{…},"theme":"dark|light|auto",
//!    "background":[r,g,b],"autoplay":true,"suspendMinutes":5,"unloadMinutes":30}
//!   {"cmd":"create","id":"t1","url":"https://…","zoom":1.0}
//!   {"cmd":"navigate","id":"t1","url":"…"}
//!   {"cmd":"show","id":"t1"}   {"cmd":"hide"}
//!   {"cmd":"bounds","x":0,"y":0,"w":800,"h":600}   device px, client-relative
//!   {"cmd":"back"|"forward"|"reload"|"stop"|"close"|"focus"|"devtools","id":"t1"}
//!   {"cmd":"zoom","id":"t1","factor":1.25}
//!   {"cmd":"shortcut","shortcut":{"accel":false,"alt":true,"shift":true,"code":"KeyE"}}
//!   {"cmd":"theme","theme":"dark","background":[28,27,34]}
//!   {"cmd":"exit"}
//!
//! Events (stdout, one JSON object per line):
//!   ready, load, title, history, newtab, page (favicon), key, unloaded, error
//!
//! Command line: --lang <accept-languages>   (e.g. "cs,en-US,en")

#![windows_subsystem = "windows"]

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Write};
use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2AcceleratorKeyPressedEventArgs, ICoreWebView2_3, ICoreWebView2_8,
    COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_PHYSICAL_KEY_STATUS,
};
use webview2_com::{AcceleratorKeyPressedEventHandler, TrySuspendCompletedHandler};
use windows::core::{w, Interface, BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateSolidBrush, DeleteObject, FillRect, InvalidateRect, HBRUSH, HDC,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use wry::{
    MemoryUsageLevel, NewWindowResponse, PageLoadEvent, Rect, ScrollBarStyle, Theme, WebContext,
    WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
};

const WM_CHILL_CMD: u32 = WM_APP + 1;
const WM_CHILL_EOF: u32 = WM_APP + 2;
const WM_CHILL_REPOSITION: u32 = WM_APP + 3;
const WM_CHILL_HISTORY: u32 = WM_APP + 4;
const IDLE_TIMER: usize = 1;

static POPUP: AtomicIsize = AtomicIsize::new(0);
static OWNER: AtomicIsize = AtomicIsize::new(0);
static BACKGROUND: AtomicU32 = AtomicU32::new(0x0022_1b1c); // COLORREF (0x00BBGGRR)
static INBOX: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static SHORTCUT: Mutex<Option<Shortcut>> = Mutex::new(None);

/// Runs in every page's top frame: reports the favicon. Keyboard shortcuts are
/// caught natively (AcceleratorKeyPressed), so pages can't block or fake them.
const PAGE_SHIM: &str = r#"
(() => {
  if (window.top !== window || window.__chill) return;
  window.__chill = true;
  const send = (o) => { try { window.ipc.postMessage(JSON.stringify(o)); } catch (_) {} };
  const favicon = () => {
    const l = document.querySelector('link[rel~="icon"], link[rel="shortcut icon"]');
    const href = l ? l.href : (/^https?:$/.test(location.protocol) ? location.origin + '/favicon.ico' : '');
    if (href) send({ t: 'favicon', href });
  };
  if (document.readyState === 'loading') addEventListener('DOMContentLoaded', favicon); else favicon();
})();
"#;

#[derive(Deserialize, Clone, Debug)]
struct Shortcut {
    #[serde(default)]
    accel: bool,
    #[serde(default)]
    alt: bool,
    #[serde(default)]
    shift: bool,
    code: String,
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "lowercase")]
enum Cmd {
    Init {
        owner: String,
        shortcut: Option<Shortcut>,
        theme: Option<String>,
        background: Option<[u8; 3]>,
        autoplay: Option<bool>,
        #[serde(rename = "suspendMinutes")]
        suspend_minutes: Option<u64>,
        #[serde(rename = "unloadMinutes")]
        unload_minutes: Option<u64>,
    },
    Create {
        id: String,
        url: String,
        zoom: Option<f64>,
    },
    Navigate { id: String, url: String },
    Show { id: String },
    Hide,
    Bounds { x: f64, y: f64, w: f64, h: f64 },
    Back { id: String },
    Forward { id: String },
    Reload { id: String },
    Stop { id: String },
    Close { id: String },
    Focus { id: String },
    Devtools { id: String },
    Zoom { id: String, factor: f64 },
    Shortcut { shortcut: Shortcut },
    Theme {
        theme: String,
        background: Option<[u8; 3]>,
    },
    Exit,
}

fn emit(v: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn hwnd(v: isize) -> HWND {
    HWND(v as *mut _)
}

fn post(msg: u32) {
    let p = POPUP.load(Ordering::SeqCst);
    if p != 0 {
        unsafe {
            let _ = PostMessageW(Some(hwnd(p)), msg, WPARAM(0), LPARAM(0));
        }
    }
}

fn parse_theme(s: &str) -> Theme {
    match s {
        "dark" => Theme::Dark,
        "light" => Theme::Light,
        _ => Theme::Auto,
    }
}

/// Lets wry parent a WebView2 controller to our popup.
struct Parent(isize);
impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = Win32WindowHandle::new(NonZeroIsize::new(self.0).ok_or(HandleError::Unavailable)?);
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(raw)) })
    }
}

struct View {
    wv: WebView,
    url: String,
    hidden_since: Option<Instant>,
    suspended: bool,
}

struct App {
    ctx: WebContext,
    views: HashMap<String, View>,
    active: Option<String>,
    /// Content area in device pixels, relative to the owner's client origin.
    rect: (i32, i32, i32, i32),
    visible: bool,
    theme: Theme,
    autoplay: bool,
    langs: String,
    suspend_after: Option<Duration>,
    unload_after: Option<Duration>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static HISTORY_QUEUE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static URL_UPDATES: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
}

fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Chill").join("ChromiumProfile")
}

fn minutes(m: Option<u64>, default: u64) -> Option<Duration> {
    match m.unwrap_or(default) {
        0 => None,
        n => Some(Duration::from_secs(n * 60)),
    }
}

// ---- keyboard ---------------------------------------------------------------

/// US-layout scan code -> KeyboardEvent.code, matching what Gecko reports, so
/// shortcuts follow physical keys on every layout.
fn scan_to_code(scan: u32, extended: bool) -> Option<String> {
    const ROW1: &str = "QWERTYUIOP";
    const ROW2: &str = "ASDFGHJKL";
    const ROW3: &str = "ZXCVBNM";
    let s = match scan {
        0x10..=0x19 => format!("Key{}", &ROW1[(scan - 0x10) as usize..][..1]),
        0x1E..=0x26 => format!("Key{}", &ROW2[(scan - 0x1E) as usize..][..1]),
        0x2C..=0x32 => format!("Key{}", &ROW3[(scan - 0x2C) as usize..][..1]),
        0x02..=0x0A => format!("Digit{}", scan - 0x01),
        0x0B => "Digit0".into(),
        0x0F => "Tab".into(),
        0x3B..=0x44 => format!("F{}", scan - 0x3A),
        0x57 => "F11".into(),
        0x58 => "F12".into(),
        0x4B if extended => "ArrowLeft".into(),
        0x4D if extended => "ArrowRight".into(),
        _ => return None,
    };
    Some(s)
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { (GetKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

/// Browser-level shortcuts Zen should handle even while Chromium has focus.
fn is_browser_key(code: &str, ctrl: bool, alt: bool, shift: bool) -> bool {
    if let Some(sc) = SHORTCUT.lock().unwrap().as_ref() {
        if sc.code == code && sc.accel == ctrl && sc.alt == alt && sc.shift == shift {
            return true;
        }
    }
    match (ctrl, alt, shift) {
        (true, false, false) => {
            matches!(code, "KeyT" | "KeyW" | "KeyL" | "KeyN" | "Tab")
                || (code.starts_with("Digit") && code != "Digit0")
        }
        (true, false, true) => matches!(code, "KeyT" | "Tab"),
        (false, true, false) => code == "KeyD",
        (false, false, false) => code == "F6",
        _ => false,
    }
}

fn attach_accelerators(view: &WebView, id: String) {
    let controller = view.controller();
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(
        move |_sender, args: Option<ICoreWebView2AcceleratorKeyPressedEventArgs>| {
            let Some(args) = args else { return Ok(()) };
            unsafe {
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                args.KeyEventKind(&mut kind)?;
                if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN {
                    return Ok(());
                }
                let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
                args.PhysicalKeyStatus(&mut status)?;
                let Some(code) = scan_to_code(status.ScanCode, status.IsExtendedKey.as_bool()) else {
                    return Ok(());
                };
                let ctrl = key_down(VK_CONTROL);
                let alt = key_down(VK_MENU);
                let shift = key_down(VK_SHIFT);
                let meta = key_down(VK_LWIN) || key_down(VK_RWIN);
                if !is_browser_key(&code, ctrl, alt, shift) {
                    return Ok(());
                }
                args.SetHandled(true)?;
                // We hold the foreground, so we may hand it back to Zen, which
                // is about to act on the shortcut.
                let _ = SetForegroundWindow(hwnd(OWNER.load(Ordering::SeqCst)));
                emit(json!({"ev":"key","id":id,"code":code,"ctrl":ctrl,"alt":alt,"shift":shift,"meta":meta}));
            }
            Ok(())
        },
    ));
    let mut token = 0i64;
    unsafe {
        let _ = controller.add_AcceleratorKeyPressed(&handler, &mut token);
    }
}

// ---- views ------------------------------------------------------------------

fn playing_audio(view: &WebView) -> bool {
    view.webview()
        .cast::<ICoreWebView2_8>()
        .ok()
        .map(|w| {
            let mut playing = BOOL(0);
            unsafe { w.IsDocumentPlayingAudio(&mut playing).is_ok() && playing.as_bool() }
        })
        .unwrap_or(false)
}

impl App {
    fn popup(&self) -> HWND {
        hwnd(POPUP.load(Ordering::SeqCst))
    }

    fn client_size(&self) -> (u32, u32) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.popup(), &mut r);
        }
        ((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32)
    }

    fn full_bounds(&self) -> Rect {
        let (w, h) = self.client_size();
        Rect { position: PhysicalPosition::new(0, 0).into(), size: PhysicalSize::new(w, h).into() }
    }

    fn background(&self) -> (u8, u8, u8, u8) {
        let c = BACKGROUND.load(Ordering::SeqCst);
        ((c & 0xff) as u8, ((c >> 8) & 0xff) as u8, ((c >> 16) & 0xff) as u8, 255)
    }

    fn create(&mut self, id: String, url: String, zoom: Option<f64>) {
        if let Some(v) = self.views.get_mut(&id) {
            let _ = v.wv.load_url(&url);
            return;
        }
        // Size the view right away when it will be shown, so it paints once.
        let bounds = self.full_bounds();
        let show_now = self.active.as_deref() == Some(id.as_str()) && self.visible;
        let (i1, i2, i3, i4) = (id.clone(), id.clone(), id.clone(), id.clone());
        let parent = Parent(POPUP.load(Ordering::SeqCst));
        let url = if url.is_empty() { "about:blank".to_string() } else { url };
        let (bg, autoplay, theme) = (self.background(), self.autoplay, self.theme);
        let args = format!(
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --accept-lang={}",
            self.langs
        );
        let built = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_url(url.clone())
            .with_bounds(bounds)
            .with_visible(show_now)
            .with_background_color(bg)
            .with_devtools(true)
            .with_hotkeys_zoom(true)
            .with_clipboard(true)
            .with_autoplay(autoplay)
            .with_theme(theme)
            // Thin overlay scrollbars that auto-hide, like Gecko's on Windows 11.
            .with_scroll_bar_style(ScrollBarStyle::FluentOverlay)
            .with_additional_browser_args(args)
            .with_initialization_script(PAGE_SHIM)
            .with_document_title_changed_handler(move |title| {
                emit(json!({"ev":"title","id":i1,"title":title}));
            })
            .with_on_page_load_handler(move |event, url| {
                let state = match event {
                    PageLoadEvent::Started => "start",
                    PageLoadEvent::Finished => "finish",
                };
                emit(json!({"ev":"load","id":i2,"state":state,"url":url}));
                URL_UPDATES.with(|q| q.borrow_mut().push((i2.clone(), url)));
                HISTORY_QUEUE.with(|q| q.borrow_mut().push(i2.clone()));
                post(WM_CHILL_HISTORY);
            })
            .with_new_window_req_handler(move |url, _features| {
                emit(json!({"ev":"newtab","id":i3,"url":url}));
                NewWindowResponse::Deny
            })
            .with_ipc_handler(move |req| {
                if let Ok(data) = serde_json::from_str::<Value>(req.body()) {
                    emit(json!({"ev":"page","id":i4,"data":data}));
                }
            })
            .build_as_child(&parent);
        match built {
            Ok(wv) => {
                attach_accelerators(&wv, id.clone());
                if let Some(z) = zoom.filter(|z| (*z - 1.0).abs() > 0.01) {
                    let _ = wv.zoom(z);
                }
                let hidden_since = if show_now { None } else { Some(Instant::now()) };
                if !show_now {
                    let _ = wv.set_memory_usage_level(MemoryUsageLevel::Low);
                }
                self.views.insert(id.clone(), View { wv, url, hidden_since, suspended: false });
            }
            Err(e) => emit(json!({"ev":"error","id":id,"message":e.to_string()})),
        }
    }

    fn wake(view: &mut View) {
        if view.suspended {
            if let Ok(w3) = view.wv.webview().cast::<ICoreWebView2_3>() {
                unsafe {
                    let _ = w3.Resume();
                }
            }
            view.suspended = false;
        }
        let _ = view.wv.set_memory_usage_level(MemoryUsageLevel::Normal);
        view.hidden_since = None;
    }

    fn park(view: &mut View) {
        if view.hidden_since.is_none() {
            view.hidden_since = Some(Instant::now());
            let _ = view.wv.set_visible(false);
            let _ = view.wv.set_memory_usage_level(MemoryUsageLevel::Low);
        }
    }

    fn show(&mut self, id: String) {
        self.active = Some(id.clone());
        self.visible = true;
        self.reposition();
        let bounds = self.full_bounds();
        for (vid, v) in self.views.iter_mut() {
            if *vid == id {
                Self::wake(v);
                let _ = v.wv.set_bounds(bounds);
                let _ = v.wv.set_visible(true);
            } else {
                Self::park(v);
            }
        }
        unsafe {
            let _ = ShowWindow(self.popup(), SW_SHOWNOACTIVATE);
        }
    }

    fn hide(&mut self) {
        self.visible = false;
        unsafe {
            let _ = ShowWindow(self.popup(), SW_HIDE);
        }
        for v in self.views.values_mut() {
            Self::park(v);
        }
    }

    /// Runs once a minute: suspend, then unload, views hidden for a while.
    fn idle_sweep(&mut self) {
        let now = Instant::now();
        let mut unload = vec![];
        for (id, v) in self.views.iter_mut() {
            let Some(since) = v.hidden_since else { continue };
            let hidden = now - since;
            if playing_audio(&v.wv) {
                continue;
            }
            if self.unload_after.is_some_and(|d| hidden >= d) {
                unload.push(id.clone());
            } else if !v.suspended && self.suspend_after.is_some_and(|d| hidden >= d) {
                if let Ok(w3) = v.wv.webview().cast::<ICoreWebView2_3>() {
                    let handler = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
                    unsafe {
                        let _ = w3.TrySuspend(&handler);
                    }
                    v.suspended = true;
                }
            }
        }
        for id in unload {
            if let Some(v) = self.views.remove(&id) {
                emit(json!({"ev":"unloaded","id":id,"url":v.url}));
            }
        }
    }

    fn fit_active(&self) {
        if let Some(v) = self.active.as_ref().and_then(|id| self.views.get(id)) {
            let _ = v.wv.set_bounds(self.full_bounds());
        }
    }

    fn reposition(&self) {
        let owner = OWNER.load(Ordering::SeqCst);
        if owner == 0 || !self.visible {
            return;
        }
        let (x, y, w, h) = self.rect;
        if w <= 0 || h <= 0 {
            return;
        }
        unsafe {
            if IsIconic(hwnd(owner)).as_bool() {
                return;
            }
            let mut pt = POINT { x: 0, y: 0 };
            let _ = ClientToScreen(hwnd(owner), &mut pt);
            let _ = SetWindowPos(
                self.popup(),
                None,
                pt.x + x,
                pt.y + y,
                w,
                h,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
            );
        }
        self.fit_active();
    }

    fn set_theme(&mut self, theme: &str, background: Option<[u8; 3]>) {
        self.theme = parse_theme(theme);
        if let Some([r, g, b]) = background {
            BACKGROUND.store(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16), Ordering::SeqCst);
        }
        let bg = self.background();
        for v in self.views.values() {
            let _ = v.wv.set_theme(self.theme);
            let _ = v.wv.set_background_color(bg);
        }
        unsafe {
            let _ = InvalidateRect(Some(self.popup()), None, true);
        }
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Init { owner, shortcut, theme, background, autoplay, suspend_minutes, unload_minutes } => {
                *SHORTCUT.lock().unwrap() = shortcut;
                self.autoplay = autoplay.unwrap_or(true);
                self.suspend_after = minutes(suspend_minutes, 5);
                self.unload_after = minutes(unload_minutes, 30);
                self.set_theme(theme.as_deref().unwrap_or("auto"), background);
                init_owner(&owner)
            }
            Cmd::Create { id, url, zoom } => self.create(id, url, zoom),
            Cmd::Navigate { id, url } => {
                if let Some(v) = self.views.get(&id) {
                    let _ = v.wv.load_url(&url);
                } else {
                    self.create(id, url, None);
                }
            }
            Cmd::Show { id } => self.show(id),
            Cmd::Hide => self.hide(),
            Cmd::Bounds { x, y, w, h } => {
                self.rect = (x.round() as i32, y.round() as i32, w.round() as i32, h.round() as i32);
                self.reposition();
            }
            Cmd::Back { id } => self.with(&id, |v| drop(v.go_back())),
            Cmd::Forward { id } => self.with(&id, |v| drop(v.go_forward())),
            Cmd::Reload { id } => self.with(&id, |v| drop(v.reload())),
            Cmd::Stop { id } => self.with(&id, |v| drop(v.evaluate_script("window.stop()"))),
            Cmd::Focus { id } => {
                unsafe {
                    let _ = SetForegroundWindow(self.popup());
                }
                self.with(&id, |v| drop(v.focus()));
            }
            Cmd::Devtools { id } => self.with(&id, |v| v.open_devtools()),
            Cmd::Zoom { id, factor } => self.with(&id, |v| drop(v.zoom(factor))),
            Cmd::Shortcut { shortcut } => *SHORTCUT.lock().unwrap() = Some(shortcut),
            Cmd::Theme { theme, background } => self.set_theme(&theme, background),
            Cmd::Close { id } => {
                self.views.remove(&id);
                if self.active.as_deref() == Some(&id) {
                    self.active = None;
                    self.hide();
                }
            }
            Cmd::Exit => unsafe { PostQuitMessage(0) },
        }
    }

    fn with(&self, id: &str, f: impl FnOnce(&WebView)) {
        if let Some(v) = self.views.get(id) {
            f(&v.wv);
        }
    }

    fn report_history(&self, id: &str) {
        if let Some(v) = self.views.get(id) {
            let back = v.wv.can_go_back().unwrap_or(false);
            let forward = v.wv.can_go_forward().unwrap_or(false);
            emit(json!({"ev":"history","id":id,"back":back,"forward":forward}));
        }
    }
}

fn parse_hwnd(s: &str) -> isize {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        isize::from_str_radix(hex, 16).unwrap_or(0)
    } else {
        s.parse().unwrap_or(0)
    }
}

unsafe extern "system" fn win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    h: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if h.0 as isize != OWNER.load(Ordering::SeqCst) || id_object != OBJID_WINDOW.0 {
        return;
    }
    if event == EVENT_OBJECT_DESTROY {
        post(WM_CHILL_EOF);
    } else {
        post(WM_CHILL_REPOSITION);
    }
}

fn init_owner(owner: &str) {
    let owner = parse_hwnd(owner);
    unsafe {
        if owner == 0 || !IsWindow(Some(hwnd(owner))).as_bool() {
            emit(json!({"ev":"error","message":"invalid owner window"}));
            return;
        }
        OWNER.store(owner, Ordering::SeqCst);
        let popup = hwnd(POPUP.load(Ordering::SeqCst));
        // Make the popup an owned window of Zen: stays above it, hides with it.
        SetWindowLongPtrW(popup, GWLP_HWNDPARENT, owner);
        let mut pid = 0u32;
        let tid = GetWindowThreadProcessId(hwnd(owner), Some(&mut pid));
        for ev in [EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_DESTROY] {
            SetWinEventHook(ev, ev, None, Some(win_event), pid, tid, WINEVENT_OUTOFCONTEXT);
        }
        SetTimer(Some(popup), IDLE_TIMER, 60_000, None);
    }
    let version = wry::webview_version().unwrap_or_default();
    emit(json!({"ev":"ready","version":version}));
}

fn drain_inbox() {
    // WebView2 creation pumps messages while it waits; if we re-enter while the
    // app is busy, leave the queue alone and try again afterwards.
    let ran = APP.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else { return false };
        let Some(app) = guard.as_mut() else { return false };
        loop {
            let next = INBOX.lock().unwrap().pop_front();
            let Some(line) = next else { break };
            match serde_json::from_str::<Cmd>(&line) {
                Ok(cmd) => app.handle(cmd),
                Err(e) => emit(json!({"ev":"error","message":format!("bad command: {e}")})),
            }
        }
        true
    });
    if !ran || !INBOX.lock().unwrap().is_empty() {
        post(WM_CHILL_CMD);
    }
}

fn with_app_mut(f: impl FnOnce(&mut App)) -> bool {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => {
            if let Some(app) = guard.as_mut() {
                f(app);
            }
            true
        }
        Err(_) => false,
    })
}

unsafe extern "system" fn wnd_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CHILL_CMD => {
            drain_inbox();
            LRESULT(0)
        }
        WM_CHILL_EOF => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_CHILL_REPOSITION => {
            with_app_mut(|app| app.reposition());
            LRESULT(0)
        }
        WM_CHILL_HISTORY => {
            let ids: Vec<String> = HISTORY_QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut()));
            let urls: Vec<(String, String)> = URL_UPDATES.with(|q| std::mem::take(&mut *q.borrow_mut()));
            let ok = with_app_mut(|app| {
                for (id, url) in &urls {
                    if let Some(v) = app.views.get_mut(id) {
                        v.url = url.clone();
                    }
                }
                ids.iter().for_each(|id| app.report_history(id));
            });
            if !ok {
                HISTORY_QUEUE.with(|q| q.borrow_mut().extend(ids));
                URL_UPDATES.with(|q| q.borrow_mut().extend(urls));
                post(WM_CHILL_HISTORY);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == IDLE_TIMER => {
            with_app_mut(|app| app.idle_sweep());
            LRESULT(0)
        }
        WM_SIZE => {
            with_app_mut(|app| app.fit_active());
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            // Paint Zen's content background so a view that's still loading
            // never flashes white or black.
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            let brush = CreateSolidBrush(COLORREF(BACKGROUND.load(Ordering::SeqCst)));
            FillRect(HDC(wp.0 as *mut _), &r, brush);
            let _ = DeleteObject(brush.into());
            LRESULT(1)
        }
        WM_CLOSE => LRESULT(0), // only Zen decides when we go away
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

fn arg_value(name: &str) -> Option<String> {
    let mut args = std::env::args();
    while let Some(a) = args.next() {
        if a == name {
            return args.next();
        }
    }
    None
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None).expect("module handle");
        let class = w!("ChillChromiumHost");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let popup = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            PCWSTR::null(),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            800,
            600,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .expect("create popup");
        POPUP.store(popup.0 as isize, Ordering::SeqCst);
    }

    // Accept-Language must match across hosts so they share one browser process.
    let langs = arg_value("--lang")
        .filter(|l| l.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | ',' | ';' | '.' | '=')))
        .unwrap_or_else(|| "en-US,en".into());

    APP.with(|cell| {
        *cell.borrow_mut() = Some(App {
            ctx: WebContext::new(Some(data_dir())),
            views: HashMap::new(),
            active: None,
            rect: (0, 0, 0, 0),
            visible: false,
            theme: Theme::Auto,
            autoplay: true,
            langs,
            suspend_after: Some(Duration::from_secs(300)),
            unload_after: Some(Duration::from_secs(1800)),
        })
    });

    // stdin reader: Zen closing the pipe (or dying) shuts the host down.
    std::thread::spawn(|| {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            INBOX.lock().unwrap().push_back(line);
            post(WM_CHILL_CMD);
        }
        post(WM_CHILL_EOF);
    });

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    // Drop webviews before the context/COM goes away.
    APP.with(|cell| cell.borrow_mut().take());
}
