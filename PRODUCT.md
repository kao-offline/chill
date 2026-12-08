# Product

<!-- impeccable:product-schema 1 -->

## Platform

web (website) · Windows desktop (installer UI rendered in WebView2)

## Stack

Website: plain static HTML/CSS/JS in `/website`, deployed on Cloudflare (Workers static assets) at https://chill.kaooffline.top. The installer download is served from the same deployment at `/download/ChillSetup.exe`.
Installer: Rust (`/installer`), UI is embedded HTML rendered with wry/WebView2 (delegated: reuses the toolchain and WebView2 dependency already used by the Chromium host).

## Users

Two audiences, weighted equally:
- Everyday Zen users who hit sites that only work properly in Chrome (video calls, banking, school or work portals) and don't want to keep a second browser around.
- Power users and web developers who want to flip a page between Gecko and Chromium to compare or test.

## Product Purpose

Chill is a **mod for Zen Browser**. It adds a second engine (Chromium, via Windows' WebView2) to Zen, so any tab can switch between Gecko and Chromium with Alt+Shift+E or one click, without leaving Zen.

Success: someone with Zen installs Chill in under a minute and switches a stubborn site to Chromium without thinking about it.

## Positioning

Chill is marketed as a mod that adds itself to an existing Zen install, not as a separate browser. If the installer finds Zen, it just adds Chill. If it doesn't, it offers to download and install Zen first (from Zen's official GitHub releases).

## Operating Context

- Install: download `ChillSetup.exe` from the website → UAC prompt → installer finds Zen → installs Chill → restart Zen.
- Use: Alt+Shift+E, the G/C button next to reload, right-click on a tab ("Switch tab to Chromium core"), right-click on a link ("Open Link in Chromium Tab"), and the `chill.engine.chromiumSites` pref.
- Uninstall: through Windows "Installed apps" or by running the installer again.

## Capabilities and Constraints

- Windows 10/11 only (WebView2). No macOS/Linux.
- Each tab remembers its engine across restarts. Links opened from Chromium tabs open as new Chromium tabs.
- Gecko and Chromium share nothing: cookies, logins, history and extensions are separate.
- Chromium tabs identify themselves as Edge.
- Known gaps on Chromium tabs: in-page Zen overlays (Glance, compact sidebar, split view) draw underneath; find in page, reader view, Zen mods and Firefox extensions don't apply.
- Zen updates may remove Chill; the user reinstalls it.
- Undecided: license, version numbering beyond 0.1.0, source repo URL.

## Brand Commitments

- Name: **Chill**. Described as "a mod for Zen". Must not use Zen's logo or present itself as an official Zen product.
- Engine colours already in the product UI: Gecko = orange `#ff7139`, Chromium = blue `#4c8bf5` (the G/C button and the tab dot).
- The user asked for the website and installer to feel like Zen's UI.

## Evidence on Hand

- Real screenshots from the working prototype (scratchpad captures, not yet in the repo).
- No users, testimonials, download counts, press or benchmarks exist. Don't invent any.

## Product Principles

1. It's a mod, not a new browser: everything stays in Zen.
2. One gesture to switch: shortcut or click, nothing to configure.
3. Be honest about limits: Windows only, separate profiles, known gaps.
4. Installing takes one click: find Zen, or offer to get it.
