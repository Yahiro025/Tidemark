# Tidemark Settings Reference

All settings are stored in `settings.json` in the app config directory (`%APPDATA%\com.sehaz.tidemark\`). The file is a flat JSON object with `tidemark-` prefixed keys. Tidemark 4.0 watches this file for external changes and applies them in real-time. 3.11 wrote `%APPDATA%\com.sehaz.bloom\settings.json`, and Tidemark migrates it on first start, so an upgrade keeps every value.

Earlier builds wrote the `bloom-` prefix for these keys; Tidemark renames them on first start.

## Quick Start

Edit `settings.json` with any text editor while Tidemark is running. Changes are applied immediately — no restart required.

```json
{
	"tidemark-dock-enabled": "true",
	"tidemark-dock-mode": "smart",
	"tidemark-theme-mode": "dark",
	"tidemark-scale": "1.0"
}
```

## Settings Keys

### Dock

| Key                                | Type                             | Default       | Description                                                                                                                                                                      |
| ---------------------------------- | -------------------------------- | ------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `tidemark-dock-enabled`               | `"true"` / `"false"`             | `"true"`      | Show or hide the Tidemark Dock (taskbar replacement).                                                                                                                               |
| `tidemark-dock-mode`                  | `"fixed"` / `"smart"` / `"peek"` | `"smart"`     | Dock visibility behavior. **fixed** = always visible as AppBar. **smart** = auto-hide when overlapped by fullscreen apps. **peek** = hidden until cursor approaches bottom edge. |
| `tidemark-dock-edge-delay`            | milliseconds `"0"`–`"2000"`      | `"200"`       | In smart/peek mode, how long the cursor must rest against the bottom screen edge before the dock appears. `"0"` reveals instantly.                                               |
| `tidemark-dock-preview-enabled`       | `"true"` / `"false"`             | `"true"`      | Show window thumbnail previews when hovering dock icons.                                                                                                                         |
| `tidemark-dock-icon-only`             | `"true"` / `"false"`             | `"false"`     | Minimal icon-only style (no background/padding around icons).                                                                                                                    |
| `tidemark-dock-separator-enabled`     | `"true"` / `"false"`             | `"true"`      | Show a divider between pinned and unpinned dock apps when unpinned apps are present. Unpinned apps remain on the right when disabled.                                            |
| `tidemark-start-icon`                 | icon key / `custom:<data URI>`   | `"default"`   | Start button icon: `default`, `tidemark-colorful`, `tidemark-golden`, `tidemark-biscuit`, `windows`, or `custom:` followed by an uploaded image's data URI.                               |
| `tidemark-dock-task-view`             | `"true"` / `"false"`             | `"false"`     | Show a Task View button beside Start that opens Task View, like the taskbar's. Right-click it to hide it again.                                                                  |
| `tidemark-dock-adaptive`              | `"true"` / `"false"`             | `"false"`     | Fixed dock only. Stretch the dock to full width like a traditional taskbar while a window is maximized, and contract back when it's restored.                                    |
| `tidemark-dock-win-number-enabled`    | `"true"` / `"false"`             | `"true"`      | When the taskbar is replaced, Win+1 through Win+9 activate the matching pinned dock app (focus/minimize if running, launch otherwise) instead of the native taskbar slots.       |
| `tidemark-dock-extras-position`       | `"off"` / `"left"` / `"right"`   | `"off"`       | Show a dock extras section with drives, folders and the Recycle Bin beside the app icons, on the left or right side of the dock.                                                 |
| `tidemark-dock-extras-drives`         | `"true"` / `"false"`             | `"true"`      | Show fixed, removable (with media) and connected mapped network drives in the dock extras. Empty card readers and unloaded discs are hidden.                                     |
| `tidemark-dock-extras-hidden-drives`  | comma-separated letters          | `""`          | Drives left out of the dock extras, e.g. `"D,E"`. Drives not listed appear, including newly connected ones. Right-clicking a drive and choosing Remove from Dock adds it here. |
| `tidemark-dock-extras-recycle-bin`    | `"true"` / `"false"`             | `"true"`      | Show the Recycle Bin in the dock extras. The icon reflects whether the bin holds anything.                                                                                       |
| `tidemark-dock-extras-folders`        | comma-separated ids              | `"downloads"` | Known folders in the dock extras: any of `desktop`, `downloads`, `documents`, `pictures`, `music`, `videos`, or `"none"` for no folders.                                         |
| `tidemark-dock-extras-custom-folders` | JSON array                       | `"[]"`        | User-added folders, e.g. `[{"name":"Projects","path":"D:\\Projects"}]`. Folders that no longer exist are skipped until they return.                                              |

### Notch

| Key                      | Type                             | Default   | Description                                                                                                                    |
| ------------------------ | -------------------------------- | --------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `tidemark-notch-mode`       | `"fixed"` / `"smart"` / `"peek"` | `"fixed"` | Notch (top bar) visibility behavior. Same modes as dock. **peek** shows the notch briefly on media events and notifications.   |
| `tidemark-notch-edge-delay` | milliseconds `"0"`–`"2000"`      | `"200"`   | In smart/peek mode, how long the cursor must rest against the top screen edge before the notch peeks. `"0"` reveals instantly. |
| `tidemark-quota-compact`    | `"true"` / `"false"`             | `"false"` | Draw the quota space as a strip of agent marks in the notch row. Click a mark to select it; double-click to open its full quota detail. |

### Modules

| Key                         | Type                  | Default  | Description                                                                                                  |
| --------------------------- | --------------------- | -------- | ------------------------------------------------------------------------------------------------------------ |
| `tidemark-music-mode-enabled`  | `"true"` / `"false"`  | `"true"` | Enable interactive music media widget.                                                                       |
| `tidemark-music-compact-notch` | `"true"` / `"false"`  | `"true"` | Show compact music display (visualizer + artwork) in collapsed notch.                                        |
| `tidemark-notch-remember-panel` | `"true"` / `"false"` | `"true"` | Click opens the last-used panel when on; when off, click opens `tidemark-notch-default-panel`.                  |
| `tidemark-notch-default-panel` | `"timer"` / `"quotas"` | `"timer"` | Fixed panel opened on click when panel memory is off.                                                       |
| `tidemark-notch-last-panel`    | `"timer"` / `"quotas"` | (unset)  | Last panel the notch was left on, saved by Tidemark while panel memory is on.                                   |
| `tidemark-notch-click-to-open` | `"true"` / `"false"`  | (legacy) | Old setting read only when `tidemark-notch-remember-panel` is absent; `"false"` now selects fixed-panel behavior. |

### Shelf

| Key                   | Type                 | Default   | Description                                                                                                    |
| --------------------- | -------------------- | --------- | -------------------------------------------------------------------------------------------------------------- |
| `tidemark-shelf-persist` | `"true"` / `"false"` | `"false"` | Keep notch shelf items across restarts. Off = items are cleared when Tidemark closes. Max 10 items, newest first. |

### Notch Additions

All additions are off by default. Enable them from Settings; values are stored as strings.

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `tidemark-quota-watch-enabled` | `"true"` / `"false"` | `"false"` | Notify when a watched quota is confirmed below its limit by a fresh reading. |
| `tidemark-shelf-batch-enabled` | `"true"` / `"false"` | `"false"` | Enable explicit shelf grouping and batch drag-out. |
| `tidemark-presentation-enabled` | `"true"` / `"false"` | `"false"` | Enable the session-only presentation privacy controls. |
| `tidemark-wda-capture-exclusion` | `"true"` / `"false"` | `"false"` | Opt in to experimental Windows capture exclusion while presentation privacy is active. |
| `tidemark-camera-enabled` | `"true"` / `"false"` | `"false"` | Enable the manually started camera preview. |
| `tidemark-prompter-enabled` | `"true"` / `"false"` | `"false"` | Enable the memory-only teleprompter notes. |

### Music Appearance

| Key                                | Type                      | Default     | Description                                                                                     |
| ---------------------------------- | ------------------------- | ----------- | ----------------------------------------------------------------------------------------------- |
| `tidemark-media-layout`               | `"classic"` / `"compact"` | `"classic"` | Expanded player style. **classic** = large album art. **compact** = small thumbnail + controls. |
| `tidemark-media-ambience-enabled`     | `"true"` / `"false"`      | `"true"`    | Colored ambient glow behind expanded album art.                                                 |
| `tidemark-media-compact-glow-enabled` | `"true"` / `"false"`      | `"true"`    | Glow effect around the collapsed compact thumbnail.                                             |
| `tidemark-media-visualizer-enabled`   | `"true"` / `"false"`      | `"true"`    | Audio visualizer bars in music mode. Also accepts `tidemark-visualizer-enabled` (legacy alias).    |
| `tidemark-media-album-art-enabled`    | `"true"` / `"false"`      | `"true"`    | Show album artwork in the notch music display.                                                  |
| `tidemark-media-lyrics-online-enabled` | `"true"` / `"false"`     | `"false"`   | Opt in to the online lyric fallback for Windows players. Only runs after the user opens lyrics for an eligible track. |

### Overlays

| Key                                | Type                 | Default  | Description                                                              |
| ---------------------------------- | -------------------- | -------- | ------------------------------------------------------------------------ |
| `tidemark-volume-overlay-enabled`     | `"true"` / `"false"` | `"true"` | Show Tidemark volume HUD when volume changes (replaces native Windows OSD). |
| `tidemark-volume-edge-enabled`        | `"true"` / `"false"` | `"true"` | Trigger volume HUD by hovering the left screen edge.                     |
| `tidemark-brightness-overlay-enabled` | `"true"` / `"false"` | `"true"` | Show Tidemark brightness HUD when brightness changes.                       |
| `tidemark-brightness-edge-enabled`    | `"true"` / `"false"` | `"true"` | Trigger brightness HUD by hovering the right screen edge.                |

### Appearance

| Key                      | Type                                             | Default     | Description                                                                                                                                                 |
| ------------------------ | ------------------------------------------------ | ----------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `tidemark-theme-mode`       | `"dark"` / `"light"` / `"custom"` / `"adaptive"` | `"dark"`    | Theme mode. **dark** = dark translucent. **light** = light translucent. **custom** = user-picked color. **adaptive** = follows Windows system accent color. |
| `tidemark-theme-color`      | hex string                                       | `"#007aff"` | Custom theme color (used in `custom` and `adaptive` modes).                                                                                                 |
| `tidemark-theme-opacity`    | float string                                     | `"0.80"`    | Background opacity (0.1 to 1.0).                                                                                                                            |
| `tidemark-theme-saturation` | float string                                     | `"0.50"`    | Color saturation for custom/adaptive themes (0.0 to 1.0).                                                                                                   |
| `tidemark-theme-brightness` | float string                                     | `"0.15"`    | Background brightness for custom/adaptive themes (0.0 to 1.0).                                                                                              |
| `tidemark-corners-enabled`  | `"true"` / `"false"`                             | `"false"`   | Render rounded screen corner overlays on top edges.                                                                                                         |

### Status Widgets

| Key                    | Type        | Default                            | Description                                                                           |
| ---------------------- | ----------- | ---------------------------------- | ------------------------------------------------------------------------------------- |
| `tidemark-status-widgets` | JSON string | `{"left":["cpu"],"right":["net"]}` | Widget layout in collapsed notch. Available: `"cpu"`, `"disk"`, `"net"`. |

Example:

```json
{
	"tidemark-status-widgets": "{\"left\":[\"cpu\",\"disk\"],\"right\":[\"net\"]}"
}
```

### System

| Key                            | Type                 | Default   | Description                                                                                          |
| ------------------------------ | -------------------- | --------- | ---------------------------------------------------------------------------------------------------- |
| `tidemark-scale`                  | float string         | `"1.0"`   | UI scale factor (0.8 to 1.3). Changing this re-registers AppBars to resize the reserved screen area. |
| `tidemark-low-battery-threshold`  | integer string       | `"20"`    | Battery percentage that triggers the low-battery alert pulse (5 to 50, step 5).                      |
| `tidemark-auto-update`            | `"true"` / `"false"` | `"false"` | Check for and download updates automatically on startup.                                             |
| `tidemark-show-update-indicator`  | `"true"` / `"false"` | `"true"`  | Show a green dot on the notch when an update is available.                                           |
| `tidemark-announcement-dismissed` | announcement id      | `""`      | ID of the last dismissed in-app announcement (published via `website/public/announcements.json`).    |
| `tidemark-time-format-24h`        | `"true"` / `"false"` | `"false"` | Use 24-hour clock format in the notch. When `"false"`, displays 12-hour format with AM/PM.           |

### Internal (Do Not Edit Manually)

| Key                 | Type     | Description                                                                           |
| ------------------- | -------- | ------------------------------------------------------------------------------------- |
| `tidemark-first-run`   | sentinel | Set to `"done"` after first launch. Triggers splash screen if absent.                 |
| `tidemark-app-version` | string   | Last known app version. If it differs from current, splash screen is shown on update. |

## Change Propagation

Tidemark 4.0 has no IPC channel: settings live in one process, so there are no events to subscribe to.

### Settings window

- The window writes `%APPDATA%\com.sehaz.tidemark\settings.json` atomically on Save and applies the same object to the notch at once
- Unknown keys survive the round trip, so editing one value never drops a key a newer build wrote

### External edits

- `SettingsWatcher` polls the file once a second (`ReadDirectoryChangesW` reports the change, the watcher debounces and re-reads)
- A change is parsed, diffed against the running settings, and applied to the notch, the open Settings window, and the accessibility tree without a restart

### Flow

```
External editor saves settings.json
    ↓
SettingsWatcher notices the write
    ↓
File is parsed; unknown keys are kept
    ↓
Action loop applies the new settings to the notch and the open Settings window
    ↓
Accessibility tree is rebuilt for the tab the user is on
    ↓
UI repaints with new values
```

## Example: Changing Dock Mode via Script

```powershell
# PowerShell: switch dock to smart mode
$json = Get-Content "$env:APPDATA\com.sehaz.tidemark\settings.json" | ConvertFrom-Json
$json.'tidemark-dock-mode' = 'smart'
$json | ConvertTo-Json | Set-Content "$env:APPDATA\com.sehaz.tidemark\settings.json"
```

```python
# Python: disable dock
import json, os
path = os.path.join(os.environ['APPDATA'], 'com.sehaz.tidemark', 'settings.json')
with open(path) as f: settings = json.load(f)
settings['tidemark-dock-enabled'] = 'false'
with open(path, 'w') as f: json.dump(settings, f)
```

## Notes

- All boolean values are strings (`"true"` / `"false"`) for consistency with the file 3.11 wrote.
- `auto-hide` mode values in `tidemark-dock-mode` and `tidemark-notch-mode` are legacy aliases for `smart` — they are mapped automatically.
- Changing `tidemark-scale` resizes and re-anchors the notch immediately.
- Settings → General → Reset to Defaults is the 3.11 control: it removes every `tidemark-` key from `settings.json` (except the `tidemark-first-run` / `tidemark-app-version` lifecycle sentinels) and restarts Tidemark, keeping pinned apps (`pinned_apps.json`) and uploaded icons (`custom_icons/`). The 4.0 Settings window shows no reset row; those keys still round-trip in the file untouched.
- Theme changes (`tidemark-theme-*`) are read from `settings.json` and applied to the notch on the next frame; all five theme keys are expected to be in sync.
