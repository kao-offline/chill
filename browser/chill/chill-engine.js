/* Chill dual-engine layer for Zen.
 *
 * Loaded into each browser window by chill.cfg. Every tab runs on one of two
 * cores:
 *   gecko    - Zen's normal Firefox engine (default)
 *   chromium - a WebView2/Chromium view drawn by chill-chromium-host.exe over
 *              the tab's content area
 *
 * Switch the current tab with Alt+Shift+E (pref chill.engine.shortcut; change
 * it from the engine button's right-click menu), the engine button next to
 * reload, or the tab context menu.
 *
 * While a tab is on Chromium, its Gecko browser is parked on about:blank and
 * acts as a facade: the tab label, icon and address bar mirror the Chromium
 * page, and loads started from Zen's UI (address bar, bookmarks, back/forward,
 * reload) are redirected to Chromium.
 */
"use strict";
(function (window) {
  const { document, gBrowser } = window;
  const Services = window.Services;
  const { Subprocess } = ChromeUtils.importESModule("resource://gre/modules/Subprocess.sys.mjs");
  // browser.js exposes SessionStore lazily; its module path moved between Firefox versions.
  const SessionStore =
    window.SessionStore ||
    ChromeUtils.importESModule("moz-src:///browser/components/sessionstore/SessionStore.sys.mjs").SessionStore;

  const GECKO = "gecko";
  const CHROMIUM = "chromium";
  const SYS = Services.scriptSecurityManager.getSystemPrincipal();
  const WPL = Ci.nsIWebProgressListener;
  const CHILL_DIR = Services.dirsvc.get("GreD", Ci.nsIFile);
  CHILL_DIR.append("chill");
  const BASE = "resource://chill/";
  const log = (...a) => console.log("[chill]", ...a);

  const pref = (name, fallback) => {
    try {
      return Services.prefs.getStringPref(name, fallback);
    } catch {
      return fallback;
    }
  };
  const intPref = (name, fallback) => {
    try {
      return Services.prefs.getIntPref(name, fallback);
    } catch {
      return fallback;
    }
  };

  // ---------------------------------------------------------------------------
  // Zen settings mirrored into Chromium
  // ---------------------------------------------------------------------------
  // Page background while a Chromium view loads: Gecko's own blank-page colors.
  const PAGE_BG = { dark: [43, 42, 51], light: [255, 255, 255] };

  // What `prefers-color-scheme` resolves to for web content in Zen.
  function contentScheme() {
    const override = intPref("layout.css.prefers-color-scheme.content-override", 3);
    if (override === 0) return "dark";
    if (override === 1) return "light";
    if (override === 2) return window.matchMedia("(-moz-system-dark-theme)").matches ? "dark" : "light";
    // 3 = follow the browser theme (Zen's default)
    return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }

  function themeState() {
    const theme = contentScheme();
    return { theme, background: PAGE_BG[theme] };
  }

  const autoplayAllowed = () => intPref("media.autoplay.default", 0) === 0;

  function acceptLanguages() {
    const langs = window.navigator.languages?.length ? window.navigator.languages : ["en-US", "en"];
    return langs.join(",");
  }

  let lastTheme = "";
  function syncTheme() {
    const t = themeState();
    const key = JSON.stringify(t);
    if (key === lastTheme) return;
    lastTheme = key;
    host.send({ cmd: "theme", ...t });
  }

  // ---------------------------------------------------------------------------
  // Chromium host process
  // ---------------------------------------------------------------------------
  const host = {
    proc: null,
    starting: null,
    restarts: 0,

    async ensure() {
      if (this.proc) return;
      if (!this.starting) {
        this.starting = this._start().finally(() => (this.starting = null));
      }
      await this.starting;
    },

    async _start() {
      const exe = CHILL_DIR.clone();
      exe.append("chill-chromium-host.exe");
      if (!exe.exists()) throw new Error("Chromium core not found: " + exe.path);
      const proc = await Subprocess.call({
        command: exe.path,
        arguments: ["--lang", acceptLanguages()],
        stderr: "pipe",
      });
      this.proc = proc;
      readLines(proc.stdout, line => onHostLine(line));
      readLines(proc.stderr, line => console.warn("[chill host]", line));
      proc.wait().then(() => this._exited(proc));
      const owner = window.docShell.treeOwner.QueryInterface(Ci.nsIBaseWindow).nativeHandle;
      this.send({
        cmd: "init",
        owner: String(owner),
        shortcut: hostShortcut(),
        ...themeState(),
        autoplay: autoplayAllowed(),
        suspendMinutes: intPref("chill.engine.suspendAfterMinutes", 5),
        unloadMinutes: intPref("chill.engine.unloadAfterMinutes", 30),
      });
      log("Chromium core started, pid", proc.pid);
    },

    _exited(proc) {
      if (this.proc !== proc) return;
      this.proc = null;
      for (const tab of gBrowser.tabs) {
        if (engineOf(tab) === CHROMIUM) info(tab).created = false;
      }
      if (window.closed || unloading) return;
      log("Chromium core exited");
      if (engineOf(gBrowser.selectedTab) === CHROMIUM && this.restarts++ < 3) {
        window.setTimeout(showActive, 500);
      } else if (engineOf(gBrowser.selectedTab) === CHROMIUM) {
        toast("The Chromium core keeps crashing. Switch this tab back with " + shortcutLabel());
      }
    },

    send(msg) {
      if (!this.proc) return;
      this.proc.stdin.write(JSON.stringify(msg) + "\n").catch(e => log("write failed", e));
    },

    allowForeground() {
      // Zen owns the foreground; let the host take it so typing goes to Chromium.
      if (!this.proc) return;
      try {
        const { ctypes } = ChromeUtils.importESModule("resource://gre/modules/ctypes.sys.mjs");
        const user32 = ctypes.open("user32.dll");
        const allow = user32.declare("AllowSetForegroundWindow", ctypes.winapi_abi, ctypes.int32_t, ctypes.uint32_t);
        allow(this.proc.pid);
        user32.close();
      } catch (e) {
        log("AllowSetForegroundWindow unavailable", e);
      }
    },

    shutdown() {
      const proc = this.proc;
      if (!proc) return;
      this.send({ cmd: "exit" });
      try {
        proc.stdin.close();
      } catch {}
      window.setTimeout(() => {
        try {
          proc.kill();
        } catch {}
      }, 1500);
    },
  };

  async function readLines(pipe, cb) {
    let buf = "";
    for (;;) {
      let chunk;
      try {
        chunk = await pipe.readString();
      } catch {
        break;
      }
      if (!chunk) break;
      buf += chunk;
      let i;
      while ((i = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, i).trim();
        buf = buf.slice(i + 1);
        if (line) {
          try {
            cb(line);
          } catch (e) {
            console.error("[chill]", e);
          }
        }
      }
    }
  }

  // ---------------------------------------------------------------------------
  // Per-tab state
  // ---------------------------------------------------------------------------
  const states = new WeakMap();
  const byId = new Map();
  let nextId = 1;
  let unloading = false;

  function info(tab) {
    let s = states.get(tab);
    if (!s) {
      s = { id: "t" + nextId++, url: null, title: null, icon: null, back: false, forward: false, created: false };
      states.set(tab, s);
      byId.set(s.id, tab);
    }
    return s;
  }

  const engineOf = tab => (tab?.getAttribute("chill-engine") === CHROMIUM ? CHROMIUM : GECKO);

  function persist(tab) {
    const s = info(tab);
    try {
      if (engineOf(tab) === CHROMIUM) {
        SessionStore.setCustomTabValue(tab, "chill-engine", CHROMIUM);
        if (s.url) SessionStore.setCustomTabValue(tab, "chill-url", s.url);
      } else {
        SessionStore.deleteCustomTabValue(tab, "chill-engine");
        SessionStore.deleteCustomTabValue(tab, "chill-url");
      }
    } catch (e) {
      log("session persist failed", e);
    }
  }

  function restoreFromSession(tab) {
    try {
      if (SessionStore.getCustomTabValue(tab, "chill-engine") !== CHROMIUM) return;
      tab.setAttribute("chill-engine", CHROMIUM);
      const s = info(tab);
      s.url = SessionStore.getCustomTabValue(tab, "chill-url") || s.url;
      if (tab.selected) showActive();
    } catch {}
  }

  const canChromium = url =>
    /^(https?|file|data|blob|ftp):/i.test(url) || url === "about:blank";

  // ---------------------------------------------------------------------------
  // Switching engines
  // ---------------------------------------------------------------------------
  async function switchTo(tab, engine, { url = null, focus = true } = {}) {
    tab = tab || gBrowser.selectedTab;
    if (engineOf(tab) === engine) return;
    const browser = tab.linkedBrowser;
    const s = info(tab);

    if (engine === CHROMIUM) {
      let target = url || browser.currentURI?.spec || "about:blank";
      if (/^about:(newtab|home|blank|privatebrowsing)$/.test(target)) {
        target = pref("chill.engine.chromiumNewTabUrl", "about:blank");
      } else if (!canChromium(target)) {
        toast("This page can only run on the Gecko core.");
        return;
      }
      try {
        await host.ensure();
      } catch (e) {
        toast(e.message);
        return;
      }
      tab.setAttribute("chill-engine", CHROMIUM);
      s.url = target;
      s.title = tab.label;
      s.icon = tab.getAttribute("image") || null;
      persist(tab);
      // Carry the page's zoom over to Chromium.
      host.send({ cmd: "create", id: s.id, url: target, zoom: browser.fullZoom || 1 });
      s.created = true;
      parkGecko(tab);
      if (tab.selected) {
        showActive(focus);
      }
    } else {
      const target = s.url;
      tab.removeAttribute("chill-engine");
      tab.removeAttribute("busy");
      persist(tab);
      host.send({ cmd: "close", id: s.id });
      s.created = false;
      browser.userTypedValue = null;
      if (target && target !== "about:blank") {
        loadInGecko(browser, target, Ci.nsIWebNavigation.LOAD_FLAGS_REPLACE_HISTORY);
      }
      if (tab.selected) {
        showActive();
        window.focus();
        browser.focus();
      }
    }
    updateUI();
  }

  function toggle(tab = gBrowser.selectedTab) {
    return switchTo(tab, engineOf(tab) === CHROMIUM ? GECKO : CHROMIUM);
  }

  function loadInGecko(browser, url, loadFlags = 0) {
    const params = { triggeringPrincipal: SYS, loadFlags };
    try {
      browser.fixupAndLoadURIString(url, params);
    } catch {
      browser.loadURI(Services.io.newURI(url), params);
    }
  }

  function parkGecko(tab) {
    const browser = tab.linkedBrowser;
    if (browser.currentURI?.spec === "about:blank") {
      applyFacade(tab);
      return;
    }
    browser.loadURI(Services.io.newURI("about:blank"), {
      triggeringPrincipal: SYS,
      loadFlags: Ci.nsIWebNavigation.LOAD_FLAGS_REPLACE_HISTORY,
    });
  }

  // Make Zen's tab + address bar mirror the Chromium page.
  function applyFacade(tab) {
    if (engineOf(tab) !== CHROMIUM) return;
    const s = info(tab);
    const browser = tab.linkedBrowser;
    if (s.url && s.url !== "about:blank") browser.userTypedValue = s.url;
    if (s.title) {
      try {
        gBrowser._setTabLabel(tab, s.title, { isContentTitle: true });
      } catch {
        tab.setAttribute("label", s.title);
      }
    }
    if (s.icon) {
      try {
        gBrowser.setIcon(tab, s.icon, null, SYS);
      } catch {}
    }
    if (tab.selected) {
      try {
        if (!window.gURLBar.focused) window.gURLBar.setURI();
      } catch {}
      updateNavButtons();
    }
  }

  function updateNavButtons() {
    const tab = gBrowser.selectedTab;
    if (engineOf(tab) !== CHROMIUM) return;
    const s = info(tab);
    for (const [id, on] of [["Browser:Back", s.back], ["Browser:Forward", s.forward]]) {
      const cmd = document.getElementById(id);
      if (!cmd) continue;
      if (on) cmd.removeAttribute("disabled");
      else cmd.setAttribute("disabled", "true");
    }
  }

  // ---------------------------------------------------------------------------
  // Showing the Chromium view over the content area
  // ---------------------------------------------------------------------------
  let lastBounds = "";
  let trackTimer = null;
  let wasOverlayOpen = false;
  const chromePopups = new Set();
  const chromeDialogs = "dialog[open], [popover]:popover-open, .dialogBox";
  const resizeObserver = new window.ResizeObserver(() => pushBounds());

  function overlayOpen() {
    // Chromium is a native window above Zen's document, including its overlays.
    for (const popup of chromePopups) {
      if (popup.isConnected && popup.state !== "closed") return true;
      chromePopups.delete(popup);
    }
    return capturing ||
      document.documentElement.hasAttribute("zen-welcome-stage") ||
      gBrowser.tabpanels.hasAttribute("has-toolbar-hovered") ||
      !!document.querySelector(
        "#urlbar[open], #zen-glance-detached, [zen-glance-selected], " +
        ":root[zen-compact-mode='true'] #navigator-toolbox[zen-has-hover]"
      ) ||
      Array.from(document.querySelectorAll(chromeDialogs)).some(dialog =>
        dialog.checkVisibility({ visibilityProperty: true }) && dialog.getClientRects().length > 0
      );
  }

  async function showActive(focus = false) {
    const tab = gBrowser.selectedTab;
    const chromium = engineOf(tab) === CHROMIUM;
    wasOverlayOpen = chromium && overlayOpen();
    if (!chromium || wasOverlayOpen) {
      if (host.proc) host.send({ cmd: "hide" });
      stopTracking();
      updateUI();
      return;
    }
    try {
      await host.ensure();
    } catch (e) {
      toast(e.message);
      return;
    }
    if (gBrowser.selectedTab !== tab || engineOf(tab) !== CHROMIUM || overlayOpen()) return;
    const s = info(tab);
    if (!s.created) {
      host.send({ cmd: "create", id: s.id, url: s.url || pref("chill.engine.chromiumNewTabUrl", "about:blank") });
      s.created = true;
    }
    startTracking();
    pushBounds(true);
    host.send({ cmd: "show", id: s.id });
    if (focus === true) {
      host.allowForeground();
      host.send({ cmd: "focus", id: s.id });
    }
    applyFacade(tab);
    updateUI();
  }

  function pushBounds(force = false) {
    if (!host.proc) return;
    const r = gBrowser.selectedBrowser.getBoundingClientRect();
    const d = window.devicePixelRatio;
    const b = { x: r.left * d, y: r.top * d, w: r.width * d, h: r.height * d };
    const key = [b.x, b.y, b.w, b.h].map(Math.round).join(",");
    if (!force && key === lastBounds) return;
    lastBounds = key;
    host.send({ cmd: "bounds", ...b });
  }

  function startTracking() {
    resizeObserver.disconnect();
    resizeObserver.observe(gBrowser.selectedBrowser);
    resizeObserver.observe(document.documentElement);
    // Layout shifts (sidebar collapse, compact mode) don't always resize the
    // browser element, so also poll cheaply while a Chromium tab is visible.
    trackTimer ??= window.setInterval(pushBounds, 150);
  }

  function stopTracking() {
    resizeObserver.disconnect();
    if (trackTimer) window.clearInterval(trackTimer);
    trackTimer = null;
    lastBounds = "";
  }

  // ---------------------------------------------------------------------------
  // Events from the Chromium core
  // ---------------------------------------------------------------------------
  function onHostLine(line) {
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      return log("host:", line);
    }
    if (msg.ev === "ready") {
      lastTheme = JSON.stringify(themeState());
      return log("Chromium core ready, WebView2", msg.version);
    }
    if (msg.ev === "key") return onNativeKey(msg);
    if (msg.ev === "unloaded") {
      // The host dropped a long-hidden view to save memory; recreate on demand.
      const t = byId.get(msg.id);
      if (t) {
        const st = info(t);
        st.created = false;
        if (msg.url) st.url = msg.url;
      }
      return;
    }
    if (msg.ev === "error") {
      console.error("[chill host]", msg.message);
      return;
    }
    const tab = byId.get(msg.id);
    if (!tab || !tab.isConnected || engineOf(tab) !== CHROMIUM) return;
    const s = info(tab);

    switch (msg.ev) {
      case "load":
        if (msg.url) s.url = msg.url;
        if (msg.state === "start") {
          tab.setAttribute("busy", "true");
        } else {
          tab.removeAttribute("busy");
          host.restarts = 0;
        }
        persist(tab);
        applyFacade(tab);
        break;
      case "title":
        s.title = msg.title || s.url;
        applyFacade(tab);
        break;
      case "history":
        s.back = !!msg.back;
        s.forward = !!msg.forward;
        if (tab.selected) updateNavButtons();
        break;
      case "newtab":
        openInChromiumTab(msg.url, tab);
        break;
      case "page":
        onPageMessage(tab, s, msg.data || {});
        break;
    }
  }

  function onPageMessage(tab, s, data) {
    if (data.t === "favicon" && typeof data.href === "string" && /^(https?|data):/i.test(data.href)) {
      s.icon = data.href;
      applyFacade(tab);
    }
  }

  // Browser shortcuts caught natively while Chromium had focus. `code` is the
  // physical key (KeyboardEvent.code), so this works on every layout.
  function onNativeKey(k) {
    const accel = k.ctrl || k.meta;
    const code = String(k.code || "");
    const key = code.replace(/^(Key|Digit)/, "").toLowerCase() || code;
    const name = /^(Key|Digit)/.test(code) ? key : code;
    window.focus();
    if (capturing) {
      captureKey({ ctrlKey: k.ctrl, metaKey: k.meta, altKey: k.alt, shiftKey: k.shift, code });
      return;
    }
    if (matchesShortcut({ ctrlKey: k.ctrl, metaKey: k.meta, altKey: k.alt, shiftKey: k.shift, code })) {
      toggle();
    } else if (accel && name === "t" && k.shift) {
      (window.SessionWindowUI?.undoCloseTab ?? window.undoCloseTab)?.call(window.SessionWindowUI, window);
    } else if (accel && name === "t") {
      window.BrowserCommands?.openTab ? window.BrowserCommands.openTab() : window.BrowserOpenTab?.();
    } else if (accel && name === "w") {
      gBrowser.removeTab(gBrowser.selectedTab, { animate: true });
    } else if (accel && name === "n") {
      window.OpenBrowserWindow();
    } else if (accel && name === "Tab") {
      gBrowser.tabContainer.advanceSelectedTab(k.shift ? -1 : 1, true);
    } else if (accel && /^[1-9]$/.test(name)) {
      gBrowser.selectTabAtIndex(name === "9" ? -1 : Number(name) - 1);
    } else if ((accel && name === "l") || (k.alt && name === "d") || name === "F6") {
      window.gURLBar.select();
    }
  }

  function openInChromiumTab(url, ownerTab = gBrowser.selectedTab) {
    const tab = gBrowser.addTrustedTab("about:blank", { relatedToCurrent: true, ownerTab });
    gBrowser.selectedTab = tab;
    switchTo(tab, CHROMIUM, { url });
  }

  // ---------------------------------------------------------------------------
  // Redirect Zen-initiated loads on Chromium tabs, and auto-switch sites
  // ---------------------------------------------------------------------------
  const chromiumSites = () =>
    pref("chill.engine.chromiumSites", "")
      .split(",")
      .map(h => h.trim().toLowerCase())
      .filter(Boolean);

  function siteWantsChromium(url) {
    let hostName;
    try {
      hostName = Services.io.newURI(url).host.toLowerCase();
    } catch {
      return false;
    }
    return chromiumSites().some(h => hostName === h || hostName.endsWith("." + h));
  }

  function requestURL(request) {
    try {
      return request.QueryInterface(Ci.nsIChannel).originalURI.spec;
    } catch {}
    return request?.originalURI?.spec || request?.URI?.spec || request?.name || "";
  }

  const tabsProgressListener = {
    onStateChange(browser, webProgress, request, flags) {
      if (!webProgress?.isTopLevel) return;
      if (!(flags & WPL.STATE_START) || !(flags & WPL.STATE_IS_NETWORK)) return;
      const tab = gBrowser.getTabForBrowser(browser);
      if (!tab) return;
      const url = requestURL(request);
      if (!url || url === "about:blank") return;

      if (engineOf(tab) === CHROMIUM) {
        browser.stop();
        const s = info(tab);
        s.url = url;
        if (host.proc && s.created) host.send({ cmd: "navigate", id: s.id, url });
        else showActive();
      } else if (siteWantsChromium(url)) {
        browser.stop();
        switchTo(tab, CHROMIUM, { url, focus: tab.selected });
      }
    },
    onLocationChange(browser, webProgress) {
      if (!webProgress?.isTopLevel) return;
      const tab = gBrowser.getTabForBrowser(browser);
      if (tab && engineOf(tab) === CHROMIUM) window.setTimeout(() => applyFacade(tab), 0);
    },
  };

  // ---------------------------------------------------------------------------
  // Route Zen's navigation commands to Chromium for Chromium tabs
  // ---------------------------------------------------------------------------
  function patchCommands() {
    const route = (obj, name, cmd) => {
      if (!obj || typeof obj[name] !== "function") return;
      const orig = obj[name];
      obj[name] = function (...args) {
        const tab = gBrowser.selectedTab;
        if (engineOf(tab) === CHROMIUM) {
          host.send({ cmd, id: info(tab).id });
          return undefined;
        }
        return orig.apply(this, args);
      };
    };
    const bc = window.BrowserCommands;
    if (bc) {
      route(bc, "back", "back");
      route(bc, "forward", "forward");
      route(bc, "reload", "reload");
      route(bc, "reloadSkipCache", "reload");
      route(bc, "stop", "stop");
    } else {
      route(window, "BrowserBack", "back");
      route(window, "BrowserForward", "forward");
      route(window, "BrowserReload", "reload");
      route(window, "BrowserReloadSkipCache", "reload");
      route(window, "BrowserStop", "stop");
    }
    route(gBrowser, "goBack", "back");
    route(gBrowser, "goForward", "forward");
  }

  // ---------------------------------------------------------------------------
  // UI: toolbar button, context menus, shortcut, toast
  // ---------------------------------------------------------------------------
  const SHORTCUT_PREF = "chill.engine.shortcut";
  const DEFAULT_SHORTCUT = "alt+shift+E";
  const BUTTON_ID = "chill-engine-button"; // optional toolbar widget (Customize palette)
  const URLBAR_BUTTON_ID = "chill-urlbar-button";

  // Pref format: modifiers + key, e.g. "alt+shift+E", "ctrl+shift+F2", "accel+alt+9".
  function parseShortcut(value = pref(SHORTCUT_PREF, DEFAULT_SHORTCUT)) {
    const parts = String(value).toLowerCase().split("+").map(p => p.trim()).filter(Boolean);
    const key = parts.pop() || "e";
    return {
      accel: parts.includes("accel") || parts.includes("ctrl"),
      alt: parts.includes("alt"),
      shift: parts.includes("shift"),
      key,
    };
  }

  // Match the physical key (e.code) so the shortcut works on any keyboard layout.
  function keyMatches(e, key) {
    const code = (e.code || "").toLowerCase();
    if (code) return code === key || code === "key" + key || code === "digit" + key;
    return (e.key || "").toLowerCase() === key;
  }

  function matchesShortcut(e) {
    const sc = parseShortcut();
    return (
      !!(e.ctrlKey || e.metaKey) === sc.accel &&
      !!e.altKey === sc.alt &&
      !!e.shiftKey === sc.shift &&
      keyMatches(e, sc.key)
    );
  }

  function shortcutCode(key) {
    if (/^[a-z]$/.test(key)) return "Key" + key.toUpperCase();
    if (/^[0-9]$/.test(key)) return "Digit" + key;
    if (/^f([1-9]|1[0-2])$/.test(key)) return key.toUpperCase();
    return key;
  }

  const hostShortcut = () => {
    const sc = parseShortcut();
    return { accel: sc.accel, alt: sc.alt, shift: sc.shift, code: shortcutCode(sc.key) };
  };

  function shortcutLabel(sc = parseShortcut()) {
    return [sc.accel && "Ctrl", sc.alt && "Alt", sc.shift && "Shift", sc.key.toUpperCase()].filter(Boolean).join("+");
  }

  // --- changing the shortcut: press the new combination ----------------------
  let capturing = false;

  function startCapture() {
    capturing = true;
    window.focus();
    showActive(); // steps the Chromium view aside so the prompt is visible
    toast("Press the new switch shortcut, or Esc to cancel.", 8000);
    window.setTimeout(() => {
      if (capturing) {
        capturing = false;
        showActive();
      }
    }, 8000);
  }

  // Keys Chromium also forwards (A-Z, 0-9, F1-F12) keep the shortcut working
  // while a Chromium page has focus.
  function codeToKey(code) {
    let m;
    if ((m = /^Key([A-Z])$/.exec(code))) return m[1];
    if ((m = /^Digit([0-9])$/.exec(code))) return m[1];
    if (/^F([1-9]|1[0-2])$/.test(code)) return code;
    return null;
  }

  function captureKey(e) {
    if (/^(Control|Alt|Shift|Meta|OS)/.test(e.code || "")) return false; // wait for the real key
    capturing = false;
    window.setTimeout(showActive, 0);
    if (e.code === "Escape") {
      toast("Shortcut unchanged.");
      return true;
    }
    const key = codeToKey(e.code || "");
    const accel = !!(e.ctrlKey || e.metaKey);
    const isF = key && key.startsWith("F");
    if (!key) {
      toast("Use a letter, digit or F-key with modifiers.");
    } else if (accel && e.altKey) {
      // Ctrl+Alt is AltGr on many layouts and types characters.
      toast("Ctrl+Alt combinations clash with AltGr. Try Alt+Shift or Ctrl+Shift.");
    } else if (!isF && !accel && !e.altKey) {
      toast("Add Alt or Ctrl so the shortcut doesn't block typing.");
    } else if (accel && !e.altKey && !e.shiftKey && !isF) {
      toast("Ctrl+" + key + " is taken by the browser. Add Shift or use Alt.");
    } else {
      const value = [accel && "accel", e.altKey && "alt", e.shiftKey && "shift", key].filter(Boolean).join("+");
      Services.prefs.setStringPref(SHORTCUT_PREF, value);
      toast("Switch shortcut is now " + shortcutLabel(parseShortcut(value)) + ".");
    }
    return true;
  }

  function onKeyDown(e) {
    if (capturing) {
      if (captureKey(e)) {
        e.preventDefault();
        e.stopPropagation();
      }
      return;
    }
    if (matchesShortcut(e)) {
      e.preventDefault();
      e.stopPropagation();
      toggle();
    }
  }

  // --- toolbar button ---------------------------------------------------------
  // A CustomizableUI widget is a real toolbarbutton, so Zen lays it out like
  // back/reload in every layout (sidebar, single toolbar, collapsed, compact)
  // and it can be moved or removed from Customize Toolbar.
  function registerWidget() {
    const CUI = window.CustomizableUI;
    if (!CUI) return false;
    if (!CUI.getWidget(BUTTON_ID)?.provider || CUI.getWidget(BUTTON_ID).provider !== CUI.PROVIDER_API) {
      try {
        CUI.createWidget({
          id: BUTTON_ID,
          type: "button",
          label: "Switch engine",
          tooltiptext: "Switch this tab between the Gecko and Chromium cores",
          removable: true,
          // Callbacks run for every window, so use the node's own window.
          onCommand: e => e.target.ownerGlobal.ChillEngine?.toggle(),
          onCreated: node => {
            node.setAttribute("context", "chill-engine-menu");
            node.setAttribute("engine", "gecko");
            node.addEventListener("mouseenter", () => node.ownerGlobal.ChillEngine?.prewarm());
          },
        });
      } catch (e) {
        log("createWidget failed", e);
        return false;
      }
    }
    return true;
  }

  // The engine indicator in the address bar: every Zen layout (sidebar, single
  // toolbar, collapsed, compact, classic top toolbar) has an address bar, and
  // it has room for one 24px icon. Zen's narrow sidebar toolbar doesn't: an
  // extra button there pushes reload into the overflow menu.
  function buildUrlbarButton() {
    const container = document.querySelector("#urlbar .urlbar-input-container");
    if (!container || document.getElementById(URLBAR_BUTTON_ID)) return;
    const btn = document.createXULElement("hbox");
    btn.id = URLBAR_BUTTON_ID;
    btn.className = "chill-engine-toggle";
    btn.setAttribute("role", "button");
    btn.setAttribute("tabindex", "0");
    btn.setAttribute("context", "chill-engine-menu");
    btn.setAttribute("align", "center");
    btn.setAttribute("pack", "center");
    const icon = document.createXULElement("image");
    icon.className = "chill-engine-icon";
    btn.append(icon);
    // Keep the address bar from focusing/selecting when the icon is pressed.
    btn.addEventListener("mousedown", e => e.stopPropagation());
    btn.addEventListener("click", e => {
      if (e.button !== 0) return;
      e.stopPropagation();
      toggle();
    });
    btn.addEventListener("keydown", e => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        toggle();
      }
    });
    btn.addEventListener("mouseenter", prewarm);
    container.append(btn);
  }

  function menuItem(id, label, onCommand) {
    const item = document.createXULElement("menuitem");
    item.id = id;
    item.setAttribute("label", label);
    item.addEventListener("command", onCommand);
    return item;
  }

  function resetShortcut() {
    Services.prefs.clearUserPref(SHORTCUT_PREF);
    toast("Switch shortcut reset to " + shortcutLabel() + ".");
  }

  function buildUI() {
    window.windowUtils.loadSheetUsingURIString(BASE + "chill.css", window.windowUtils.AUTHOR_SHEET);

    // Right-click menu of the engine button.
    const popupSet = document.getElementById("mainPopupSet") || document.documentElement;
    const menu = document.createXULElement("menupopup");
    menu.id = "chill-engine-menu";
    const switchItem = menuItem("chill-menu-switch", "", () => toggle());
    const changeItem = menuItem("chill-menu-shortcut", "Change switch shortcut…", startCapture);
    const resetItem = menuItem("chill-menu-reset", "", resetShortcut);
    menu.append(switchItem, document.createXULElement("menuseparator"), changeItem, resetItem);
    menu.addEventListener("popupshowing", e => {
      if (e.target !== menu) return;
      const chromium = engineOf(gBrowser.selectedTab) === CHROMIUM;
      switchItem.setAttribute("label", chromium ? "Switch tab to Gecko core" : "Switch tab to Chromium core");
      switchItem.setAttribute("acceltext", shortcutLabel());
      resetItem.setAttribute("label", "Reset shortcut (" + shortcutLabel(parseShortcut(DEFAULT_SHORTCUT)) + ")");
      resetItem.hidden = !Services.prefs.prefHasUserValue(SHORTCUT_PREF);
    });
    popupSet.append(menu);

    registerWidget();
    buildUrlbarButton();

    const tabMenu = document.getElementById("tabContextMenu");
    if (tabMenu) {
      const item = document.createXULElement("menuitem");
      item.id = "chill-tab-engine";
      item.addEventListener("command", () => toggle(window.TabContextMenu?.contextTab || gBrowser.selectedTab));
      tabMenu.prepend(item, document.createXULElement("menuseparator"));
      tabMenu.addEventListener("popupshowing", e => {
        if (e.target !== tabMenu) return;
        const tab = window.TabContextMenu?.contextTab || gBrowser.selectedTab;
        item.setAttribute(
          "label",
          engineOf(tab) === CHROMIUM ? "Switch tab to Gecko core" : "Switch tab to Chromium core"
        );
        item.setAttribute("acceltext", shortcutLabel());
      });
    }

    const ctxMenu = document.getElementById("contentAreaContextMenu");
    if (ctxMenu) {
      const item = document.createXULElement("menuitem");
      item.id = "chill-open-link-chromium";
      item.setAttribute("label", "Open Link in Chromium Tab");
      item.addEventListener("command", () => {
        const url = window.gContextMenu?.linkURL;
        if (url) openInChromiumTab(url);
      });
      const after = document.getElementById("context-openlinkintab");
      after ? after.after(item) : ctxMenu.prepend(item);
      ctxMenu.addEventListener("popupshowing", e => {
        if (e.target !== ctxMenu) return;
        item.hidden = !window.gContextMenu?.onLink;
      });
    }
  }

  function updateUI() {
    const engine = engineOf(gBrowser.selectedTab);
    document.documentElement.setAttribute("chill-engine", engine);
    const name = engine === CHROMIUM ? "Chromium" : "Gecko";
    const tip =
      `This tab runs on the ${engine === CHROMIUM ? "Chromium" : "Gecko (Firefox)"} core.\n` +
      `Click or press ${shortcutLabel()} to switch. Right-click to change the shortcut.`;
    for (const id of [URLBAR_BUTTON_ID, BUTTON_ID]) {
      const btn = document.getElementById(id);
      if (!btn) continue;
      btn.setAttribute("engine", engine);
      btn.setAttribute("tooltiptext", tip);
      btn.setAttribute("aria-label", `${name} core. Switch engine`);
      if (id === BUTTON_ID) btn.setAttribute("label", name + " core");
    }
  }

  // Start the Chromium core before it's needed (hover on the button, or at
  // startup when restored tabs or the chill.engine.prewarm pref ask for it).
  function prewarm() {
    host.ensure().catch(() => {});
  }

  let toastTimer = null;
  function toast(text, ms = 3500) {
    log(text);
    let el = document.getElementById("chill-toast");
    if (!el) {
      el = document.createElementNS("http://www.w3.org/1999/xhtml", "div");
      el.id = "chill-toast";
      document.documentElement.append(el);
    }
    el.textContent = text;
    el.setAttribute("show", "true");
    window.clearTimeout(toastTimer);
    toastTimer = window.setTimeout(() => el.removeAttribute("show"), ms);
  }

  // ---------------------------------------------------------------------------
  // Wiring
  // ---------------------------------------------------------------------------
  function init() {
    buildUI();
    patchCommands();
    gBrowser.addTabsProgressListener(tabsProgressListener);

    const tc = gBrowser.tabContainer;
    tc.addEventListener("TabSelect", () => showActive());
    tc.addEventListener("TabClose", e => {
      const tab = e.target;
      const s = states.get(tab);
      if (!s) return;
      if (engineOf(tab) === CHROMIUM) host.send({ cmd: "close", id: s.id });
      byId.delete(s.id);
    });
    tc.addEventListener("SSTabRestoring", e => restoreFromSession(e.target));
    for (const tab of gBrowser.tabs) restoreFromSession(tab);

    const syncOverlay = () => {
      if (engineOf(gBrowser.selectedTab) !== CHROMIUM) return;
      if (overlayOpen() !== wasOverlayOpen) showActive();
    };
    const overlayObserver = new window.MutationObserver(syncOverlay);
    overlayObserver.observe(document.documentElement, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: [
        "open", "hidden", "zen-welcome-stage", "has-toolbar-hovered", "zen-glance-selected",
        "zen-compact-mode", "zen-has-hover",
      ],
    });
    for (const type of ["popupshown", "popuphidden"]) {
      window.addEventListener(type, event => {
        if (!event.target.matches?.("panel, menupopup")) return;
        if (type === "popupshown") chromePopups.add(event.target);
        else chromePopups.delete(event.target);
        syncOverlay();
      }, true);
    }
    window.addEventListener("toggle", syncOverlay, true);

    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("sizemodechange", () => pushBounds(true));

    // Live settings: shortcut, dark/light mode.
    const prefObserver = {
      observe(_subject, _topic, name) {
        if (name === SHORTCUT_PREF) {
          host.send({ cmd: "shortcut", shortcut: hostShortcut() });
          updateUI();
        } else {
          syncTheme();
        }
      },
    };
    Services.prefs.addObserver(SHORTCUT_PREF, prefObserver);
    Services.prefs.addObserver("layout.css.prefers-color-scheme.content-override", prefObserver);
    const schemeQueries = ["(prefers-color-scheme: dark)", "(-moz-system-dark-theme)"].map(q => window.matchMedia(q));
    for (const mq of schemeQueries) mq.addEventListener("change", syncTheme);

    window.addEventListener("unload", () => {
      unloading = true;
      overlayObserver.disconnect();
      Services.prefs.removeObserver(SHORTCUT_PREF, prefObserver);
      Services.prefs.removeObserver("layout.css.prefers-color-scheme.content-override", prefObserver);
      for (const mq of schemeQueries) mq.removeEventListener("change", syncTheme);
      host.shutdown();
    });

    // Warm the Chromium core in the background when it will likely be used.
    const wantsChromium =
      Services.prefs.getBoolPref("chill.engine.prewarm", false) ||
      gBrowser.tabs.some(t => engineOf(t) === CHROMIUM) ||
      chromiumSites().length > 0;
    if (wantsChromium) window.requestIdleCallback(prewarm, { timeout: 5000 });

    updateUI();
    log("dual-engine layer loaded. Toggle with", shortcutLabel());
  }

  window.ChillEngine = { toggle, switchTo, openInChromiumTab, engineOf, prewarm, startCapture, host, GECKO, CHROMIUM };
  init();
})(this);
