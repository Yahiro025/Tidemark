---
name: Tidemark
description: Tidemark's warm taskbar pill and Agent quota popover, drawn with GPUI on Windows.
colors:
  surface: "#faf8f5"
  surface-edge: "#e6e4e1"
  text: "#24272a"
  muted: "#5d5f62"
  selection: "#0078d4"
  control-hover: "#f2efec"
  track: "#e2e0dd"
  stone: "#bbb5ae"
  usage-normal: "#0078d4"
  usage-warning: "#bb641c"
  usage-critical: "#dc2626"
  hero-card: "#24272a"
  hero-healthy: "#4cc2ff"
  settings-accent: "#0078d4"
typography:
  title: { fontFamily: "Inter", fontSize: "13px", fontWeight: 500 }
  value: { fontFamily: "Inter", fontSize: "12px", fontWeight: 600 }
  label: { fontFamily: "Inter", fontSize: "11px", fontWeight: 500 }
  hero: { fontFamily: "Inter", fontSize: "25px", fontWeight: 600 }
  row: { fontFamily: "Inter", fontSize: "13px", fontWeight: 500 }
  detail: { fontFamily: "Inter", fontSize: "12px", fontWeight: 400 }
rounded:
  pill: "12px"
  card: "12px"
  badge: "8px"
  icon-button: "5px"
spacing:
  space-1: "4px"
  space-2: "8px"
  space-3: "12px"
  pill-pad-x: "4px"
  popover-gap: "8px"
components:
  pill: { backgroundColor: "{colors.surface}", rounded: "{rounded.pill}", verticalInset: "10px" }
  segment: { width: "36px", height: "36px" }
  ring: { size: "26px", stroke: "2.2" }
  meter: { segments: "20", width: "100px" }
  popover: { width: "428px", maxHeight: "760px", backgroundColor: "{colors.surface}", rounded: "{rounded.card}" }
  hero-card: { backgroundColor: "{colors.hero-card}", textColor: "{colors.hero-healthy}" }
  failed-mark: { trackColor: "{colors.stone}", dot: "5px", dotColor: "{colors.usage-critical}" }
---

# Design System: Tidemark

## Overview

Tidemark draws one warm cream capsule inside the Windows taskbar and opens an `Agent quota` popover upward from it. Both surfaces are GPUI views in Rust, laid out in logical pixels and scaled by the window's DPI scale.

The earlier Seam notch design is superseded; its records stay under [design/notch-overview/NATIVE-SEAM.md](design/notch-overview/NATIVE-SEAM.md).

**Key Characteristics:**

- One cream capsule, only as wide as its contents, with one ring mark per visible agent.
- Fluent blue for healthy usage, amber from 70%, red from 90%.
- Flat cream surfaces, authentic agent marks and bundled Inter.
- A focus-free pill with no activation, no Escape and no click-outside dismissal.
- A popover with a dark hero card, flat quota rows and a footer freshness line.

The Settings window is the only focusable window; the pill never activates.

## Colors

Warm cream is the reading surface. Fluent blue reads healthy until amber or red.

### Primary

- **Normal usage Fluent blue:** rings, meters and the selection underline below 70%.
- **Warning amber:** from 70%.
- **Critical red:** from 90%.

### Neutral

- **Surface:** warm cream `#faf8f5` for the pill and the popover card.
- **Surface edge:** hairline `#e6e4e1` over cream.
- **Text:** ink `#24272a`; **muted** `#5d5f62`.
- **Selection:** Fluent blue `#0078d4` underline under the selected mark.
- **Control hover:** warm wash `#f2efec`.
- **Track:** `#e2e0dd` for an empty ring; stone `#bbb5ae` for a failed ring.
- **Hero card:** charcoal `#24272a`, with light blue `#4cc2ff` for healthy usage. The pace line uses the dark card ok, amber and red tokens for its tone.

**The Usage Colour Rule.** Blue, amber and red encode measured usage at the 70% and 90% thresholds. Agent artwork keeps its own identity colours, so a mark's colour does not imply quota health. A failed agent keeps a dim stone track and adds one small red dot, never a full ring.

Fluent blue is never body or small text; the UI stays flat with no gradient.

## Typography

Bundled Inter in Regular, Medium and SemiBold. Numbers lead, names identify, muted captions explain.

### Hierarchy

- **Title:** 13px medium.
- **Value:** 12px semibold.
- **Label:** 11px medium.
- **Hero number:** 25px in the dark card.
- **Row name:** 13px.
- **Row detail:** 12px.

The hero percent uses fixed 15.5px digit slots, so a rolling number does not shift its neighbours.

## Layout

