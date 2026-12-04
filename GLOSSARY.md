# Tidemark

Usage limits for the coding agents a person already uses and signs in to.

## Language

### Quotas and Readings

**Provider**:
The coding agent whose subscription or account supplies a usage limit.

**Reading**:
A provider's reported usage percentage together with the detail needed to interpret it, or a reason usage is unavailable.

**Quota snapshot**:
A provider-reported usage limit observed at a particular time. Repeating the same observation does not make it newer.
_Avoid_: token-cost estimate, live balance

**Quota window**:
A period or pool over which a provider meters usage, such as five hours, a week, or a group of models.

**Stale reading**:
The last successful reading retained after a newer attempt fails, with its age and the latest failure shown.

**Sign-in owner**:
The coding client that manages its own credentials and renews them when possible.
_Avoid_: widget-managed login

**Local quota push**:
A quota snapshot delivered directly from a provider's local file, log, or status-line relay without making a network request.

**Activity trigger**:
A local signal that a provider just completed work, prompting a single-provider refresh without carrying quota numbers itself.

**Reading age**:
Elapsed time since a quota snapshot was observed by its provider or local source. Re-reading an unchanged cache never resets reading age.

**Pace line**:
The one-line judgment under the hero card head that compares usage so far with an even spend to the reset, where burn rate 1.0 means the budget lasts exactly to the window end. It names the most constraining judged window, and stays absent when no window can be judged.

### Surfaces and Placement

**Seam**:
The primary-display surface that fuses the resting rail and open overview into one continuous matte-black notch at the display's top edge, or detaches into a rounded floating pill and overview when dragged below that edge.
_Avoid_: separate notch mode, detached inspector

**Taskbar Focus**:
The docked presentation that places a two-line readout inside the primary bottom taskbar beside the notification area and opens a detail popup above it.

**Pill**:
The warm cream (`#faf8f5`) capsule painted inside the Windows taskbar. It shows one agent mark per visible agent, each with its usage ring; healthy rings are slate water, warn amber, danger red. A failed agent keeps a dim stone track with one small red dot.

**Agent quota popover**:
The panel that opens upward from the pill. It names the selected agent, shows the dark hero card with its big percent left, and lists one flat row per agent: label, meter, percent left, reset on the right. A failed row prints its reason, ellipsized to the row edge.

**Tidemark**:
The name of the desktop shell. The pill, the popover, and Settings are its quota UI.

**Top bar**:
An application bar or taskbar reserved along the top edge of the primary display (such as MyDockFinder) that shrinks the desktop work area below the physical top edge of the monitor.

### Names

**Bloom (former name)**:
The name used before Tidemark for the app and its data folders. Persisted names are migrated once at boot; see `AGENTS.md`.

**agent-quota (former name)**:
The name used before Tidemark for the quota crate, the helper binary, and the GitHub repo. The GitHub repo is now Yahiro025/Tidemark. The maintainer's local checkout folder may still be named agent-quota.

### Media

**Lyrics**:
The words of the currently playing track. Synced lyrics carry a time for each line; unsynced lyrics have none. Tidemark has lyrics only for Spotify tracks.
_Avoid_: captions, subtitles

**Lyrics section**:
The compact area in the notch that shows the playing track's lyrics. It exists only while the track has lyrics.
