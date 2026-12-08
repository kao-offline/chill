// Chill: enable the autoconfig bootstrap that loads the dual-engine layer.
pref("general.config.filename", "chill.cfg");
pref("general.config.obscure_value", 0);
pref("general.config.sandbox_enabled", false);

// Chill defaults (change in about:config)
pref("chill.engine.shortcut", "alt+shift+E");  // accel = Ctrl; avoid ctrl+alt (AltGr on many layouts)
pref("chill.engine.chromiumSites", "");      // comma separated hosts that always open in Chromium, e.g. "meet.google.com,teams.microsoft.com"
pref("chill.engine.chromiumNewTabUrl", "about:blank");
pref("chill.engine.suspendAfterMinutes", 5);   // hidden Chromium tabs are suspended after this long (0 = never)
pref("chill.engine.unloadAfterMinutes", 30);   // ...and unloaded after this long; reloaded when selected (0 = never)
pref("chill.engine.prewarm", false);           // start the Chromium core at startup, so the first switch is instant
