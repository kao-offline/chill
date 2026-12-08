# Chill

Chill is a version of the [Zen Browser](https://zen-browser.app) with two engines. Each tab runs on
either **Gecko** (Firefox's engine, the default) or **Chromium**. You can switch a tab with a
shortcut or a click.

**Download:** [chill.kaooffline.top](https://chill.kaooffline.top) (Windows 10/11). The installer adds Chill to
your Zen install, or installs Zen first if you don't have it.

| Action | How |
| --- | --- |
| Switch the current tab between engines | **Alt+Shift+E**, or click the **G**/**C** badge at the end of the address bar |
| Change the shortcut | Right-click the badge → *Change switch shortcut…*, then press the new keys |
| Switch any tab | Right-click the tab → *Switch tab to Chromium/Gecko core* |
| Open a link in Chromium | Right-click the link → *Open Link in Chromium Tab* |
| Always use Chromium for some sites | `about:config` → `chill.engine.chromiumSites` = `meet.google.com,teams.microsoft.com` |

Tabs on Chromium have a blue dot on their icon. Each tab remembers its engine across restarts.

The badge lives in the address bar because every Zen layout has one (sidebar, single toolbar,
collapsed sidebar, classic top toolbar). If you'd rather have a toolbar button too, drag
*Switch engine* out of **Customize Toolbar**.

### Kept in sync with Zen

- **Dark/light mode**: Chromium pages get the same `prefers-color-scheme` as Gecko pages
  (`layout.css.prefers-color-scheme.content-override` and Zen's theme), and change live.
- **Scrollbars**: thin Fluent overlay scrollbars that fade out, like Gecko's on Windows 11.
- **Languages** (`Accept-Language`), **autoplay** (`media.autoplay.default`) and the tab's **zoom**
  when it switches.
- **Loading background**: the Chromium view paints Gecko's blank-page color while it loads, so
  switching never flashes white.

### Memory

Hidden Chromium tabs drop to WebView2's low-memory mode right away, are suspended after
`chill.engine.suspendAfterMinutes` (5) and unloaded after `chill.engine.unloadAfterMinutes`
(30). An unloaded tab reloads its page when you select it again. Tabs playing audio are left
alone. When no Chromium tab is loaded, the WebView2 processes exit completely. All windows share
one WebView2 browser process. Hovering the badge starts the Chromium core early, so the first
switch is faster. Set `chill.engine.prewarm` to `true` to start it with Zen.

## How it works

```
┌──────────────────────── Zen window (Gecko) ────────────────────────┐
│ sidebar / tabs / urlbar  ◄── chill-engine.js (privileged chrome JS) │
│                               │  JSON lines over stdin/stdout        │
│  ┌──────── content area ──────▼───────────────────────────────┐     │
│  │  Gecko <browser> (Gecko tabs)                               │     │
│  │  ── or ──                                                   │     │
│  │  chill-chromium-host.exe: owned popup window with one       │     │
│  │  WebView2 (Chromium) view per Chromium tab, glued here      │     │
│  └─────────────────────────────────────────────────────────────┘     │
└──────────────────────────────────────────────────────────────────────┘
```

- **`browser/`** is the Zen side. `defaults/pref/chill-autoconfig.js` turns on Firefox autoconfig.
  `chill.cfg` maps `<zen>/chill/` to `resource://chill/` and loads `chill-engine.js` into every
  browser window. That script adds the button, the shortcut and the menus. It also tracks which
  engine each tab uses and keeps the Chromium view lined up with the content area.
- **`host/`** is the Chromium core, `chill-chromium-host.exe` (Rust, [wry](https://github.com/tauri-apps/wry)
  on WebView2, which is the Chromium runtime included with Windows 10/11). It draws a borderless
  window that belongs to the Zen window and holds one Chromium view per tab. It follows Zen's
  window as it moves, using a WinEvent hook. Its Chromium profile is stored in
  `%LOCALAPPDATA%\Chill\ChromiumProfile`.
- On a Chromium tab, the tab's Gecko browser loads `about:blank` and stands in for the Chromium
  page: Zen's tab title, icon, address bar and back/forward buttons show the Chromium page.
  Navigation started from Zen goes to Chromium instead: typing in the address bar, bookmarks,
  back/forward and reload. Shortcuts pressed inside Chromium (Ctrl+T/W/L/N/Tab/1-9,
  Ctrl+Shift+T/Tab, Alt+D, F6, the engine shortcut) are caught natively by the host
  (WebView2 `AcceleratorKeyPressed`, by physical key) and passed back to Zen. Pages can't block them.

## Website and release

`website/` is the landing page, served from Cloudflare at https://chill.kaooffline.top.

```powershell
.\scripts\build-release.ps1 -SiteUrl https://chill.kaooffline.top  # builds host + ChillSetup.exe into website/download
npx wrangler deploy                                                # publishes website/ (config: wrangler.jsonc)
```

## Install from source (Windows)

Requirements: Zen Browser, the Rust toolchain (`rustup`, MSVC), and the WebView2 runtime
(preinstalled on Windows 11).

```powershell
# In an elevated PowerShell if Zen is in Program Files:
.\scripts\install.ps1                 # builds host/ and installs into the Zen install it finds
.\scripts\install.ps1 -ZenDir D:\Zen  # point it at a specific install
.\scripts\install.ps1 -Uninstall
```

Restart Zen afterwards. Zen updates may remove the files, so run the script again after updating.

## Limitations

- **Windows only.** WebView2 is the Chromium engine used here. On macOS or Linux, wry would use
  WebKit, not Chromium.
- **Zen overlays inside the content area** draw underneath the Chromium view. This includes Glance,
  the compact-mode sidebar when it slides over the page, and split view. The address-bar results
  dropdown is handled: the Chromium view hides while it's open. Native menus and popups appear on
  top as normal.
- The two engines don't share anything: cookies, logins, history, extensions and DevTools are
  separate. Gecko tabs use Zen's profile. Chromium tabs use the Chromium profile and Edge DevTools
  (F12).
- Chromium tabs identify themselves as Edge, because that's what WebView2 reports.
- Firefox features that work on the Gecko browser don't work on Chromium tabs: find in page (Ctrl+F),
  reader view, Zen mods, and Firefox extensions.

## Making a real source fork

Chill doesn't modify Zen's code, so it works with any Zen release. To ship it as a standalone
browser:

1. Fork `zen-browser/desktop` and follow their build docs. A Gecko build needs roughly 40 GB of disk
   and a few hours.
2. Copy `browser/chill/*` into the source tree as a chrome package, e.g. `chrome://browser/content/chill/`
   through a `jar.mn` entry. Load `chill-engine.js` from `browser.xhtml` instead of autoconfig, and
   delete `chill.cfg` and `chill-autoconfig.js`.
3. Ship `chill-chromium-host.exe` next to `zen.exe` (add it to `package-manifest.in`) and change
   `CHILL_DIR` in `chill-engine.js` to match.
4. Update the branding (`browser/branding`, `surfer.json`).
