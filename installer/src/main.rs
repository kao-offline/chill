//! ChillSetup.exe: installs Chill (the dual-engine mod) into Zen Browser.
//!
//! A small Rust backend with an HTML UI (ui/index.html) rendered in WebView2.
//! The UI sends {op: ...} messages over IPC; the backend answers by calling
//! `window.__chill(event)` in the page.
//!
//!   detect                  -> {ev:"detected", zen:{path,version}|null, installed, running}
//!   install {installZen, closeZen}
//!                           -> plan / task / progress events, then finished or error
//!   uninstall               -> same, mode "uninstall"
//!   launch                  -> opens Zen (unelevated) and exits
//!   drag / minimize / close -> window chrome
//!
//! Flags: --uninstall opens in remove mode (used by Windows "Installed apps").

#![windows_subsystem = "windows"]

use std::borrow::Cow;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::WindowBuilderExtWindows;
use tao::window::WindowBuilder;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use winreg::RegKey;
use wry::http::{header::CONTENT_TYPE, Response};
use wry::WebViewBuilder;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const NO_WINDOW: u32 = 0x0800_0000;
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\ChillForZen";

// ---- embedded payload -------------------------------------------------------
const UI_HTML: &str = include_str!("../ui/index.html");
const FONT_LATIN: &[u8] = include_bytes!("../../website/fonts/bricolage-latin.woff2");
const FONT_LATIN_EXT: &[u8] = include_bytes!("../../website/fonts/bricolage-latin-ext.woff2");

struct Payload {
    rel: &'static str,
    bytes: &'static [u8],
}
const PAYLOAD: &[Payload] = &[
    Payload { rel: "chill.cfg", bytes: include_bytes!("../../browser/chill.cfg") },
    Payload { rel: r"defaults\pref\chill-autoconfig.js", bytes: include_bytes!("../../browser/defaults/pref/chill-autoconfig.js") },
    Payload { rel: r"chill\chill-engine.js", bytes: include_bytes!("../../browser/chill/chill-engine.js") },
    Payload { rel: r"chill\chill.css", bytes: include_bytes!("../../browser/chill/chill.css") },
    Payload { rel: r"chill\chill-chromium-host.exe", bytes: include_bytes!("../../host/target/release/chill-chromium-host.exe") },
];

// ---- events -----------------------------------------------------------------
enum UserEvent {
    Ipc(String),
    Emit(Value),
}

#[derive(Clone)]
struct Ui(EventLoopProxy<UserEvent>);
impl Ui {
    fn emit(&self, v: Value) {
        let _ = self.0.send_event(UserEvent::Emit(v));
    }
    fn task(&self, id: &str, state: &str) {
        self.emit(json!({"ev":"task","id":id,"state":state}));
    }
}

#[derive(Deserialize)]
struct Msg {
    op: String,
    #[serde(default, rename = "installZen")]
    install_zen: bool,
    #[serde(default, rename = "closeZen")]
    close_zen: bool,
}

// ---- Zen detection ----------------------------------------------------------
#[derive(Clone)]
struct Zen {
    dir: PathBuf,
    version: String,
}

fn zen_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    // Testing hook: point setup at a specific Zen folder.
    if let Some(d) = std::env::var_os("CHILL_ZEN_DIR") {
        out.push(PathBuf::from(d));
    }
    for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let root = RegKey::predef(hive);
        if let Ok(k) = root.open_subkey(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\zen.exe") {
            if let Ok(p) = k.get_value::<String, _>("") {
                if let Some(d) = Path::new(p.trim_matches('"')).parent() {
                    out.push(d.to_path_buf());
                }
            }
        }
        // Firefox-style: SOFTWARE\Mozilla\Zen\<version>\Main\Install Directory
        for brand in [r"SOFTWARE\Mozilla\Zen", r"SOFTWARE\Mozilla\Zen Browser"] {
            if let Ok(k) = root.open_subkey(brand) {
                for ver in k.enum_keys().flatten() {
                    if let Ok(main) = k.open_subkey(format!(r"{ver}\Main")) {
                        if let Ok(d) = main.get_value::<String, _>("Install Directory") {
                            out.push(PathBuf::from(d));
                        }
                    }
                }
            }
        }
    }
    for var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(var) {
            let base = PathBuf::from(base);
            out.push(base.join("Zen Browser"));
            out.push(base.join("Programs").join("Zen Browser"));
        }
    }
    out
}

fn find_zen() -> Option<Zen> {
    zen_candidates().into_iter().find(|d| d.join("zen.exe").is_file()).map(|dir| {
        let version = std::fs::read_to_string(dir.join("application.ini"))
            .ok()
            .and_then(|ini| ini.lines().find_map(|l| l.strip_prefix("Version=").map(|v| v.trim().to_string())))
            .unwrap_or_else(|| "(unknown version)".into());
        Zen { dir, version }
    })
}