All sizes are logical pixels before DPI scaling. The capsule is inset 10px vertically in the taskbar slot and padded 4px horizontally. One resting agent segment is 36 by 36. The horizontal capsule hugs its contents and sits beside the taskbar icon group, right next to Start on a centered bar: it hugs whichever slot end faces the icons with a 5px side gap matching its vertical margin, so it follows the icons as they change.

The popover is 428 wide and at most 760 high, opening 8 above the pill. Its bands are a 46 header, the body and a 28 footer. A list row is 36 high with a 2 gap.

## Elevation & Depth

Flat surfaces, with no glass or blur. The pill is a 96% cream capsule with a 1px ink hairline; the popover card is opaque cream with the same hairline. The pill carries one soft shadow: ink at 6% alpha, one pixel down, two pixel blur.

**The Solid Reading Surface Rule.** Desktop content never shows through a reading surface.

## Shapes

The pill and the popover card use 12px corners; rows and badges use 8px; header icon buttons use 5px. The selection underline is a fully round 12 by 2.5 Fluent blue bar. Rings are a 28-unit circle with a 12 radius and a 2.2 stroke, drawn as two round-capped arcs: upper from -141 degrees sweeping 94, lower from -27 sweeping 220. A failed mark's dot is 5px; the too-narrow or empty dot is neutral, never severity.

## Components

### Pill and marks

One 36px segment per visible agent holds a 26px ring with the agent mark inset 4px. The selected mark carries the Fluent blue underline. A folded `+N` segment is 30 wide and can stand alone. Waiting marks paint at half opacity. A failed agent keeps the stone track and adds one 5px red dot. The horizontal strip fits marks into the full slot with a stable icon-hugging fit: the readout opens inline only when the room past the capsule away from the icons holds it, otherwise the matching hover readout floats off the bar (above a bottom bar, below a top bar) while the main popover stays closed. Only a truly too-narrow slot or an empty roster falls back to one neutral dot.

Clicking a mark selects that agent and opens the popover; clicking the selected mark again closes it. Click the compact overflow dot to open the full roster; an empty dot toggles the popover. The side-bar dot keeps toggling the popover. `+N` opens the popover with every agent listed, folded ones included, and keeps the list unfolded until the popover closes; clicking `+N` again closes the popover. The header gives Settings, pin and dismiss one target each.

### Ring and meter

Arc length is remaining headroom, while the band colour still grades consumption. The hover capsule prints the same remaining share under each window's reset countdown (`100 - used`), falling back to the window name when no reset is known, so number and arc agree; its colour still follows the used band, so green means healthy. The popover rows, hero and watch summary also print percent left. The meter is 20 segments of 4 by 12 with a 2 gap; it fills the left share, so any reading with quota left lights at least one segment and a spent window is empty.

### Popover

The popover names the selected agent, shows the dark hero card with its large percent left, then one flat row per agent: label, meter, percent left and reset on the right. The hero head prints `N% left` with `left` at 13 px body ink, and each hero meter row prints `N% left` plus its reset on the right: the countdown, or the wall time when the clock setting is on. Directly under the head sits a one-line pace line, 8 px below the head and 16 px high, set at 11.5 px in the dark card ok, amber or red tone with ellipsis when long, and absent when no window can be judged. The hero pairs the countdown with the exact reset time in the machine's local time. The footer says `Just checked` while the newest reading is under a minute old, then `Checked Nm ago` under an hour and `Checked Nh ago` beyond. There is no global failure count; a failed row explains itself.
The hero card ends with a passive Quota-Ready Watch row: 'Watching for > 0% left' while the agent has no quota, 'Ready' once it has. It has no toggle.

### Motion

One Soft tone fixes every duration: fast 150ms, base 260, exit 200, reveal 560, reveal exit 320, ring 480, ticker 720, row glide 220. Enter uses ease-out, exit ease-in, and fades ease. Reduced motion holds the same moves still.

### Data states

Waiting and failed marks stay distinct from a measured reading. A stale reading keeps its last good value and adds its age and the latest reason. One reader's failure never blocks the others. Credentials stay read-only, uncached and absent from logs.

## Do's and Don'ts

### Do:

- **Do** keep one cream capsule that hugs its contents.
- **Do** use Fluent blue for healthy usage, and keep the 70% and 90% bands.
- **Do** keep the stone track and red dot for a failed agent.
- **Do** keep the pill focus-free and the popover countdown beside the exact time.
- **Do** use authentic marks and bundled Inter.

### Don't:

- **Don't** add glass, blur or a translucent reading surface.
- **Don't** give a failed agent a full ring or show a global failure count; crowding uses the neutral dot, never severity.
- **Don't** replace marks with initials or truncate text by byte count.
- **Don't** invent missing windows, resets or zeros.
- **Don't** add an embedded browser or a web runtime to this native utility.
