---
version: 1
slug: "website-index-html"
primary_target: "website/index.html"
related_targets: ["installer/ui/index.html"]
---

# Chill website + installer

Scope: `website/index.html` (Persuade, Cloudflare) and the installer UI `installer/ui/index.html` (Operate), which shares its world.
Audience: Zen users on Windows who hit Chrome-only sites, and devs comparing engines. Action: download ChillSetup.exe.
Proof: the switch itself, dramatised in a working Zen-window demo. No testimonials, counts or benchmarks exist.
Memorable moment: pressing Alt+Shift+E on the website flips the demo tab from "this browser isn't supported" to a working page.

## Direction contract

THESIS: Show the switch, don't describe it. The page is built around one big Zen window whose demo tab flips engines live. It refuses the usual browser-site layout of a static screenshot over a grid of feature cards.

OWN-WORLD: Zen's dark window material: warm near-black ground #0f0f12, window #18181b, content panel #1f1f24 with 10-14px radii, soft offset shadows, a sidebar of tabs. Bricolage Grotesque, self-hosted, for display and text. The only colour comes from the two engines: Gecko orange #ff7139 and Chromium blue #4c8bf5, plus the round G/C button and the tab dot.

STORY: Visitors learn that Chill is a mod that adds Chromium to Zen, see a broken site start working on one keypress, learn three ways to switch, read the limits honestly, then download. The installer finds Zen or offers to install it.

FIRST VIEWPORT: Centred headline "Zen, with a Chromium switch." (~68px), one line of subcopy, a primary Download for Windows button with a requirement line under it. Below, a 1100px Zen window mock filling the rest of the viewport. Its sidebar tabs and G/C toolbar button are live, and the demo panel is a synthetic video-call site.

FORM: Zen Window Showcase, position 1 on my grounded list (chosen by the user as IMPECCABLE'S PICK). seed:30661b8c697694fa

Signature interaction: Alt+Shift+E (or clicking G/C) wipes the panel from Gecko to Chromium rendering with a clip-path sweep from the button, 450ms expo-out. The tab gains its blue dot.

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