fn process_running(image: &str) -> bool {
    Command::new("tasklist")
        .args(["/FI", &format!("IMAGENAME eq {image}"), "/NH"])
        .creation_flags(NO_WINDOW)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains(&image.to_lowercase()))
        .unwrap_or(false)
}

fn detect(ui: &Ui) {
    let zen = find_zen();
    let installed = zen.as_ref().is_some_and(|z| z.dir.join(r"chill\chill-engine.js").is_file());
    ui.emit(json!({
        "ev": "detected",
        "version": VERSION,
        "zen": zen.map(|z| json!({"path": z.dir.display().to_string(), "version": z.version})),
        "installed": installed,
        "running": process_running("zen.exe"),
    }));
}

// ---- install ----------------------------------------------------------------
fn close_zen() -> Result<(), String> {
    let kill = |force: bool| {
        let mut c = Command::new("taskkill");
        if force {
            c.arg("/F");
        }
        let _ = c.args(["/IM", "zen.exe", "/T"]).creation_flags(NO_WINDOW).status();
    };
    kill(false); // asks Zen to close normally so the session is saved
    for _ in 0..40 {
        if !process_running("zen.exe") {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    kill(true);
    std::thread::sleep(Duration::from_millis(800));
    if process_running("zen.exe") {
        Err("Zen didn't close. Close it yourself and try again.".into())
    } else {
        Ok(())
    }
}

fn download_zen(ui: &Ui) -> Result<PathBuf, String> {
    // Zen's official download links resolve the latest release without a GitHub API request.
    let asset = if cfg!(target_arch = "aarch64") { "zen.installer-arm64.exe" } else { "zen.installer.exe" };
    let url = format!("https://github.com/zen-browser/desktop/releases/latest/download/{asset}");
    let resp = ureq::get(&url).set("User-Agent", "ChillSetup").call().map_err(|e| format!("Zen download failed: {e}"))?;
    let total: u64 = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let path = std::env::temp_dir().join("zen.installer.exe");
    let mut file = std::fs::File::create(&path).map_err(|e| format!("Couldn't save the Zen installer: {e}"))?;
    let mut reader = resp.into_reader();
    let (mut done, mut buf, mut last) = (0u64, vec![0u8; 256 * 1024], 0u64);
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Zen download was interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| format!("Couldn't save the Zen installer: {e}"))?;
        done += n as u64;
        if done - last > 1_500_000 || done == total {
            last = done;
            let mb = |b: u64| b as f64 / 1_048_576.0;
            let text = if total > 0 { format!("{:.0} / {:.0} MB", mb(done), mb(total)) } else { format!("{:.0} MB", mb(done)) };
            let fraction = if total > 0 { Some(done as f64 / total as f64) } else { None };
            ui.emit(json!({"ev":"progress","id":"download","text":text,"fraction":fraction}));
        }
    }
    Ok(path)
}

fn install(ui: &Ui, msg: &Msg) -> Result<(), String> {
    let mut zen = find_zen();
    let running = process_running("zen.exe");
    if zen.is_none() && !msg.install_zen {
        return Err("Zen Browser isn't installed.".into());
    }
    if running && !msg.close_zen && zen.is_some() {
        ui.emit(json!({"ev":"running"}));
        return Ok(());
    }

    let mut plan = vec![];
    if zen.is_none() {
        plan.extend(["download", "zen"]);
    }
    if running {
        plan.push("closezen");
    }
    plan.extend(["files", "register"]);
    ui.emit(json!({"ev":"plan","tasks":plan}));

    if zen.is_none() {
        ui.task("download", "active");
        let installer = download_zen(ui)?;
        ui.task("download", "done");
        ui.task("zen", "active");
        let status = Command::new(&installer).arg("/S").status().map_err(|e| format!("Couldn't start the Zen installer: {e}"))?;
        let _ = std::fs::remove_file(&installer);
        if !status.success() {
            return Err(format!("The Zen installer exited with code {:?}.", status.code()));
        }
        zen = find_zen();
        if zen.is_none() {
            return Err("Zen finished installing but setup can't find it.".into());
        }
        ui.task("zen", "done");
    }
    let zen = zen.unwrap();

    if running {
        ui.task("closezen", "active");
        close_zen()?;
        ui.task("closezen", "done");
    }

    ui.task("files", "active");
    let _ = Command::new("taskkill").args(["/F", "/IM", "chill-chromium-host.exe"]).creation_flags(NO_WINDOW).status();
    for p in PAYLOAD {
        let dest = zen.dir.join(p.rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create {}: {e}", parent.display()))?;
        }
        std::fs::write(&dest, p.bytes).map_err(|e| format!("Couldn't write {}: {e}", dest.display()))?;
    }
    // Make Zen re-read its startup cache so the new chrome code loads.
    let _ = std::fs::write(zen.dir.join(".purgecaches"), b"");
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let setup_copy = zen.dir.join(r"chill\ChillSetup.exe");
    if me != setup_copy {
        std::fs::copy(&me, &setup_copy).map_err(|e| format!("Couldn't copy the uninstaller: {e}"))?;
    }
    ui.task("files", "done");

    ui.task("register", "active");
    let (key, _) = uninstall_hive()
        .create_subkey(UNINSTALL_KEY)
        .map_err(|e| format!("Couldn't register with Windows: {e}"))?;
    let exe = setup_copy.display().to_string();
    let size_kb: u32 = PAYLOAD.iter().map(|p| p.bytes.len() as u32).sum::<u32>() / 1024;
    let set = |k: &str, v: &str| key.set_value(k, &v.to_string()).map_err(|e| e.to_string());
    set("DisplayName", "Chill for Zen")?;
    set("DisplayVersion", VERSION)?;
    set("Publisher", "Chill")?;
    set("DisplayIcon", &format!("{exe},0"))?;
    set("InstallLocation", &zen.dir.join("chill").display().to_string())?;
    set("UninstallString", &format!("\"{exe}\" --uninstall"))?;
    if let Some(site) = option_env!("CHILL_SITE_URL") {
        set("URLInfoAbout", site)?;
    }
    key.set_value("NoModify", &1u32).map_err(|e| e.to_string())?;
    key.set_value("NoRepair", &1u32).map_err(|e| e.to_string())?;
    key.set_value("EstimatedSize", &size_kb).map_err(|e| e.to_string())?;
    ui.task("register", "done");

    ui.emit(json!({"ev":"finished","mode":"install"}));
    Ok(())
}

fn uninstall(ui: &Ui) -> Result<(), String> {
    let zen = find_zen();
    let running = process_running("zen.exe");
    let mut plan = vec![];
    if running {
        plan.push("closezen");
    }
    plan.extend(["unfiles", "unregister"]);
    ui.emit(json!({"ev":"plan","tasks":plan}));
    if running {
        ui.task("closezen", "active");
        close_zen()?;
        ui.task("closezen", "done");
    }
    ui.task("unfiles", "active");
    let _ = Command::new("taskkill").args(["/F", "/IM", "chill-chromium-host.exe"]).creation_flags(NO_WINDOW).status();
    if let Some(z) = &zen {
        for rel in ["chill.cfg", r"defaults\pref\chill-autoconfig.js"] {
            let p = z.dir.join(rel);
            if p.exists() {
                std::fs::remove_file(&p).map_err(|e| format!("Couldn't remove {}: {e}", p.display()))?;
            }
        }
        let dir = z.dir.join("chill");
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| format!("Couldn't remove {}: {e}", dir.display()))?;
        }
        let _ = std::fs::write(z.dir.join(".purgecaches"), b"");
    }
    ui.task("unfiles", "done");
    ui.task("unregister", "active");
    let _ = uninstall_hive().delete_subkey_all(UNINSTALL_KEY);
    ui.task("unregister", "done");
    ui.emit(json!({"ev":"finished","mode":"uninstall"}));
    Ok(())
}

fn launch_zen() -> Result<(), String> {
    let zen = find_zen().ok_or("Setup couldn't find Zen to open it.")?;
    // Let Zen handle first-run onboarding in the user's normal profile.
    Command::new("explorer.exe")
        .arg(zen.dir.join("zen.exe"))
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Couldn't open Zen: {e}"))
}

// ---- elevation --------------------------------------------------------------
/// Installing into Program Files needs admin. Relaunch elevated if we aren't.
/// Returns true when this process should exit.
fn relaunch_if_needed(uninstall: bool) -> bool {
    let me = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return false,
    };
    // The uninstaller lives inside the folder it deletes: run from a temp copy.
    if uninstall && me.parent().is_some_and(|p| p.ends_with("chill")) {
        let tmp = std::env::temp_dir().join("ChillUninstall.exe");
        if std::fs::copy(&me, &tmp).is_ok() {
            return shell_run(&tmp, "--uninstall", "open");
        }
    }
    if is_admin() || std::env::var_os("CHILL_NO_ELEVATE").is_some() {
        return false;
    }
    shell_run(&me, if uninstall { "--uninstall" } else { "" }, "runas")
}

fn is_admin() -> bool {
    unsafe { IsUserAnAdmin() }.as_bool()
}

/// Per-machine registration when elevated, per-user otherwise.
fn uninstall_hive() -> RegKey {
    RegKey::predef(if is_admin() { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER })
}

fn shell_run(exe: &Path, args: &str, verb: &str) -> bool {
    let r = unsafe {
        ShellExecuteW(
            None,
            &HSTRING::from(verb),
            &HSTRING::from(exe.as_os_str()),
            &HSTRING::from(args),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // Exit either way: on success the new process takes over; if the user
    // declined the UAC prompt there is nothing we can install.
    let _ = r;
    true
}

// ---- main -------------------------------------------------------------------
fn main() -> wry::Result<()> {
    let uninstall_mode = std::env::args().any(|a| a == "--uninstall");
    if relaunch_if_needed(uninstall_mode) {
        return Ok(());
    }

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let ui = Ui(event_loop.create_proxy());

    let window = WindowBuilder::new()
        .with_title(if uninstall_mode { "Remove Chill" } else { "Chill Setup" })
        .with_inner_size(LogicalSize::new(720.0, 500.0))
        .with_resizable(false)
        .with_maximizable(false)
        .with_decorations(false)
        .with_undecorated_shadow(true)
        .with_visible(false)
        .build(&event_loop)
        .expect("window");
    if let Some(m) = window.current_monitor() {
        let size = window.outer_size();
        let pos = m.position();
        let ms = m.size();
        window.set_outer_position(tao::dpi::PhysicalPosition::new(
            pos.x + (ms.width as i32 - size.width as i32) / 2,
            pos.y + (ms.height as i32 - size.height as i32) / 2,
        ));
    }

    let ipc_proxy = event_loop.create_proxy();
    let load_proxy = event_loop.create_proxy();
    let start = if uninstall_mode { "http://chill.localhost/index.html?uninstall=1" } else { "http://chill.localhost/index.html" };
    let webview = WebViewBuilder::new()
        .with_background_color((24, 24, 27, 255))
        .with_custom_protocol("chill".into(), |_id, req| {
            let (body, mime): (Cow<'static, [u8]>, &str) = match req.uri().path() {
                "/fonts/bricolage-latin.woff2" => (Cow::Borrowed(FONT_LATIN), "font/woff2"),
                "/fonts/bricolage-latin-ext.woff2" => (Cow::Borrowed(FONT_LATIN_EXT), "font/woff2"),
                _ => (Cow::Borrowed(UI_HTML.as_bytes()), "text/html; charset=utf-8"),
            };
            Response::builder().header(CONTENT_TYPE, mime).body(body).unwrap()
        })
        .with_url(start)
        .with_devtools(cfg!(debug_assertions))
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::Ipc(req.body().clone()));
        })
        .with_on_page_load_handler(move |e, _| {
            if matches!(e, wry::PageLoadEvent::Finished) {
                let _ = load_proxy.send_event(UserEvent::Emit(json!({"ev":"__show"})));
            }
        })
        .build(&window)?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *control_flow = ControlFlow::Exit,
            Event::UserEvent(UserEvent::Emit(v)) => {
                if v["ev"] == "__show" {
                    window.set_visible(true);
                    window.set_focus();
                } else {
                    let _ = webview.evaluate_script(&format!("window.__chill({v})"));
                    if v["ev"] == "finished" && v["mode"] == "install" {
                        match launch_zen() {
                            Ok(()) => *control_flow = ControlFlow::Exit,
                            Err(message) => ui.emit(json!({"ev":"launchError","message":message})),
                        }
                    }
                }
            }
            Event::UserEvent(UserEvent::Ipc(body)) => {
                let Ok(msg) = serde_json::from_str::<Msg>(&body) else { return };
                match msg.op.as_str() {
                    "drag" => {
                        let _ = window.drag_window();
                    }
                    "minimize" => window.set_minimized(true),
                    "close" => *control_flow = ControlFlow::Exit,
                    "launch" => {
                        match launch_zen() {
                            Ok(()) => *control_flow = ControlFlow::Exit,
                            Err(message) => ui.emit(json!({"ev":"launchError","message":message})),
                        }
                    }
                    "detect" => {
                        let ui = ui.clone();
                        std::thread::spawn(move || detect(&ui));
                    }
                    "install" | "uninstall" => {
                        let ui = ui.clone();
                        std::thread::spawn(move || {
                            let r = if msg.op == "install" { install(&ui, &msg) } else { uninstall(&ui) };
                            if let Err(message) = r {
                                ui.emit(json!({"ev":"error","message":message}));
                            }
                        });
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    });
}
